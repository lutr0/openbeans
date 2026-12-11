mod import;

use std::collections::{BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use chrono::{NaiveDate, Utc};
use openbeans_core::import::learn_payee_accounts;
use openbeans_core::writer::{
    DraftPosting, FileEditPreview, NewTransactionDraft, WriterError, commit_preview,
    preview_append_transaction, preview_patch_transaction_fields, sha256_hex,
};
use openbeans_core::{Decimal, SourceFile};
use openbeans_store::{JournalFilter, check_manifest_changed};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::json;

use crate::http::{ApiError, ApiResult, Params, Reply};
use crate::privacy::relative;
use crate::state::{LedgerState, View};

const MAX_SOURCE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_DIFF_BYTES: usize = 1024 * 1024;
const MAX_PREVIEW_BYTES: usize = 64 * 1024 * 1024;
const MAX_IMPORT_BYTES: usize = 16 * 1024 * 1024;
const MAX_SAVED: usize = 16;
const LIFETIME: Duration = Duration::from_secs(15 * 60);
const META_NAMES: usize = 1_000;
const MAX_TEXT: usize = 4_096;

#[derive(Default)]
pub(crate) struct MutationState {
    previews: Mutex<Saved<PendingEdit>>,
    imports: Mutex<Saved<import::PendingImport>>,
}

struct Saved<T> {
    items: VecDeque<SavedItem<T>>,
    bytes: usize,
}

struct SavedItem<T> {
    id: String,
    value: T,
    size: usize,
    expires: Instant,
}

impl<T> Default for Saved<T> {
    fn default() -> Self {
        Self {
            items: VecDeque::new(),
            bytes: 0,
        }
    }
}

impl<T> Saved<T> {
    fn remove(&mut self, index: usize) -> Option<T> {
        let item = self.items.remove(index)?;
        self.bytes -= item.size;
        Some(item.value)
    }

    fn expire(&mut self) {
        let now = Instant::now();
        while self.items.front().is_some_and(|item| item.expires <= now) {
            self.remove(0);
        }
    }

    fn insert(&mut self, id: String, value: T, size: usize, cap: usize) -> ApiResult<()> {
        if size > cap {
            return Err(ApiError::too_large(
                "Request exceeds the staging size limit",
            ));
        }
        self.expire();
        while self.bytes > cap - size || self.items.len() >= MAX_SAVED {
            self.remove(0);
        }
        self.items.push_back(SavedItem {
            id,
            value,
            size,
            expires: Instant::now() + LIFETIME,
        });
        self.bytes += size;
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EditKind {
    QuickAdd,
    Triage,
    Import,
}

struct PendingEdit {
    kind: EditKind,
    source: PathBuf,
    edit: FileEditPreview,
    count: usize,
    revision: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CommitRequest {
    preview_id: String,
}

pub(crate) fn get(path: &str, params: &Params, state: &LedgerState) -> ApiResult<Reply> {
    match path {
        "/api/triage" => triage_list(params, state),
        "/api/quick-add/meta" => quick_add_meta(state),
        _ => Err(ApiError::missing("Unknown endpoint")),
    }
}

pub(crate) fn post(path: &str, body: &[u8], state: &LedgerState) -> ApiResult<Reply> {
    match path {
        "/api/triage/preview" => triage_preview(decode(body)?, state),
        "/api/triage/commit" => commit(EditKind::Triage, decode(body)?, state),
        "/api/quick-add/preview" => quick_add_preview(decode(body)?, state),
        "/api/quick-add/commit" => commit(EditKind::QuickAdd, decode(body)?, state),
        "/api/import/sample" => import::sample(body, state),
        "/api/import/parse" => import::parse(body, state),
        "/api/import/preview" => import::preview(body, state),
        "/api/import/commit" => commit(EditKind::Import, decode(body)?, state),
        "/api/cache/rebuild" => {
            state.rebuild()?;
            Reply::json(json!({"ok": true}))
        }
        _ => Err(ApiError::missing("Unknown endpoint")),
    }
}

fn decode<T: DeserializeOwned>(body: &[u8]) -> ApiResult<T> {
    serde_json::from_slice(body).map_err(|err| {
        // serde errors may echo an entire client-provided string.
        ApiError::bad(format!(
            "Invalid request JSON at line {}, column {}",
            err.line(),
            err.column()
        ))
    })
}

fn missing_preview() -> ApiError {
    ApiError::conflict("Preview is invalid or expired. Generate a new preview before committing")
}

fn stale_file() -> ApiError {
    ApiError::conflict(
        "Ledger source changed since it was read. Refresh and generate a new preview",
    )
}

fn writer_error(err: WriterError) -> ApiError {
    match err {
        WriterError::Conflict { .. } | WriterError::SpanMismatch { .. } => stale_file(),
        WriterError::Validation(_) => ApiError::bad(
            "The transaction could not be validated. Check the posting amounts and currencies",
        ),
        WriterError::InvalidFlag(_) => ApiError::bad("Invalid transaction flag"),
        WriterError::InvalidAccount(_) => ApiError::bad("Invalid Beancount account name"),
        WriterError::ParseValidationFailed(_) => {
            ApiError::bad("The edited source did not pass Beancount syntax validation")
        }
        WriterError::Io { source, .. } => source_error(&source),
    }
}

fn source_error(err: &std::io::Error) -> ApiError {
    match err.kind() {
        std::io::ErrorKind::NotFound => stale_file(),
        std::io::ErrorKind::PermissionDenied => ApiError::forbidden("Cannot access ledger source"),
        _ => ApiError::internal(),
    }
}

fn source_id(path: &Path) -> String {
    sha256_hex(path.as_os_str().as_encoded_bytes())
}

fn source_target(root: &Path, source: &Path) -> ApiResult<PathBuf> {
    let base = root.parent().ok_or_else(ApiError::internal)?;
    let target = source.canonicalize().map_err(|err| source_error(&err))?;
    if !target.starts_with(base) {
        return Err(ApiError::forbidden(
            "Cannot edit a source outside the ledger directory",
        ));
    }
    let meta = target.metadata().map_err(|err| source_error(&err))?;
    if !meta.is_file() {
        return Err(ApiError::forbidden("Ledger source is not a regular file"));
    }
    if meta.len() > MAX_SOURCE_BYTES {
        return Err(ApiError::too_large(
            "Ledger source is too large to edit in the browser",
        ));
    }
    Ok(target)
}

fn manifest_targets<'a>(root: &Path, view: &'a View) -> impl Iterator<Item = &'a SourceFile> {
    view.meta.manifest.iter().filter(move |source| {
        root.parent()
            .is_some_and(|base| source.path.starts_with(base))
            && source.len <= MAX_SOURCE_BYTES
            && source_target(root, &source.path).is_ok()
    })
}

fn year_in_filename(path: &Path) -> Option<u16> {
    path.file_stem()?
        .to_str()?
        .split(['-', '_', '.', ' '])
        .filter(|part| part.len() == 4)
        .filter_map(|part| part.parse().ok())
        .filter(|year| (1990..=2100).contains(year))
        .max()
}

fn default_source<'a>(sources: &[&'a SourceFile]) -> Option<&'a SourceFile> {
    sources
        .iter()
        .copied()
        .max_by_key(|source| year_in_filename(&source.path))
        .filter(|source| year_in_filename(&source.path).is_some())
        .or_else(|| sources.first().copied())
}

