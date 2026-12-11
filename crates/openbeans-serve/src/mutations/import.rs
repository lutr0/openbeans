use std::path::Path;
use std::sync::Arc;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use chrono::NaiveDate;
use openbeans_core::Amount;
use openbeans_core::import::{
    ImportRowStatus, StagedImport, StatementBalance, StatementFormat, default_categorization_rules,
    parse_statement, stage_import,
};
use openbeans_core::writer::preview_append_batch;
use serde::{Deserialize, Serialize};

use super::{
    EditKind, MAX_IMPORT_BYTES, MAX_TEXT, check_commodity, decode, default_account, save_preview,
    select_source, source_target, writer_error,
};
use crate::http::{ApiError, ApiResult, Reply};
use crate::state::LedgerState;

const MAX_UPLOAD: usize = 16 * 1024 * 1024;
const MAX_ROWS: usize = 500;
const SAMPLE_FILENAME: &str = "harbor-checking.camt053.xml";
const SAMPLE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<Document xmlns="urn:iso:std:iso:20022:tech:xsd:camt.053.001.08">
<BkToCstmrStmt><Stmt>
  <Id>DEMO-CHECKING-2026-03</Id>
  <Acct><Id><Othr><Id>DEMO-CHECKING</Id></Othr></Id><Ccy>USD</Ccy></Acct>
  <Bal><Tp><CdOrPrtry><Cd>OPBD</Cd></CdOrPrtry></Tp><Amt Ccy="USD">3850.00</Amt><CdtDbtInd>CRDT</CdtDbtInd><Dt><Dt>2026-03-01</Dt></Dt></Bal>
  <Bal><Tp><CdOrPrtry><Cd>CLBD</Cd></CdOrPrtry></Tp><Amt Ccy="USD">3959.05</Amt><CdtDbtInd>CRDT</CdtDbtInd><Dt><Dt>2026-03-15</Dt></Dt></Bal>
  <Ntry><NtryRef>DEMO-0312-01</NtryRef><Amt Ccy="USD">64.80</Amt><CdtDbtInd>DBIT</CdtDbtInd><BookgDt><Dt>2026-03-12</Dt></BookgDt>
    <NtryDtls><TxDtls><RltdPties><Cdtr><Nm>Trader Joe's</Nm></Cdtr></RltdPties><RmtInf><Ustrd>Weekly groceries</Ustrd></RmtInf></TxDtls></NtryDtls>
  </Ntry>
  <Ntry><NtryRef>DEMO-0313-02</NtryRef><Amt Ccy="USD">26.15</Amt><CdtDbtInd>DBIT</CdtDbtInd><BookgDt><Dt>2026-03-13</Dt></BookgDt>
    <NtryDtls><TxDtls><RltdPties><Cdtr><Nm>Amtrak</Nm></Cdtr></RltdPties><RmtInf><Ustrd>Train ticket</Ustrd></RmtInf></TxDtls></NtryDtls>
  </Ntry>
  <Ntry><NtryRef>DEMO-0314-03</NtryRef><Amt Ccy="USD">200.00</Amt><CdtDbtInd>CRDT</CdtDbtInd><BookgDt><Dt>2026-03-14</Dt></BookgDt>
    <NtryDtls><TxDtls><RltdPties><Dbtr><Nm>Harbor Studio</Nm></Dbtr></RltdPties><RmtInf><Ustrd>Invoice payment</Ustrd></RmtInf></TxDtls></NtryDtls>
  </Ntry>
</Stmt></BkToCstmrStmt></Document>
"#;

pub(super) struct PendingImport {
    revision: u64,
    staged: Arc<StagedImport>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SampleRequest {
    target_account: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ParseRequest {
    filename: String,
    text: Option<String>,
    base64: Option<String>,
    target_account: Option<String>,
}

#[derive(Serialize)]
struct StagedReply<'a> {
    import_id: &'a str,
    filename: &'a str,
    format: StatementFormat,
    target_account: &'a str,
    opening_balance: Option<&'a StatementBalance>,
    closing_balance: Option<&'a StatementBalance>,
    balance_tied: Option<bool>,
    warnings: &'a [String],
    rows: Vec<RowReply<'a>>,
}

#[derive(Serialize)]
struct RowReply<'a> {
    index: usize,
    date: NaiveDate,
    amount: String,
    commodity: &'a str,
    payee: Option<&'a str>,
    narration: &'a str,
    account: &'a str,
    status: &'static str,
    status_reason: Option<&'a str>,
    selected: bool,
}

pub(super) fn sample(body: &[u8], state: &LedgerState) -> ApiResult<Reply> {
    let target = if body.is_empty() {
        None
    } else {
        decode::<SampleRequest>(body)?.target_account
    };
    stage(state, SAMPLE_FILENAME, SAMPLE.as_bytes(), target.as_deref())
}

