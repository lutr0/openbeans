mod queries;
mod reports;

use std::fs::File;
use std::path::Path;
use std::time::Instant;

use chrono::{NaiveDate, Utc};
use openbeans_core::attachments::{
    AttachmentRef, AttachmentStatus, resolve_transaction_attachments,
};
use openbeans_core::{Amount, Decimal, Entry, SourceSpan, Transaction};
use openbeans_store::{AccountTimelineItem, JournalFilter, JournalRow, OmniboxHit, Store};
use openbeans_update::{Binary, check_latest_release};
use serde::Serialize;
use serde_json::json;

use crate::http::{ApiError, ApiResult, Params, Reply};
use crate::privacy::relative;
use crate::state::{LedgerState, View};

pub(crate) use queries::run_query;

const MAX_PAGE: usize = 500;
const MAX_MONTHS: i32 = 1_200;

pub(crate) fn get(path: &str, params: &Params, state: &LedgerState) -> ApiResult<Reply> {
    let started = Instant::now();
    let view = state.view()?;
    match path {
        "/api/health" => health(state, &view),
        "/api/journal" => journal(params, &view.store, started),
        "/api/journal/account" => account_journal(params, state, &view),
        "/api/omnibox" => omnibox(params, &view.store),
        "/api/queries" => queries::saved(params, &state.root, &view),
        "/api/ledger" => ledger(params, &state.root, &view),
        "/api/overview" => reports::overview(params, &view, started),
        "/api/accounts" => reports::accounts(params, &view),
        "/api/accounts/multiyear" => reports::multi_year(params, &view),
        "/api/sankey" => reports::sankey(params, &view),
        "/api/treemap" => reports::treemap(params, &view),
        "/api/holdings" => reports::holdings(params, &view, started),
        _ => match path.strip_prefix("/api/txn/") {
            Some(id) => transaction(state, &view, transaction_id(id)?),
            None => match path
                .strip_prefix("/api/attachments/")
                .and_then(|tail| tail.split_once('/'))
            {
                Some((id, index)) => attachment(
                    state,
                    &view,
                    transaction_id(id)?,
                    index
                        .parse()
                        .map_err(|_| ApiError::missing("Unknown attachment"))?,
                ),
                None => Err(ApiError::missing("Unknown API endpoint")),
            },
        },
    }
}

pub(crate) fn check_update(
    repo: Option<&str>,
    api_base: Option<&str>,
    binary: Binary,
) -> ApiResult<Reply> {
    let release = check_latest_release(repo, env!("CARGO_PKG_VERSION"), api_base, binary)
        .map_err(|_| {
            ApiError::bad_gateway(
                "Could not check for updates. Check the server's internet connection and try again.",
            )
        })?;
    let install_hint =
        (release.update_available && !release.can_install()).then(|| release.install_hint());
    Reply::json(json!({
        "current_version": release.current_version,
        "latest_version": release.latest_version,
        "update_available": release.update_available,
        "release_url": release.release_url,
        "published_at": release.published_at,
        "notes_summary": release.notes_summary,
        "update_command": binary.update_command(),
        "install_hint": install_hint,
    }))
}

fn transaction_id(raw: &str) -> ApiResult<i64> {
    raw.parse()
        .map_err(|_| ApiError::missing("Unknown transaction"))
}

fn health(state: &LedgerState, view: &View) -> ApiResult<Reply> {
    let ledger_name = view
        .meta
        .options
        .iter()
        .find(|option| option.key == "title")
        .map(|option| option.value.as_str())
        .or_else(|| state.root.file_stem().and_then(std::ffi::OsStr::to_str))
        .unwrap_or("Ledger");
    let flagged = JournalFilter {
        flag: Some('!'),
        ..JournalFilter::default()
    };
    Reply::json(json!({
        "ok": true,
        "version": env!("CARGO_PKG_VERSION"),
        "ledger_name": ledger_name,
        "currency": view.meta.operating_currency,
        "date_from": view.meta.date_from,
        "date_to": view.meta.date_to,
        "counts": view.meta.counts,
        "flagged_count": internal(view.store.count_journal(&flagged))?.value,
        "revision": view.revision,
        "read_only": state.read_only,
        "load_metrics": view.metrics,
        "attention": view.attention,
    }))
}