fn select_source<'a>(root: &Path, view: &'a View, id: Option<&str>) -> ApiResult<&'a SourceFile> {
    if let Some(id) = id {
        manifest_targets(root, view)
            .take(128)
            .find(|source| source_id(&source.path) == id)
            .ok_or_else(|| ApiError::bad("Choose a target file from the ledger manifest"))
    } else {
        let sources: Vec<_> = manifest_targets(root, view).take(128).collect();
        default_source(&sources)
            .ok_or_else(|| ApiError::forbidden("No editable source files in this ledger"))
    }
}

#[derive(Serialize)]
struct PreviewReply<'a> {
    preview_id: &'a str,
    target_file: &'a str,
    expected_sha256: &'a str,
    unified_diff: &'a str,
    count: usize,
}

fn save_preview(
    state: &LedgerState,
    kind: EditKind,
    source: &SourceFile,
    mut edit: FileEditPreview,
    count: usize,
    revision: u64,
) -> ApiResult<Reply> {
    if hex::encode(source.sha256) != edit.expected_sha256 {
        return Err(stale_file());
    }
    if edit.unified_diff.len() > MAX_DIFF_BYTES {
        return Err(ApiError::too_large(
            "Diff is too large. Preview a smaller set of changes",
        ));
    }
    if edit.unified_diff.is_empty() {
        return Err(ApiError::bad("There are no changes to preview"));
    }
    let target_file = relative(&state.root, &source.path);
    let diff = std::mem::take(&mut edit.unified_diff);
    // The core diff uses a basename. Use ledger-relative paths in its headers.
    let basename = edit
        .target_file
        .file_name()
        .unwrap_or_default()
        .to_string_lossy();
    let headers = format!("--- a/{basename}\n+++ b/{basename}\n");
    let body = diff.strip_prefix(&headers).ok_or_else(ApiError::internal)?;
    let unified_diff = format!("--- a/{target_file}\n+++ b/{target_file}\n{body}");
    let preview_id = crate::generate_token().map_err(|_| ApiError::internal())?;
    let reply = Reply::json(PreviewReply {
        preview_id: &preview_id,
        target_file: &target_file,
        expected_sha256: &edit.expected_sha256,
        unified_diff: &unified_diff,
        count,
    })?;
    let size = edit.resulting_content.capacity();
    let pending = PendingEdit {
        kind,
        source: source.path.clone(),
        edit,
        count,
        revision,
    };
    state
        .mutations
        .previews
        .lock()
        .map_err(|_| ApiError::internal())?
        .insert(preview_id, pending, size, MAX_PREVIEW_BYTES)?;
    Ok(reply)
}