pub(super) fn parse(body: &[u8], state: &LedgerState) -> ApiResult<Reply> {
    let request: ParseRequest = decode(body)?;
    // Filename is only a format hint; the parser is always given upload bytes.
    let filename = request
        .filename
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default();
    if filename.is_empty() || filename.len() > 255 || filename.chars().any(char::is_control) {
        return Err(ApiError::bad("Invalid statement filename"));
    }
    let bytes = match (request.text, request.base64) {
        (Some(text), None) => text.into_bytes(),
        (None, Some(encoded)) => STANDARD
            .decode(encoded)
            .map_err(|_| ApiError::bad("Invalid base64 statement"))?,
        _ => return Err(ApiError::bad("Provide exactly one of text or base64")),
    };
    stage(state, filename, &bytes, request.target_account.as_deref())
}

fn stage(
    state: &LedgerState,
    filename: &str,
    bytes: &[u8],
    account: Option<&str>,
) -> ApiResult<Reply> {
    if bytes.len() > MAX_UPLOAD {
        return Err(ApiError::too_large(
            "Statement exceeds the upload size limit",
        ));
    }
    let view = state.view()?;
    let account = account.unwrap_or_else(|| default_account(&view));
    if account.len() > MAX_TEXT
        || !(account.starts_with("Assets:") || account.starts_with("Liabilities:"))
    {
        return Err(ApiError::bad(
            "Choose a valid asset or liability account for the statement",
        ));
    }
    let parsed = parse_statement(Path::new(filename), bytes)
        .map_err(|err| ApiError::bad(limit_text(&err.to_string()).to_owned()))?;
    if parsed.entries.is_empty() {
        return Err(ApiError::bad("The statement contains no transactions"));
    }
    if parsed.entries.len() > MAX_ROWS {
        return Err(ApiError::too_large(
            "Statement contains more than 500 transactions. Split it before importing",
        ));
    }
    for entry in &parsed.entries {
        check_commodity(&entry.amount.commodity)?;
        if std::iter::once(Some(entry.narration.as_str()))
            .chain([
                entry.payee.as_deref(),
                entry.reference.as_deref(),
                entry.entry_ref.as_deref(),
                entry.account_servicer_ref.as_deref(),
                entry.raw_category.as_deref(),
            ])
            .flatten()
            .any(|text| text.len() > MAX_TEXT)
        {
            return Err(ApiError::too_large(
                "A statement transaction field exceeds the size limit",
            ));
        }
    }
    let balance_tied = parsed.balance_tied;
    let mut staged = stage_import(
        parsed,
        &view.ledger,
        account,
        &default_categorization_rules(),
    )
    .map_err(|err| ApiError::bad(limit_text(&err.to_string()).to_owned()))?;
    staged.warnings.truncate(64);
    for warning in &mut staged.warnings {
        warning.truncate(warning.floor_char_boundary(MAX_TEXT));
        warning.shrink_to_fit();
    }
    let import_id = crate::generate_token().map_err(|_| ApiError::internal())?;
    let rows = staged
        .rows
        .iter()
        .map(|row| RowReply {
            index: row.index,
            date: row.entry.booking_date,
            amount: row.entry.amount.number.to_string(),
            commodity: &row.entry.amount.commodity,
            payee: row.entry.payee.as_deref(),
            narration: &row.entry.narration,
            account: &row.suggested_account,
            status: match &row.status {
                ImportRowStatus::New => "new",
                ImportRowStatus::PossibleDuplicate { .. } => "possible_duplicate",
                ImportRowStatus::TransferCandidate { .. } => "transfer_candidate",
            },
            status_reason: row.status_reason.as_deref().map(limit_text),
            selected: row.selected,
        })
        .collect();
    let size = stage_size(&staged);
    if size > MAX_IMPORT_BYTES {
        return Err(ApiError::too_large(
            "Statement exceeds the staging size limit",
        ));
    }
    let reply = Reply::json(StagedReply {
        import_id: &import_id,
        filename,
        format: staged.format,
        target_account: &staged.account,
        opening_balance: staged.opening_balance.as_ref(),
        closing_balance: staged.closing_balance.as_ref(),
        balance_tied,
        warnings: &staged.warnings,
        rows,
    })?;
    let pending = PendingImport {
        revision: view.revision,
        staged: Arc::new(staged),
    };
    state
        .mutations
        .imports
        .lock()
        .map_err(|_| ApiError::internal())?
        .insert(import_id, pending, size, MAX_IMPORT_BYTES)?;
    Ok(reply)
}