fn journal(params: &Params, store: &Store, started: Instant) -> ApiResult<Reply> {
    let (limit, offset) = params.page(100, MAX_PAGE)?;
    let filter = journal_filter(params)?;
    let total_count = internal(store.count_journal(&filter))?.value;
    let rows = display_rows(store, &filter, limit, offset)?;
    Reply::json(json!({
        "rows": rows, "total_count": total_count, "limit": limit, "offset": offset,
        "elapsed_us": elapsed(started),
    }))
}

fn journal_filter(params: &Params) -> ApiResult<JournalFilter> {
    let mut filter = JournalFilter {
        date_from: date(params, "from")?,
        date_to: date(params, "to")?,
        account_prefix: text(params, "account").map(str::to_owned),
        commodity: text(params, "commodity").map(str::to_owned),
        search_text: text(params, "q").map(str::to_owned),
        payee: text(params, "payee").map(str::to_owned),
        tag: text(params, "tag").map(str::to_owned),
        link: text(params, "link").map(str::to_owned),
        ..JournalFilter::default()
    };
    if let Some((from, to)) = filter.date_from.zip(filter.date_to) {
        validate_order(from, to)?;
    }
    if let Some(flag) = text(params, "flag") {
        let mut chars = flag.chars();
        filter.flag = chars
            .next()
            .filter(|ch| !ch.is_control() && chars.next().is_none());
        if filter.flag.is_none() {
            return Err(ApiError::bad("Flag must be one character"));
        }
    }
    if let Some(amount) = text(params, "amount") {
        amount_filter(amount, &mut filter)?;
    }
    Ok(filter)
}

fn amount_filter(input: &str, filter: &mut JournalFilter) -> ApiResult<()> {
    fn decimal(input: &str) -> ApiResult<Decimal> {
        Decimal::parse_str(input.trim()).map_err(|_| ApiError::bad("Invalid exact amount"))
    }
    if let Some((min, max)) = input.split_once("..") {
        filter.amount_min = (!min.trim().is_empty()).then(|| decimal(min)).transpose()?;
        filter.amount_max = (!max.trim().is_empty()).then(|| decimal(max)).transpose()?;
        if matches!((filter.amount_min, filter.amount_max), (None, None))
            || filter
                .amount_min
                .zip(filter.amount_max)
                .is_some_and(|(min, max)| min > max)
        {
            return Err(ApiError::bad("Invalid amount range"));
        }
    } else if let Some(max) = input.strip_prefix("<=").or_else(|| input.strip_prefix('<')) {
        filter.amount_max = Some(decimal(max)?);
        filter.amount_max_exclusive = !input.starts_with("<=");
    } else if let Some(min) = input.strip_prefix(">=").or_else(|| input.strip_prefix('>')) {
        filter.amount_min = Some(decimal(min)?);
        filter.amount_min_exclusive = !input.starts_with(">=");
    } else {
        let exact = decimal(input.trim_start_matches('='))?;
        filter.amount_min = Some(exact);
        filter.amount_max = Some(exact);
    }
    Ok(())
}

#[derive(Serialize)]
struct PostingAmount {
    account: String,
    amount: Amount,
}

impl From<(String, Amount)> for PostingAmount {
    fn from((account, amount): (String, Amount)) -> Self {
        Self { account, amount }
    }
}

#[derive(Serialize)]
struct TransactionRow {
    id: i64,
    date: NaiveDate,
    entry_order: i64,
    flag: char,
    payee: Option<String>,
    narration: String,
    accounts: Vec<String>,
    tags: Vec<String>,
    links: Vec<String>,
    posting: Option<PostingAmount>,
}