fn commit(kind: EditKind, request: CommitRequest, state: &LedgerState) -> ApiResult<Reply> {
    let _guard = state.mutation_guard()?;
    let pending = {
        let mut saved = state
            .mutations
            .previews
            .lock()
            .map_err(|_| ApiError::internal())?;
        saved.expire();
        let index = saved
            .items
            .iter()
            .position(|item| item.id == request.preview_id && item.value.kind == kind)
            .ok_or_else(missing_preview)?;
        saved.remove(index).ok_or_else(missing_preview)?
    };
    let view = state.view()?;
    if pending.revision != view.revision
        || !view
            .meta
            .manifest
            .iter()
            .any(|source| source.path == pending.source)
        || source_target(&state.root, &pending.source)? != pending.edit.target_file
    {
        return Err(stale_file());
    }
    if check_manifest_changed(&view.meta.manifest, &view.meta.include_patterns)
        .map_err(|err| source_error(&err))?
    {
        return Err(stale_file());
    }
    drop(view);
    let receipt = commit_preview(&pending.edit).map_err(writer_error)?;
    // The edit is durable even if refreshing the read snapshot fails. Report the
    // write receipt rather than returning an error that invites a duplicate retry.
    let reloaded = state.reload().is_ok();
    Reply::json(json!({
        "ok": true,
        "target_file": relative(&state.root, &pending.source),
        "previous_sha256": receipt.previous_sha256,
        "new_sha256": receipt.new_sha256,
        "bytes_written": receipt.bytes_written,
        "count": pending.count,
        "reloaded": reloaded,
    }))
}

#[derive(Serialize)]
struct TriagePage {
    rows: Vec<TriageRow>,
    total_count: usize,
    limit: usize,
    offset: usize,
    revision: u64,
}

#[derive(Serialize)]
struct TriageRow {
    id: String,
    date: NaiveDate,
    flag: char,
    payee: Option<String>,
    narration: String,
    postings: Vec<TriagePosting>,
}

#[derive(Serialize)]
struct TriagePosting {
    index: usize,
    account: String,
    amount: Option<String>,
    commodity: Option<String>,
}