fn limit_text(text: &str) -> &str {
    &text[..text.floor_char_boundary(MAX_TEXT)]
}

fn stage_size(staged: &StagedImport) -> usize {
    use openbeans_core::import::{StagedImportRow, SuggestionSource};
    use std::mem::size_of;

    let optional_text = |text: &Option<String>| text.as_ref().map_or(0, String::capacity);
    let optional_amount =
        |amount: &Option<Amount>| amount.as_ref().map_or(0, |a| a.commodity.capacity());
    let strings = |values: &Vec<String>| {
        values.capacity() * size_of::<String>() + values.iter().map(String::capacity).sum::<usize>()
    };
    let balances = staged
        .opening_balance
        .iter()
        .chain(&staged.closing_balance)
        .map(|balance| balance.amount.commodity.capacity())
        .sum::<usize>();
    let mut total = size_of::<StagedImport>()
        + staged.account.capacity()
        + strings(&staged.warnings)
        + balances
        + staged.rows.capacity() * size_of::<StagedImportRow>();
    for row in &staged.rows {
        let entry = &row.entry;
        total += entry.narration.capacity()
            + entry.amount.commodity.capacity()
            + optional_text(&entry.payee)
            + optional_text(&entry.reference)
            + optional_text(&entry.entry_ref)
            + optional_text(&entry.account_servicer_ref)
            + optional_text(&entry.raw_category)
            + optional_amount(&entry.original_amount)
            + optional_amount(&entry.fee)
            + row.suggested_account.capacity()
            + strings(&row.suggested_tags)
            + optional_text(&row.status_reason);
        total += match &row.status {
            ImportRowStatus::New => 0,
            ImportRowStatus::PossibleDuplicate { matched_payee, .. } => {
                optional_text(matched_payee)
            }
            ImportRowStatus::TransferCandidate {
                counterpart_account,
            } => counterpart_account.capacity(),
        };
        if let SuggestionSource::Rule(name) = &row.suggestion_source {
            total += name.capacity();
        }
    }
    total
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PreviewRequest {
    import_id: String,
    target_file: Option<String>,
    #[serde(default)]
    rows: Vec<RowEdit>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RowEdit {
    index: usize,
    selected: bool,
    account: Option<String>,
}

pub(super) fn preview(body: &[u8], state: &LedgerState) -> ApiResult<Reply> {
    let request: PreviewRequest = decode(body)?;
    let view = state.view()?;
    let staged = {
        let mut saved = state
            .mutations
            .imports
            .lock()
            .map_err(|_| ApiError::internal())?;
        saved.expire();
        let pending = saved
            .items
            .iter()
            .find(|item| item.id == request.import_id)
            .map(|item| &item.value)
            .ok_or_else(|| {
                ApiError::conflict("Statement staging expired. Upload the statement again")
            })?;
        if pending.revision != view.revision {
            return Err(ApiError::conflict(
                "Ledger changed since staging. Upload the statement again",
            ));
        }
        Arc::clone(&pending.staged)
    };
    let source = select_source(&state.root, &view, request.target_file.as_deref())?;
    let mut overrides: Vec<Option<RowEdit>> = (0..staged.rows.len()).map(|_| None).collect();
    for edit in request.rows {
        let slot = overrides
            .get_mut(edit.index)
            .ok_or_else(|| ApiError::bad("Invalid statement row index"))?;
        if slot.is_some() {
            return Err(ApiError::bad("Repeated statement row index"));
        }
        *slot = Some(edit);
    }
    let mut selected = Vec::new();
    for (row, edit) in staged.rows.iter().zip(overrides) {
        if !edit.as_ref().map_or(row.selected, |edit| edit.selected) {
            continue;
        }
        let mut row = row.clone();
        if let Some(account) = edit.and_then(|edit| edit.account) {
            row.suggested_account = account;
        }
        if row.suggested_account.len() > MAX_TEXT || row.suggested_account == staged.account {
            return Err(ApiError::bad(
                "Choose a different counter-account from the statement account",
            ));
        }
        row.selected = true;
        selected.push(row);
    }
    if selected.is_empty() {
        return Err(ApiError::bad("Select at least one statement transaction"));
    }
    let selected = StagedImport {
        format: staged.format,
        account: staged.account.clone(),
        opening_balance: None,
        closing_balance: None,
        balance_tied: staged.balance_tied,
        rows: selected,
        warnings: Vec::new(),
    };
    let drafts = selected.to_drafts();
    let target = source_target(&state.root, &source.path)?;
    let edit = preview_append_batch(&target, &drafts).map_err(writer_error)?;
    save_preview(
        state,
        EditKind::Import,
        source,
        edit,
        drafts.len(),
        view.revision,
    )
}