impl TransactionRow {
    fn new(row: JournalRow, posting: Option<(String, Amount)>) -> Self {
        let JournalRow {
            id,
            date,
            entry_order,
            flag,
            payee,
            narration,
            accounts,
            tags,
            links,
        } = row;
        Self {
            id,
            date,
            entry_order,
            flag,
            payee,
            narration,
            accounts,
            tags,
            links,
            posting: posting.map(Into::into),
        }
    }
}

fn display_rows(
    store: &Store,
    filter: &JournalFilter,
    limit: usize,
    offset: usize,
) -> ApiResult<Vec<TransactionRow>> {
    Ok(
        internal(store.query_journal_display_page(filter, limit, offset))?
            .value
            .into_iter()
            .map(|row| TransactionRow::new(row.transaction, row.posting))
            .collect(),
    )
}

fn account_journal(params: &Params, state: &LedgerState, view: &View) -> ApiResult<Reply> {
    let (limit, offset) = params.page(200, MAX_PAGE)?;
    let account = text(params, "account").ok_or_else(|| ApiError::bad("An account is required"))?;
    let (from, to) = reports::report_window(params, view)?;
    let ccy = currency(params, view);
    let (report, total_items) = internal(
        view.store
            .account_journal_timeline_page(account, from, to, ccy, limit, offset),
    )?;
    let items: Vec<_> = report.items.into_iter().map(|item| {
        match item {
            AccountTimelineItem::Transaction(txn) => json!({
                "kind": "transaction",
                "transaction": TransactionRow::new(txn.transaction, None),
                "postings": txn.postings.into_iter().map(PostingAmount::from).collect::<Vec<_>>(),
                "delta": balances(&txn.delta), "running_balance": balances(&txn.running_balance),
            }),
            AccountTimelineItem::Balance(row) => json!({
                "kind": "balance", "date": row.date, "account": row.account, "expected": row.expected,
                "actual": row.actual, "delta": row.delta, "passed": row.passed,
                "status": match row.passed { Some(true) => "PASS", Some(false) => "FAIL", None => "UNKNOWN" },
                "entry_order": row.entry_order, "source": source(&state.root, &row.source_span),
            }),
        }
    }).collect();
    let summary = report.summary;
    let monthly_buckets = summary.monthly_buckets.iter().map(|bucket| json!({
        "month": bucket.month, "date": bucket.date, "inflow": bucket.inflow, "outflow": bucket.outflow,
        "net": bucket.net, "closing_balance": bucket.closing_balance, "unpriced_commodities": bucket.unpriced_commodities,
    })).collect::<Vec<_>>();
    let sparkline = summary.sparkline.iter().map(|point| json!({
        "date": point.date, "balance": point.balance, "unpriced_commodities": point.unpriced_commodities,
    })).collect::<Vec<_>>();
    Reply::json(json!({
        "account": account, "date_from": from, "date_to": to, "currency": ccy,
        "items": items, "total_items": total_items, "limit": limit, "offset": offset,
        "elapsed_us": report.elapsed_us,
        "summary": {
            "opening_balance": balances(&summary.opening_balance),
            "closing_balance": balances(&summary.closing_balance),
            "net_change": balances(&summary.net_change), "value_delta": summary.value_delta,
            "monthly_buckets": monthly_buckets, "sparkline": sparkline,
        },
    }))
}

fn omnibox(params: &Params, store: &Store) -> ApiResult<Reply> {
    let (limit, _) = params.page(20, 100)?;
    let query = text(params, "q").unwrap_or_default();
    let result = internal(store.omnibox_search(query, limit))?;
    let (mut transactions, mut accounts, mut payees, mut queries, mut tags) =
        (vec![], vec![], vec![], vec![], vec![]);
    for hit in result.hits {
        match hit {
            OmniboxHit::Transaction(row) => transactions.push(TransactionRow::new(row, None)),
            OmniboxHit::Account(account) => accounts.push(account),
            OmniboxHit::Payee(payee) => payees.push(payee),
            OmniboxHit::Tag(tag) => tags.push(tag),
            OmniboxHit::SavedQuery { name, query_string } => {
                queries.push(json!({ "name": name, "query_string": query_string }))
            }
        }
    }
    Reply::json(json!({
        "transactions": transactions, "accounts": accounts, "payees": payees, "queries": queries,
        "tags": tags, "elapsed_us": result.elapsed_us,
    }))
}