fn triage_list(params: &Params, state: &LedgerState) -> ApiResult<Reply> {
    let (limit, offset) = params.page(50, 100)?;
    let view = state.view()?;
    let filter = JournalFilter {
        flag: Some('!'),
        ..JournalFilter::default()
    };
    let page = view
        .store
        .query_journal_page(&filter, limit, offset)
        .map_err(|_| ApiError::internal())?;
    let count = view
        .store
        .count_journal(&filter)
        .map_err(|_| ApiError::internal())?;
    let mut rows = Vec::with_capacity(page.rows.len());
    for row in page.rows {
        let txn = view
            .store
            .get_transaction_detail(row.id)
            .map_err(|_| ApiError::internal())?
            .value
            .ok_or_else(ApiError::internal)?;
        let postings = txn
            .postings
            .into_iter()
            .enumerate()
            .map(|(index, posting)| {
                let (amount, commodity) = posting.units.map_or((None, None), |units| {
                    (Some(units.number.to_string()), Some(units.commodity))
                });
                TriagePosting {
                    index,
                    account: posting.account,
                    amount,
                    commodity,
                }
            })
            .collect();
        rows.push(TriageRow {
            id: row.id.to_string(),
            date: row.date,
            flag: row.flag,
            payee: row.payee,
            narration: row.narration,
            postings,
        });
    }
    Reply::json(TriagePage {
        rows,
        total_count: count.value,
        limit,
        offset,
        revision: view.revision,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TriageEdit {
    id: String,
    revision: Option<u64>,
    narration: Option<String>,
    #[serde(default)]
    postings: Vec<AccountEdit>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AccountEdit {
    index: usize,
    account: String,
}

fn triage_preview(request: TriageEdit, state: &LedgerState) -> ApiResult<Reply> {
    let id = request
        .id
        .parse()
        .map_err(|_| ApiError::bad("Invalid transaction ID"))?;
    let view = state.view()?;
    if request
        .revision
        .is_some_and(|revision| revision != view.revision)
    {
        return Err(ApiError::conflict(
            "Triage queue changed. Refresh before approving",
        ));
    }
    let mut txn = view
        .store
        .get_transaction_detail(id)
        .map_err(|_| ApiError::internal())?
        .value
        .ok_or_else(|| ApiError::missing("Transaction not found"))?;
    if txn.flag != '!' {
        return Err(ApiError::conflict("Transaction is no longer pending"));
    }
    let source = txn.span.file.clone();
    let mut replacements = Vec::with_capacity(request.postings.len());
    let mut indices = BTreeSet::new();
    for edit in request.postings {
        let original = txn
            .postings
            .get(edit.index)
            .ok_or_else(|| ApiError::bad("Invalid posting index"))?;
        if !indices.insert(edit.index) || edit.account.len() > MAX_TEXT {
            return Err(ApiError::bad("Invalid or repeated posting replacement"));
        }
        if original.account != edit.account {
            replacements.push((edit.index, edit.account));
        }
    }
    let narration = request.narration.as_deref().filter(|s| *s != txn.narration);
    if narration.is_some_and(|s| s.len() > MAX_TEXT) {
        return Err(ApiError::bad("Narration is too long"));
    }
    let indexed_source = view
        .meta
        .manifest
        .iter()
        .find(|item| item.path == source)
        .ok_or_else(stale_file)?;
    txn.span.file = source_target(&state.root, &source)?;
    let edit = preview_patch_transaction_fields(&txn.span, Some('*'), narration, &replacements)
        .map_err(writer_error)?;
    save_preview(
        state,
        EditKind::Triage,
        indexed_source,
        edit,
        1,
        view.revision,
    )
}

#[derive(Serialize)]
struct TargetFile {
    id: String,
    path: String,
}

#[derive(Serialize)]
struct QuickAddMeta<'a> {
    payees: Vec<&'a str>,
    accounts: Vec<&'a str>,
    learned_payees: std::collections::BTreeMap<String, String>,
    target_files: Vec<TargetFile>,
    default_target_file: Option<String>,
    default_date: NaiveDate,
    currency: &'a str,
    default_account: &'a str,
}

fn quick_add_meta(state: &LedgerState) -> ApiResult<Reply> {
    let view = state.view()?;
    let sources: Vec<_> = manifest_targets(&state.root, &view).take(128).collect();
    let default_target_file = default_source(&sources).map(|source| source_id(&source.path));
    let target_files: Vec<_> = sources
        .iter()
        .map(|source| TargetFile {
            id: source_id(&source.path),
            path: relative(&state.root, &source.path),
        })
        .collect();
    let accounts: BTreeSet<&str> = view
        .ledger
        .accounts
        .keys()
        .map(String::as_str)
        .chain(
            view.ledger
                .transactions()
                .flat_map(|txn| txn.postings.iter().map(|p| p.account.as_str())),
        )
        .filter(|name| name.len() <= MAX_TEXT)
        .collect();
    let payees: BTreeSet<&str> = view
        .ledger
        .transactions()
        .filter_map(|txn| txn.payee.as_deref())
        .filter(|name| !name.is_empty() && name.len() <= MAX_TEXT)
        .collect();
    let learned_payees: std::collections::BTreeMap<_, _> = learn_payee_accounts(&view.ledger)
        .into_iter()
        .filter(|(payee, account)| payee.len() <= MAX_TEXT && account.len() <= MAX_TEXT)
        .take(META_NAMES)
        .collect();
    Reply::json(QuickAddMeta {
        payees: payees.into_iter().take(META_NAMES).collect(),
        accounts: accounts.into_iter().take(META_NAMES).collect(),
        learned_payees,
        target_files,
        default_target_file,
        default_date: view.meta.date_to.unwrap_or_else(|| Utc::now().date_naive()),
        currency: &view.meta.operating_currency,
        default_account: default_account(&view),
    })
}

fn default_account(view: &View) -> &str {
    let mut accounts = view
        .ledger
        .accounts
        .keys()
        .map(String::as_str)
        .filter(|account| account.starts_with("Assets:") || account.starts_with("Liabilities:"));
    let first = accounts.next();
    first
        .into_iter()
        .chain(accounts)
        .find(|account| {
            account.starts_with("Assets:")
                && (account.contains("Checking") || account.contains("Bank"))
        })
        .or(first)
        .unwrap_or("Assets:Checking")
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct QuickAdd {
    target_file: Option<String>,
    draft: QuickAddDraft,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct QuickAddDraft {
    date: NaiveDate,
    flag: char,
    payee: Option<String>,
    narration: String,
    #[serde(default)]
    tags: Vec<String>,
    postings: Vec<QuickAddPosting>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct QuickAddPosting {
    account: String,
    amount: Option<String>,
    commodity: Option<String>,
}

fn quick_add_preview(request: QuickAdd, state: &LedgerState) -> ApiResult<Reply> {
    let view = state.view()?;
    let source = select_source(&state.root, &view, request.target_file.as_deref())?;
    let QuickAddDraft {
        date,
        flag,
        payee,
        narration,
        tags,
        postings,
    } = request.draft;
    if postings.len() > 64
        || tags.len() > 64
        || narration.len() > MAX_TEXT
        || payee.as_ref().is_some_and(|s| s.len() > MAX_TEXT)
    {
        return Err(ApiError::too_large(
            "Transaction draft exceeds the field limits",
        ));
    }
    let postings = postings
        .into_iter()
        .map(|posting| {
            let amount = posting.amount.filter(|s| !s.trim().is_empty());
            let commodity = posting.commodity.filter(|s| !s.trim().is_empty());
            if let Some(amount) = &amount
                && (amount.len() > 64 || Decimal::parse_str(amount.trim()).is_err())
            {
                return Err(ApiError::bad(
                    "Posting amounts must be exact decimal strings",
                ));
            }
            if let Some(commodity) = &commodity {
                check_commodity(commodity.trim())?;
            }
            Ok(DraftPosting {
                account: posting.account,
                amount,
                commodity,
                ..DraftPosting::default()
            })
        })
        .collect::<ApiResult<Vec<_>>>()?;
    let draft = NewTransactionDraft {
        date,
        flag,
        payee,
        narration,
        tags,
        links: Vec::new(),
        postings,
        metadata: Vec::new(),
    };
    let target = source_target(&state.root, &source.path)?;
    let edit = preview_append_transaction(&target, &draft).map_err(writer_error)?;
    save_preview(state, EditKind::QuickAdd, source, edit, 1, view.revision)
}

fn check_commodity(commodity: &str) -> ApiResult<()> {
    // The core writer accepts syntax fragments for ledger-native callers. HTTP
    // drafts permit only a single commodity token, never multiline syntax.
    let commodity = commodity.strip_prefix('/').unwrap_or(commodity);
    if commodity.len() > 64
        || !commodity.bytes().any(|c| c.is_ascii_uppercase())
        || !commodity.bytes().all(|c| {
            c.is_ascii_uppercase() || c.is_ascii_digit() || matches!(c, b'.' | b'_' | b'\'' | b'-')
        })
    {
        return Err(ApiError::bad("Invalid commodity code"));
    }
    Ok(())
}