fn find_transaction(view: &View, id: i64) -> ApiResult<Transaction> {
    internal(view.store.get_transaction_detail(id))?
        .value
        .ok_or_else(|| ApiError::missing("Unknown transaction"))
}

fn transaction(state: &LedgerState, view: &View, id: i64) -> ApiResult<Reply> {
    let txn = find_transaction(view, id)?;
    let attachments = resolve_attachments(state, view, &txn).into_iter().enumerate().map(|(idx, entry)| {
        let label = Path::new(&entry.label).file_name().and_then(|name| name.to_str()).unwrap_or("Attachment");
        json!({ "idx": idx, "label": label, "kind": entry.kind, "status": entry.status, "source": entry.source })
    }).collect::<Vec<_>>();
    Reply::json(json!({
        "id": id, "date": txn.date, "entry_order": txn.entry_order, "flag": txn.flag, "payee": txn.payee,
        "narration": txn.narration, "tags": txn.tags, "links": txn.links, "metadata": txn.metadata,
        "source": source(&state.root, &txn.span), "postings": txn.postings, "attachments": attachments,
    }))
}

fn resolve_attachments(state: &LedgerState, view: &View, txn: &Transaction) -> Vec<AttachmentRef> {
    let documents = view
        .ledger
        .entries
        .iter()
        .filter_map(|entry| match entry {
            Entry::Document(doc)
                if (doc.date == txn.date
                    && txn.postings.iter().any(|leg| leg.account == doc.account))
                    || doc.links.iter().any(|link| txn.links.contains(link)) =>
            {
                Some(doc.clone())
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    resolve_transaction_attachments(
        state.root.parent().unwrap_or_else(|| Path::new(".")),
        txn,
        &documents,
    )
}

fn attachment(state: &LedgerState, view: &View, id: i64, index: usize) -> ApiResult<Reply> {
    let txn = find_transaction(view, id)?;
    let attachment = resolve_attachments(state, view, &txn)
        .into_iter()
        .nth(index)
        .ok_or_else(|| ApiError::missing("Unknown attachment"))?;
    match attachment.status {
        AttachmentStatus::BlockedOutsideRoot => {
            return Err(ApiError::forbidden(
                "Attachment is outside the ledger directory",
            ));
        }
        AttachmentStatus::Missing => return Err(ApiError::missing("Attachment not found")),
        AttachmentStatus::Found => {}
    }
    let path = &attachment.resolved_path;
    let root = state.root.parent().unwrap_or_else(|| Path::new("."));
    let missing = |_| ApiError::missing("Attachment not found");
    let file = open_attachment(root, path)?;
    let meta = file.metadata().map_err(missing)?;
    if !meta.is_file() {
        return Err(ApiError::missing("Attachment not found"));
    }
    let size =
        usize::try_from(meta.len()).map_err(|_| ApiError::too_large("Attachment is too large"))?;
    let ext = Path::new(&attachment.label)
        .extension()
        .or_else(|| path.extension());
    let content_type = match ext
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("avif") => "image/avif",
        Some("bmp") => "image/bmp",
        Some("tif" | "tiff") => "image/tiff",
        Some("heic" | "heif") => "image/heif",
        Some("pdf") => "application/pdf",
        _ => "application/octet-stream",
    };
    Ok(Reply::file(content_type, file, size))
}

#[cfg(unix)]
fn open_attachment(root: &Path, file: &Path) -> ApiResult<File> {
    use rustix::fs::{Mode, OFlags, open, openat};
    use rustix::io::Errno;
    use std::path::Component;

    fn lookup_error(error: Errno) -> ApiError {
        if error == Errno::LOOP {
            ApiError::forbidden("Attachment is outside the ledger directory")
        } else {
            ApiError::missing("Attachment not found")
        }
    }

    let root = root
        .canonicalize()
        .map_err(|_| ApiError::missing("Attachment not found"))?;
    let relative = file
        .strip_prefix(&root)
        .map_err(|_| ApiError::forbidden("Attachment is outside the ledger directory"))?;
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
    let mut directory =
        open(&root, flags | OFlags::DIRECTORY, Mode::empty()).map_err(lookup_error)?;
    let mut components = relative.components().peekable();
    while let Some(Component::Normal(name)) = components.next() {
        if components.peek().is_none() {
            let file = openat(&directory, name, flags, Mode::empty()).map_err(lookup_error)?;
            return Ok(File::from(file));
        }
        directory = openat(&directory, name, flags | OFlags::DIRECTORY, Mode::empty())
            .map_err(lookup_error)?;
    }
    Err(ApiError::missing("Attachment not found"))
}

#[cfg(not(unix))]
fn open_attachment(root: &Path, file: &Path) -> ApiResult<File> {
    let missing = |_| ApiError::missing("Attachment not found");
    let root = root.canonicalize().map_err(missing)?;
    let file = file.canonicalize().map_err(missing)?;
    if !file.starts_with(root) {
        return Err(ApiError::forbidden(
            "Attachment is outside the ledger directory",
        ));
    }
    File::open(file).map_err(missing)
}

fn ledger(params: &Params, root: &Path, view: &View) -> ApiResult<Reply> {
    let (limit, offset) = params.page(100, MAX_PAGE)?;
    let manifest = page(view.meta.manifest.iter(), limit, offset, |file| {
        json!({
            "file": relative(root, &file.path), "size": file.len, "lines": file.lines,
            "sha256": hex::encode(file.sha256),
        })
    });
    let (budgets, budget_count) = directive_page(
        &view.ledger.entries,
        limit,
        offset,
        |entry| matches!(entry, Entry::Custom(custom) if custom.custom_type == "budget"),
        |entry| custom_json(root, entry),
    );
    let (customs, custom_count) = directive_page(
        &view.ledger.entries,
        limit,
        offset,
        |entry| matches!(entry, Entry::Custom(custom) if custom.custom_type != "budget"),
        |entry| custom_json(root, entry),
    );
    let (assertions, assertion_count) = directive_page(
        &view.ledger.entries,
        limit,
        offset,
        |entry| matches!(entry, Entry::Balance(_)),
        |entry| {
            let Entry::Balance(row) = entry else {
                unreachable!()
            };
            json!({
                "date": row.date, "account": row.account, "expected": row.amount, "amount": row.amount,
                "tolerance": row.tolerance, "status": row.status, "passed": row.status.as_ref().map(|status| status.passed),
                "actual": row.status.as_ref().map(|status| status.actual), "delta": row.status.as_ref().map(|status| status.delta),
                "metadata": row.metadata, "source": source(root, &row.span),
            })
        },
    );
    let (notes, note_count) = directive_page(
        &view.ledger.entries,
        limit,
        offset,
        |entry| matches!(entry, Entry::Note(_)),
        |entry| {
            let Entry::Note(note) = entry else {
                unreachable!()
            };
            json!({
                "date": note.date, "account": note.account, "comment": note.comment, "tags": note.tags,
                "links": note.links, "metadata": note.metadata, "source": source(root, &note.span),
            })
        },
    );
    let diagnostics = page(view.meta.diagnostics.iter(), limit, offset, |diagnostic| {
        json!({
            "severity": diagnostic.severity, "message": diagnostic.message, "source": source(root, &diagnostic.span),
        })
    });
    Reply::json(json!({
        "counts": view.meta.counts, "load_metrics": view.metrics, "revision": view.revision,
        "cached_at": view.meta.cached_at, "manifest_hash": view.meta.manifest_hash,
        "manifest": manifest, "budgets": budgets, "customs": customs, "assertions": assertions,
        "notes": notes, "diagnostics": diagnostics, "limit": limit, "offset": offset,
        "totals": { "manifest": view.meta.manifest.len(), "budgets": budget_count, "customs": custom_count,
            "assertions": assertion_count, "notes": note_count, "diagnostics": view.meta.diagnostics.len() },
    }))
}

fn custom_json(root: &Path, entry: &Entry) -> serde_json::Value {
    let Entry::Custom(row) = entry else {
        unreachable!()
    };
    json!({
        "date": row.date, "custom_type": row.custom_type, "values": row.values,
        "metadata": row.metadata, "source": source(root, &row.span),
    })
}

fn directive_page<T>(
    entries: &[Entry],
    limit: usize,
    offset: usize,
    filter: impl Fn(&Entry) -> bool,
    mut to_wire: impl FnMut(&Entry) -> T,
) -> (Vec<T>, usize) {
    let mut items = Vec::new();
    let mut count = 0;
    for entry in entries.iter().filter(|entry| filter(entry)) {
        if count >= offset && items.len() < limit {
            items.push(to_wire(entry));
        }
        count += 1;
    }
    (items, count)
}

fn page<T, U>(
    items: impl Iterator<Item = T>,
    limit: usize,
    offset: usize,
    wire: impl FnMut(T) -> U,
) -> Vec<U> {
    items.skip(offset).take(limit).map(wire).collect()
}

#[derive(Serialize)]
struct Source<'a> {
    file: String,
    line: usize,
    end_line: usize,
    raw_text: &'a str,
}

fn source<'a>(root: &Path, span: &'a SourceSpan) -> Source<'a> {
    Source {
        file: relative(root, &span.file),
        line: span.line,
        end_line: span.end_line,
        raw_text: &span.raw_text,
    }
}

fn balances(balance: &openbeans_store::Balances) -> serde_json::Value {
    json!({ "units": balance.units, "value": balance.value, "unpriced_commodities": balance.unpriced_commodities })
}

fn text<'a>(params: &'a Params, name: &str) -> Option<&'a str> {
    params
        .get(name)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn date(params: &Params, name: &str) -> ApiResult<Option<NaiveDate>> {
    text(params, name)
        .map(|raw| {
            let date = NaiveDate::parse_from_str(raw, "%Y-%m-%d")
                .map_err(|_| ApiError::bad("Dates must use YYYY-MM-DD"))?;
            if raw != date.format("%Y-%m-%d").to_string()
                || raw.len() != 10
                || raw.starts_with("0000")
            {
                return Err(ApiError::bad("Dates must use YYYY-MM-DD"));
            }
            Ok(date)
        })
        .transpose()
}

fn window(params: &Params, view: &View) -> ApiResult<(NaiveDate, NaiveDate)> {
    let supplied_to = date(params, "to")?;
    let supplied_from = date(params, "from")?;
    let from = supplied_from.unwrap_or_else(|| match view.meta.date_from.zip(supplied_to) {
        Some((ledger_from, through)) => ledger_from.min(through),
        None => view
            .meta
            .date_from
            .or(supplied_to)
            .unwrap_or_else(|| Utc::now().date_naive()),
    });
    let to = supplied_to.unwrap_or_else(|| view.meta.date_to.unwrap_or(from).max(from));
    validate_order(from, to)?;
    Ok((from, to))
}

fn validate_order(from: NaiveDate, to: NaiveDate) -> ApiResult<()> {
    if from > to {
        return Err(ApiError::bad(
            "The start date must not be after the end date",
        ));
    }
    Ok(())
}

fn currency<'a>(params: &'a Params, view: &'a View) -> &'a str {
    text(params, "ccy").unwrap_or(&view.meta.operating_currency)
}

fn internal<T, E>(result: Result<T, E>) -> ApiResult<T> {
    result.map_err(|_| ApiError::internal())
}

fn elapsed(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX)
}
