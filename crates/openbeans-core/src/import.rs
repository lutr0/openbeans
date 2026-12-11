#![forbid(unsafe_code)]

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use chrono::NaiveDate;
use quick_xml::Reader;
use quick_xml::events::Event;
use regex::Regex;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::decimal::Decimal;
use crate::model::{AccountType, Amount, Ledger, Transaction};
use crate::writer::{DraftPosting, NewTransactionDraft, is_valid_account};

#[derive(Debug, Error)]
pub enum ImportError {
    #[error("unable to detect statement format for {0}")]
    UnsupportedFormat(String),
    #[error("invalid UTF-8 or text encoding in statement: {0}")]
    Encoding(String),
    #[error("XML parse error in camt.053 statement: {0}")]
    Xml(String),
    #[error("MT940 parse error: {0}")]
    Mt940(String),
    #[error("CSV parse error: {0}")]
    Csv(String),
    #[error("invalid exact decimal amount {0:?}")]
    InvalidDecimal(String),
    #[error("invalid date {0:?}")]
    InvalidDate(String),
    #[error("invalid categorization rules: {0}")]
    InvalidRules(String),
    #[error("invalid target account {0:?}")]
    InvalidAccount(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum StatementFormat {
    Camt053,
    Mt940,
    CsvChase,
    CsvAmex,
    CsvFidelity,
    CsvVanguard,
    CsvRevolut,
    CsvIbkr,
    CsvGeneric,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatementBalance {
    pub date: NaiveDate,
    pub amount: Amount,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatementEntry {
    pub booking_date: NaiveDate,
    pub value_date: Option<NaiveDate>,
    pub amount: Amount,
    pub payee: Option<String>,
    pub narration: String,
    pub reference: Option<String>,
    pub entry_ref: Option<String>,
    pub account_servicer_ref: Option<String>,
    pub original_amount: Option<Amount>,
    pub fee: Option<Amount>,
    pub raw_category: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedStatement {
    pub format: StatementFormat,
    pub account_iban_or_id: Option<String>,
    pub currency: Option<String>,
    pub opening_balance: Option<StatementBalance>,
    pub closing_balance: Option<StatementBalance>,
    pub balance_tied: Option<bool>,
    pub entries: Vec<StatementEntry>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CategorizationRule {
    pub name: String,
    pub pattern: String,
    pub account: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub payee_override: Option<String>,
    #[serde(default)]
    pub priority: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SuggestionSource {
    Rule(String),
    LearnedFromLedger,
    TransferMatch,
    DefaultFallback,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImportRowStatus {
    New,
    PossibleDuplicate {
        matched_date: NaiveDate,
        matched_payee: Option<String>,
    },
    TransferCandidate {
        counterpart_account: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StagedImportRow {
    pub index: usize,
    pub entry: StatementEntry,
    pub suggested_account: String,
    pub suggested_tags: Vec<String>,
    pub suggestion_source: SuggestionSource,
    pub status: ImportRowStatus,
    pub status_reason: Option<String>,
    pub selected: bool,
    pub flag: char,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StagedImport {
    pub format: StatementFormat,
    pub account: String,
    pub opening_balance: Option<StatementBalance>,
    pub closing_balance: Option<StatementBalance>,
    pub balance_tied: bool,
    pub rows: Vec<StagedImportRow>,
    pub warnings: Vec<String>,
}

impl StagedImport {
    /// Converts all currently selected rows into `NewTransactionDraft` values
    /// ready for `writer::preview_append_batch`.
    pub fn to_drafts(&self) -> Vec<NewTransactionDraft> {
        self.rows
            .iter()
            .filter(|row| row.selected)
            .map(|row| row_to_draft(&self.account, row))
            .collect()
    }
}

fn row_to_draft(target_account: &str, row: &StagedImportRow) -> NewTransactionDraft {
    let entry = &row.entry;
    let mut metadata = Vec::new();
    if let Some(ref_val) = entry.reference.as_deref().filter(|s| !s.trim().is_empty()) {
        metadata.push(("bank-ref".to_owned(), ref_val.trim().to_owned()));
    }
    if let Some(entry_ref) = entry.entry_ref.as_deref().filter(|s| !s.trim().is_empty()) {
        metadata.push(("entry-ref".to_owned(), entry_ref.trim().to_owned()));
    }
    if let Some(svcr_ref) = entry
        .account_servicer_ref
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        metadata.push(("acct-svcr-ref".to_owned(), svcr_ref.trim().to_owned()));
    }
    if let Some(val_dt) = entry.value_date
        && val_dt != entry.booking_date
    {
        metadata.push((
            "value-date".to_owned(),
            val_dt.format("%Y-%m-%d").to_string(),
        ));
    }
    if let Some(orig) = &entry.original_amount {
        metadata.push((
            "original-amount".to_owned(),
            format!("{} {}", format_decimal_min2(orig.number), orig.commodity),
        ));
    }

    let mut postings = Vec::with_capacity(3);
    if let Some(fee) = &entry.fee
        && !fee.number.is_zero()
        && fee.commodity == entry.amount.commodity
    {
        let fee_abs = fee.number.checked_abs().unwrap_or(fee.number);
        let net_account = entry
            .amount
            .number
            .checked_sub(fee_abs)
            .unwrap_or(entry.amount.number);
        postings.push(DraftPosting {
            account: target_account.to_owned(),
            amount: Some(format_decimal_min2(net_account)),
            commodity: Some(entry.amount.commodity.clone()),
            ..DraftPosting::default()
        });
        postings.push(DraftPosting {
            account: "Expenses:Financial:Fees".to_owned(),
            amount: Some(format_decimal_min2(fee_abs)),
            commodity: Some(fee.commodity.clone()),
            ..DraftPosting::default()
        });
        postings.push(DraftPosting {
            account: row.suggested_account.clone(),
            ..DraftPosting::default()
        });
    } else {
        postings.push(DraftPosting {
            account: target_account.to_owned(),
            amount: Some(format_decimal_min2(entry.amount.number)),
            commodity: Some(entry.amount.commodity.clone()),
            ..DraftPosting::default()
        });
        postings.push(DraftPosting {
            account: row.suggested_account.clone(),
            ..DraftPosting::default()
        });
    }

    NewTransactionDraft {
        date: entry.booking_date,
        flag: row.flag,
        payee: entry.payee.clone(),
        narration: if entry.narration.trim().is_empty() {
            entry
                .payee
                .clone()
                .unwrap_or_else(|| "Imported transaction".to_owned())
        } else {
            entry.narration.clone()
        },
        tags: row.suggested_tags.clone(),
        links: Vec::new(),
        postings,
        metadata,
    }
}

fn format_decimal_min2(value: Decimal) -> String {
    let raw = value.to_string();
    if let Some((_, frac)) = raw.split_once('.') {
        if frac.len() >= 2 {
            raw
        } else {
            format!("{raw}{}", "0".repeat(2 - frac.len()))
        }
    } else {
        format!("{raw}.00")
    }
}

/// Automatically detects the statement format from file bytes and path hint.
pub fn detect_statement_format(path: &Path, bytes: &[u8]) -> Result<StatementFormat, ImportError> {
    let unsupported = || {
        let name = path.file_name().map_or_else(
            || "statement".to_owned(),
            |name| name.to_string_lossy().into_owned(),
        );
        ImportError::UnsupportedFormat(name)
    };
    let text = decode_text(bytes);
    let trimmed = strip_bom(&text).trim_start();
    if trimmed.is_empty() {
        return Err(unsupported());
    }

    // 1. ISO 20022 camt.053 XML
    if (trimmed.starts_with("<?xml") || trimmed.starts_with('<'))
        && (trimmed.contains("BkToCstmrStmt")
            || trimmed.contains("camt.053")
            || trimmed.contains("<Stmt>"))
    {
        return Ok(StatementFormat::Camt053);
    }

    // 2. SWIFT MT940
    if is_mt940(trimmed) {
        return Ok(StatementFormat::Mt940);
    }

    // 3. CSV profiles
    if let Some(format) = detect_csv_profile(path, trimmed) {
        return Ok(format);
    }

    Err(unsupported())
}

/// Auto-detects format and parses the statement using exact `Decimal` arithmetic.
pub fn parse_statement(path: &Path, bytes: &[u8]) -> Result<ParsedStatement, ImportError> {
    let format = detect_statement_format(path, bytes)?;
    parse_statement_with_format(format, bytes)
}

/// Parses a statement with an explicitly selected format.
pub fn parse_statement_with_format(
    format: StatementFormat,
    bytes: &[u8],
) -> Result<ParsedStatement, ImportError> {
    match format {
        StatementFormat::Camt053 => parse_camt053(bytes),
        StatementFormat::Mt940 => parse_mt940(bytes),
        StatementFormat::CsvChase
        | StatementFormat::CsvAmex
        | StatementFormat::CsvFidelity
        | StatementFormat::CsvVanguard => parse_csv_us(format, bytes),
        StatementFormat::CsvRevolut => parse_csv_revolut(bytes),
        StatementFormat::CsvIbkr => parse_csv_ibkr(bytes),
        StatementFormat::CsvGeneric => parse_csv_generic(bytes),
    }
}

/// Parses exact decimal amounts from statement strings without using floats.
/// Supports apostrophe grouping (`1'234.50`), spaces, English commas (`1,234.50`),
/// European decimal commas (`1.234,50` / `42,50`), leading `+`/`-`, and `(42.50)` negatives.
pub fn parse_statement_decimal(input: &str) -> Result<Decimal, ImportError> {
    let mut s = input.trim();
    if s.is_empty() {
        return Err(ImportError::InvalidDecimal(input.to_owned()));
    }

    let mut negative = false;
    if s.starts_with('(') && s.ends_with(')') && s.len() >= 2 {
        negative = true;
        s = s[1..s.len() - 1].trim();
    }

    if let Some(rest) = s.strip_prefix('-') {
        negative = !negative;
        s = rest.trim();
    } else if let Some(rest) = s.strip_prefix('+') {
        s = rest.trim();
    } else if let Some(rest) = s.strip_suffix('-') {
        negative = !negative;
        s = rest.trim();
    }

    // Remove grouping apostrophes (ASCII, right single quote U+2019) and spaces/NBSP.
    let cleaned: String = s
        .chars()
        .filter(|&c| !matches!(c, '\'' | '\u{2019}' | ' ' | '\u{00a0}' | '\u{202f}'))
        .collect();

    if cleaned.is_empty() {
        return Err(ImportError::InvalidDecimal(input.to_owned()));
    }

    let normalized = normalize_decimal_separators(&cleaned)
        .ok_or_else(|| ImportError::InvalidDecimal(input.to_owned()))?;
    let signed = if negative && !normalized.starts_with('-') {
        format!("-{normalized}")
    } else {
        normalized
    };
    Decimal::parse_str(&signed).map_err(|_| ImportError::InvalidDecimal(input.to_owned()))
}

fn normalize_decimal_separators(s: &str) -> Option<String> {
    let last_dot = s.rfind('.');
    let last_comma = s.rfind(',');

    match (last_dot, last_comma) {
        (None, None) => Some(s.to_owned()),
        (Some(_), None) => {
            // Multiple dots => thousands separators (e.g., 1.234.567)
            if s.matches('.').count() > 1 {
                Some(s.replace('.', ""))
            } else {
                Some(s.to_owned())
            }
        }
        (None, Some(comma_idx)) => {
            let comma_count = s.matches(',').count();
            let after_comma = &s[comma_idx + 1..];
            if comma_count == 1 {
                // Single comma: if 3 digits after comma AND >= 1 digit before AND
                // looks like English thousands? Wait: in European/MT940 CSVs "1,250" can
                // be ambiguous, but currency amounts almost always have 1 or 2 decimals
                // (or 4+ for FX). If after_comma.len() != 3, it's definitely decimal comma.
                // If after_comma.len() == 3 and before comma has 1..=3 digits, treat as decimal
                // only if before comma starts with '0', else thousands.
                let before = &s[..comma_idx];
                if after_comma.len() == 3 && !before.is_empty() && !before.starts_with('0') {
                    // e.g. 1,000 -> 1000
                    Some(s.replace(',', ""))
                } else {
                    Some(s.replace(',', "."))
                }
            } else {
                // Multiple commas => thousands separators (e.g., 1,234,567)
                Some(s.replace(',', ""))
            }
        }
        (Some(dot_idx), Some(comma_idx)) => {
            if comma_idx > dot_idx {
                // European: 1.234,56 -> 1234.56
                let without_dots = s.replace('.', "");
                Some(without_dots.replace(',', "."))
            } else {
                // English grouping: 1,234.56 -> 1234.56
                Some(s.replace(',', ""))
            }
        }
    }
}

fn parse_mt940_decimal(input: &str) -> Result<Decimal, ImportError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(ImportError::InvalidDecimal(input.to_owned()));
    }
    // In SWIFT MT940, comma is always the decimal separator.
    let normalized = trimmed.replace(',', ".");
    Decimal::parse_str(&normalized).map_err(|_| ImportError::InvalidDecimal(input.to_owned()))
}

// ============================================================================
// ISO 20022 camt.053 XML Parser
// ============================================================================

#[derive(Default)]
struct CamtBalanceAcc {
    code: String,
    amount: Option<Amount>,
    cdt_dbt: String,
    date: Option<NaiveDate>,
}

#[derive(Default)]
struct CamtTxDtlsAcc {
    amount: Option<Amount>,
    cdt_dbt: String,
    acct_svcr_ref: Option<String>,
    end_to_end_id: Option<String>,
    tx_id: Option<String>,
    dbtr_name: Option<String>,
    ultmt_dbtr_name: Option<String>,
    cdtr_name: Option<String>,
    ultmt_cdtr_name: Option<String>,
    ustrd: Vec<String>,
    strd_ref: Option<String>,
    addtl_tx_inf: Option<String>,
}

#[derive(Default)]
struct CamtEntryAcc {
    amount: Option<Amount>,
    cdt_dbt: String,
    booking_date: Option<NaiveDate>,
    value_date: Option<NaiveDate>,
    ntry_ref: Option<String>,
    acct_svcr_ref: Option<String>,
    addtl_ntry_inf: Option<String>,
    tx_details: Vec<CamtTxDtlsAcc>,
}

fn local_xml_name(raw: &[u8]) -> String {
    let slice = match raw.iter().rposition(|&b| b == b':') {
        Some(idx) => &raw[idx + 1..],
        None => raw,
    };
    String::from_utf8_lossy(slice).into_owned()
}

fn parse_camt053(bytes: &[u8]) -> Result<ParsedStatement, ImportError> {
    let mut reader = Reader::from_reader(bytes);
    reader.config_mut().trim_text(true);

    let mut buf = Vec::new();
    let mut stack: Vec<String> = Vec::new();

    let mut account_id: Option<String> = None;
    let mut account_ccy: Option<String> = None;
    let mut opening_balance: Option<StatementBalance> = None;
    let mut closing_balance: Option<StatementBalance> = None;
    let mut entries: Vec<StatementEntry> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();

    let mut cur_bal: Option<CamtBalanceAcc> = None;
    let mut cur_ntry: Option<CamtEntryAcc> = None;
    let mut cur_tx: Option<CamtTxDtlsAcc> = None;
    let mut active_amt_ccy: Option<String> = None;
    let mut text_buf = String::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) => {
                let name = local_xml_name(e.name().as_ref());
                if name == "Amt" {
                    active_amt_ccy = None;
                    for attr in e.attributes().flatten() {
                        if local_xml_name(attr.key.as_ref()) == "Ccy" {
                            active_amt_ccy =
                                attr.unescape_value().ok().map(|v| v.trim().to_owned());
                        }
                    }
                }
                if name == "Bal" && stack.last().is_some_and(|s| s == "Stmt") {
                    cur_bal = Some(CamtBalanceAcc::default());
                } else if name == "Ntry" && stack.last().is_some_and(|s| s == "Stmt") {
                    cur_ntry = Some(CamtEntryAcc::default());
                } else if name == "TxDtls" && cur_ntry.is_some() {
                    cur_tx = Some(CamtTxDtlsAcc::default());
                }
                stack.push(name);
                text_buf.clear();
            }
            Ok(Event::Text(e)) => {
                let chunk = e
                    .unescape()
                    .map_err(|err| ImportError::Xml(err.to_string()))?;
                text_buf.push_str(&chunk);
            }
            Ok(Event::CData(e)) => {
                let chunk = String::from_utf8_lossy(e.as_ref());
                text_buf.push_str(&chunk);
            }
            Ok(Event::End(ref e)) => {
                let name = local_xml_name(e.name().as_ref());
                let value = text_buf.trim().to_owned();

                if !value.is_empty() {
                    let parent = if stack.len() >= 2 {
                        Some(stack[stack.len() - 2].as_str())
                    } else {
                        None
                    };
                    let grandparent = if stack.len() >= 3 {
                        Some(stack[stack.len() - 3].as_str())
                    } else {
                        None
                    };

                    // Statement account metadata
                    if cur_bal.is_none() && cur_ntry.is_none() && stack.iter().any(|s| s == "Acct")
                    {
                        if (name == "IBAN" || (name == "Id" && parent == Some("Othr")))
                            && account_id.is_none()
                        {
                            account_id = Some(value.clone());
                        } else if name == "Ccy" && parent == Some("Acct") && account_ccy.is_none() {
                            account_ccy = Some(value.clone());
                        }
                    }

                    // Balance fields
                    if let Some(bal) = cur_bal.as_mut() {
                        match name.as_str() {
                            "Cd" if parent == Some("CdOrPrtry") => bal.code = value.clone(),
                            "Amt" => {
                                let num = parse_statement_decimal(&value)?;
                                let ccy = active_amt_ccy
                                    .clone()
                                    .or_else(|| account_ccy.clone())
                                    .unwrap_or_else(|| "USD".to_owned());
                                bal.amount = Some(Amount {
                                    number: num,
                                    commodity: ccy,
                                });
                            }
                            "CdtDbtInd" => bal.cdt_dbt = value.clone(),
                            "Dt" | "DtTm" if parent == Some("Dt") => {
                                if let Ok(d) = parse_iso_date(&value) {
                                    bal.date = Some(d);
                                }
                            }
                            _ => {}
                        }
                    }

                    // TxDtls fields
                    if let Some(tx) = cur_tx.as_mut() {
                        match name.as_str() {
                            "Amt" if parent == Some("TxDtls") || parent == Some("AmtDtls") => {
                                if let Ok(num) = parse_statement_decimal(&value) {
                                    let ccy = active_amt_ccy
                                        .clone()
                                        .or_else(|| account_ccy.clone())
                                        .unwrap_or_else(|| "USD".to_owned());
                                    tx.amount = Some(Amount {
                                        number: num,
                                        commodity: ccy,
                                    });
                                }
                            }
                            "CdtDbtInd" if parent == Some("TxDtls") => tx.cdt_dbt = value.clone(),
                            "AcctSvcrRef" if parent == Some("Refs") => {
                                tx.acct_svcr_ref = Some(value.clone());
                            }
                            "EndToEndId" if parent == Some("Refs") => {
                                if value != "NOTPROVIDED" {
                                    tx.end_to_end_id = Some(value.clone());
                                }
                            }
                            "TxId" if parent == Some("Refs") => {
                                if value != "NOTPROVIDED" {
                                    tx.tx_id = Some(value.clone());
                                }
                            }
                            "Nm" if parent == Some("Dbtr")
                                || (parent == Some("Pty") && grandparent == Some("Dbtr")) =>
                            {
                                tx.dbtr_name = Some(value.clone());
                            }
                            "Nm" if parent == Some("UltmtDbtr")
                                || (parent == Some("Pty") && grandparent == Some("UltmtDbtr")) =>
                            {
                                tx.ultmt_dbtr_name = Some(value.clone());
                            }
                            "Nm" if parent == Some("Cdtr")
                                || (parent == Some("Pty") && grandparent == Some("Cdtr")) =>
                            {
                                tx.cdtr_name = Some(value.clone());
                            }
                            "Nm" if parent == Some("UltmtCdtr")
                                || (parent == Some("Pty") && grandparent == Some("UltmtCdtr")) =>
                            {
                                tx.ultmt_cdtr_name = Some(value.clone());
                            }
                            "Ustrd" if parent == Some("RmtInf") => {
                                tx.ustrd.push(value.clone());
                            }
                            "Ref" if parent == Some("CdtrRefInf") => {
                                tx.strd_ref = Some(value.clone());
                            }
                            "AddtlTxInf" => {
                                tx.addtl_tx_inf = Some(value.clone());
                            }
                            _ => {}
                        }
                    } else if let Some(ntry) = cur_ntry.as_mut() {
                        match name.as_str() {
                            "Amt" if parent == Some("Ntry") => {
                                let num = parse_statement_decimal(&value)?;
                                let ccy = active_amt_ccy
                                    .clone()
                                    .or_else(|| account_ccy.clone())
                                    .unwrap_or_else(|| "USD".to_owned());
                                ntry.amount = Some(Amount {
                                    number: num,
                                    commodity: ccy,
                                });
                            }
                            "CdtDbtInd" if parent == Some("Ntry") => ntry.cdt_dbt = value.clone(),
                            "Dt" | "DtTm" if parent == Some("BookgDt") => {
                                ntry.booking_date = Some(parse_iso_date(&value)?);
                            }
                            "Dt" | "DtTm" if parent == Some("ValDt") => {
                                ntry.value_date = Some(parse_iso_date(&value)?);
                            }
                            "NtryRef" if parent == Some("Ntry") => {
                                ntry.ntry_ref = Some(value.clone());
                            }
                            "AcctSvcrRef" if parent == Some("Ntry") => {
                                ntry.acct_svcr_ref = Some(value.clone());
                            }
                            "AddtlNtryInf" if parent == Some("Ntry") => {
                                ntry.addtl_ntry_inf = Some(value.clone());
                            }
                            _ => {}
                        }
                    }
                }

                // Close structured accumulators
                if name == "Bal"
                    && let Some(bal) = cur_bal.take()
                    && let (Some(mut amt), Some(date)) = (bal.amount, bal.date)
                {
                    amt.number = apply_cdt_dbt(amt.number, &bal.cdt_dbt)?;
                    let sb = StatementBalance { date, amount: amt };
                    match bal.code.as_str() {
                        "OPBD" | "PRCD" if opening_balance.is_none() => {
                            if account_ccy.is_none() {
                                account_ccy = Some(sb.amount.commodity.clone());
                            }
                            opening_balance = Some(sb);
                        }
                        "CLBD" => {
                            if account_ccy.is_none() {
                                account_ccy = Some(sb.amount.commodity.clone());
                            }
                            closing_balance = Some(sb);
                        }
                        _ => {}
                    }
                } else if name == "TxDtls"
                    && let Some(tx) = cur_tx.take()
                    && let Some(ntry) = cur_ntry.as_mut()
                {
                    ntry.tx_details.push(tx);
                } else if name == "Ntry"
                    && let Some(ntry) = cur_ntry.take()
                {
                    finalize_camt_entry(ntry, &mut entries, &mut warnings)?;
                }

                if name == "Amt" {
                    active_amt_ccy = None;
                }
                stack.pop();
                text_buf.clear();
            }
            Ok(Event::Eof) => break,
            Err(err) => return Err(ImportError::Xml(err.to_string())),
            _ => {}
        }
        buf.clear();
    }

    let balance_tied = verify_statement_balance(
        opening_balance.as_ref(),
        closing_balance.as_ref(),
        &entries,
        &mut warnings,
    );

    Ok(ParsedStatement {
        format: StatementFormat::Camt053,
        account_iban_or_id: account_id,
        currency: account_ccy.or_else(|| entries.first().map(|e| e.amount.commodity.clone())),
        opening_balance,
        closing_balance,
        balance_tied,
        entries,
        warnings,
    })
}

fn apply_cdt_dbt(amount: Decimal, ind: &str) -> Result<Decimal, ImportError> {
    let abs = amount
        .checked_abs()
        .map_err(|_| ImportError::InvalidDecimal(amount.to_string()))?;
    if ind.eq_ignore_ascii_case("DBIT") {
        abs.checked_neg()
            .map_err(|_| ImportError::InvalidDecimal(amount.to_string()))
    } else {
        Ok(abs)
    }
}

fn finalize_camt_entry(
    ntry: CamtEntryAcc,
    entries: &mut Vec<StatementEntry>,
    warnings: &mut Vec<String>,
) -> Result<(), ImportError> {
    let Some(base_amount) = ntry.amount else {
        warnings.push("skipped camt.053 Ntry without Amt".to_owned());
        return Ok(());
    };
    let Some(booking_date) = ntry.booking_date.or(ntry.value_date) else {
        warnings.push("skipped camt.053 Ntry without BookgDt or ValDt".to_owned());
        return Ok(());
    };

    // If batch entry with multiple TxDtls each having an individual Amt, emit each.
    let split_batch =
        ntry.tx_details.len() > 1 && ntry.tx_details.iter().all(|tx| tx.amount.is_some());

    if split_batch {
        for tx in ntry.tx_details {
            let mut amt = tx.amount.clone().unwrap_or_else(|| base_amount.clone());
            let ind = if tx.cdt_dbt.is_empty() {
                ntry.cdt_dbt.as_str()
            } else {
                tx.cdt_dbt.as_str()
            };
            amt.number = apply_cdt_dbt(amt.number, ind)?;
            entries.push(build_camt_statement_entry(
                booking_date,
                ntry.value_date,
                amt,
                ind,
                ntry.ntry_ref.clone(),
                tx.acct_svcr_ref
                    .clone()
                    .or_else(|| ntry.acct_svcr_ref.clone()),
                ntry.addtl_ntry_inf.as_deref(),
                Some(&tx),
            ));
        }
    } else {
        let mut amt = base_amount;
        amt.number = apply_cdt_dbt(amt.number, &ntry.cdt_dbt)?;
        let tx = ntry.tx_details.first();
        entries.push(build_camt_statement_entry(
            booking_date,
            ntry.value_date,
            amt,
            &ntry.cdt_dbt,
            ntry.ntry_ref.clone(),
            tx.and_then(|t| t.acct_svcr_ref.clone())
                .or(ntry.acct_svcr_ref.clone()),
            ntry.addtl_ntry_inf.as_deref(),
            tx,
        ));
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn build_camt_statement_entry(
    booking_date: NaiveDate,
    value_date: Option<NaiveDate>,
    amount: Amount,
    cdt_dbt: &str,
    entry_ref: Option<String>,
    account_servicer_ref: Option<String>,
    addtl_ntry_inf: Option<&str>,
    tx: Option<&CamtTxDtlsAcc>,
) -> StatementEntry {
    let is_debit = cdt_dbt.eq_ignore_ascii_case("DBIT");
    let payee = tx.and_then(|t| {
        if is_debit {
            t.cdtr_name.clone().or_else(|| t.ultmt_cdtr_name.clone())
        } else {
            t.dbtr_name.clone().or_else(|| t.ultmt_dbtr_name.clone())
        }
    });

    let mut narration_parts = Vec::new();
    if let Some(t) = tx {
        for u in &t.ustrd {
            if !u.trim().is_empty() {
                narration_parts.push(u.trim().to_owned());
            }
        }
        if let Some(addtl_tx) = t.addtl_tx_inf.as_deref().filter(|s| !s.trim().is_empty())
            && !narration_parts.iter().any(|p| p == addtl_tx)
        {
            narration_parts.push(addtl_tx.trim().to_owned());
        }
    }
    if narration_parts.is_empty()
        && let Some(inf) = addtl_ntry_inf.filter(|s| !s.trim().is_empty())
    {
        narration_parts.push(inf.trim().to_owned());
    }
    let narration = if narration_parts.is_empty() {
        payee.clone().unwrap_or_else(|| "Bank entry".to_owned())
    } else {
        narration_parts.join(" ")
    };

    let reference = tx
        .and_then(|t| {
            t.strd_ref
                .clone()
                .or_else(|| t.end_to_end_id.clone())
                .or_else(|| t.tx_id.clone())
        })
        .or_else(|| account_servicer_ref.clone())
        .or_else(|| entry_ref.clone());

    StatementEntry {
        booking_date,
        value_date,
        amount,
        payee,
        narration,
        reference,
        entry_ref,
        account_servicer_ref,
        original_amount: None,
        fee: None,
        raw_category: None,
    }
}

// ============================================================================
// SWIFT MT940 Parser
// ============================================================================

fn is_mt940(text: &str) -> bool {
    let has_open = text.contains(":60F:") || text.contains(":60M:");
    let has_close = text.contains(":62F:") || text.contains(":62M:");
    has_open && has_close
}

fn parse_mt940(bytes: &[u8]) -> Result<ParsedStatement, ImportError> {
    let text = decode_text(bytes);
    let text = strip_bom(&text);

    // Split into (tag, content) pairs where a tag starts at beginning of a line like `:61:` or `:86:`.
    let mut fields: Vec<(String, String)> = Vec::new();
    for raw_line in text.lines() {
        let line = raw_line.trim_end_matches('\r');
        if line == "-" {
            continue;
        }
        if let Some((tag, rest)) = split_mt940_tag(line) {
            fields.push((tag.to_owned(), rest.to_owned()));
        } else if let Some((_, last_val)) = fields.last_mut() {
            if !last_val.is_empty() {
                last_val.push('\n');
            }
            last_val.push_str(line);
        }
    }

    let mut account_id: Option<String> = None;
    let mut currency: Option<String> = None;
    let mut opening_balance: Option<StatementBalance> = None;
    let mut closing_balance: Option<StatementBalance> = None;
    let mut entries: Vec<StatementEntry> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();

    for (tag, val) in fields {
        match tag.as_str() {
            "25" => {
                if account_id.is_none() {
                    account_id = Some(val.trim().to_owned());
                }
            }
            "60F" | "60M" => {
                let bal = parse_mt940_balance(&val)?;
                if currency.is_none() {
                    currency = Some(bal.amount.commodity.clone());
                }
                if opening_balance.is_none() {
                    opening_balance = Some(bal);
                }
            }
            "62F" | "62M" => {
                let bal = parse_mt940_balance(&val)?;
                if currency.is_none() {
                    currency = Some(bal.amount.commodity.clone());
                }
                closing_balance = Some(bal);
            }
            "61" => {
                let ccy = currency.as_deref().unwrap_or("USD");
                let entry = parse_mt940_line61(&val, ccy)?;
                entries.push(entry);
            }
            "86" => {
                if let Some(last) = entries.last_mut() {
                    apply_mt940_line86(last, &val);
                }
            }
            _ => {}
        }
    }

    let balance_tied = verify_statement_balance(
        opening_balance.as_ref(),
        closing_balance.as_ref(),
        &entries,
        &mut warnings,
    );

    Ok(ParsedStatement {
        format: StatementFormat::Mt940,
        account_iban_or_id: account_id,
        currency,
        opening_balance,
        closing_balance,
        balance_tied,
        entries,
        warnings,
    })
}

fn split_mt940_tag(line: &str) -> Option<(&str, &str)> {
    let rest = line.strip_prefix(':')?;
    let colon = rest.find(':')?;
    let tag = &rest[..colon];
    if (2..=3).contains(&tag.len())
        && tag.as_bytes()[0].is_ascii_digit()
        && tag.as_bytes()[1].is_ascii_digit()
        && tag.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        Some((tag, &rest[colon + 1..]))
    } else {
        None
    }
}

fn parse_mt940_balance(val: &str) -> Result<StatementBalance, ImportError> {
    let s = val.trim();
    if s.len() < 11 {
        return Err(ImportError::Mt940(format!(
            "balance field too short: {s:?}"
        )));
    }
    let sign_ch = s.as_bytes()[0] as char;
    let date = parse_yymmdd(&s[1..7])?;
    let ccy = s[7..10].to_ascii_uppercase();
    let mut num = parse_mt940_decimal(&s[10..])?;
    if sign_ch == 'D' {
        num = num
            .checked_neg()
            .map_err(|_| ImportError::InvalidDecimal(s[10..].to_owned()))?;
    } else if sign_ch != 'C' {
        return Err(ImportError::Mt940(format!(
            "unexpected balance indicator {sign_ch:?}"
        )));
    }
    Ok(StatementBalance {
        date,
        amount: Amount {
            number: num,
            commodity: ccy,
        },
    })
}

fn parse_mt940_line61(val: &str, ccy: &str) -> Result<StatementEntry, ImportError> {
    let mut lines = val.lines();
    let first = lines.next().unwrap_or_default().trim();
    let supplementary: Vec<&str> = lines.map(str::trim).filter(|l| !l.is_empty()).collect();

    if first.len() < 10 {
        return Err(ImportError::Mt940(format!(
            ":61: line too short: {first:?}"
        )));
    }
    let value_date = parse_yymmdd(&first[0..6])?;
    let mut pos = 6usize;
    let bytes = first.as_bytes();

    // Optional 4-digit entry date MMDD
    let mut booking_date = value_date;
    if pos + 4 <= bytes.len() && bytes[pos..pos + 4].iter().all(u8::is_ascii_digit) {
        let mm: u32 = first[pos..pos + 2]
            .parse()
            .map_err(|_| ImportError::Mt940(format!("invalid entry month in {first:?}")))?;
        let dd: u32 = first[pos + 2..pos + 4]
            .parse()
            .map_err(|_| ImportError::Mt940(format!("invalid entry day in {first:?}")))?;
        let mut year = value_date.year();
        // Handle year boundary (e.g., value date Jan, booking date Dec or vice versa).
        if value_date.month() == 1 && mm == 12 {
            year -= 1;
        } else if value_date.month() == 12 && mm == 1 {
            year += 1;
        }
        if let Some(d) = NaiveDate::from_ymd_opt(year, mm, dd) {
            booking_date = d;
        }
        pos += 4;
    }

    // Credit/Debit mark: C, D, RC, RD
    let is_debit = if first[pos..].starts_with("RC") {
        pos += 2;
        true
    } else if first[pos..].starts_with("RD") {
        pos += 2;
        false
    } else if first[pos..].starts_with('D') {
        pos += 1;
        true
    } else if first[pos..].starts_with('C') {
        pos += 1;
        false
    } else {
        return Err(ImportError::Mt940(format!(
            "missing C/D mark in :61: {first:?}"
        )));
    };

    // Optional single-letter funds code (if followed by a digit)
    if pos + 1 < bytes.len() && bytes[pos].is_ascii_alphabetic() && bytes[pos + 1].is_ascii_digit()
    {
        pos += 1;
    }

    // Amount digits + comma
    let amt_start = pos;
    while pos < bytes.len() && (bytes[pos].is_ascii_digit() || bytes[pos] == b',') {
        pos += 1;
    }
    let amt_str = &first[amt_start..pos];
    let mut number = parse_mt940_decimal(amt_str)?;
    if is_debit {
        number = number
            .checked_neg()
            .map_err(|_| ImportError::InvalidDecimal(amt_str.to_owned()))?;
    }

    // Transaction type identification code (4 chars like NTRF, NMSC, FCHG, S103)
    if pos + 4 <= bytes.len() {
        pos += 4;
    }

    let ref_part = first[pos..].trim();
    let (cust_ref, bank_ref) = match ref_part.split_once("//") {
        Some((c, b)) => (non_empty_not_nonref(c), non_empty_not_nonref(b)),
        None => (non_empty_not_nonref(ref_part), None),
    };

    let narration = if !supplementary.is_empty() {
        supplementary.join(" ")
    } else {
        cust_ref
            .clone()
            .or_else(|| bank_ref.clone())
            .unwrap_or_else(|| "MT940 entry".to_owned())
    };

    Ok(StatementEntry {
        booking_date,
        value_date: Some(value_date),
        amount: Amount {
            number,
            commodity: ccy.to_owned(),
        },
        payee: None,
        narration,
        reference: cust_ref.or_else(|| bank_ref.clone()),
        entry_ref: None,
        account_servicer_ref: bank_ref,
        original_amount: None,
        fee: None,
        raw_category: None,
    })
}

fn non_empty_not_nonref(s: &str) -> Option<String> {
    let t = s.trim();
    if t.is_empty() || t.eq_ignore_ascii_case("NONREF") {
        None
    } else {
        Some(t.to_owned())
    }
}

fn apply_mt940_line86(entry: &mut StatementEntry, val: &str) {
    let flat: String = val
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if flat.is_empty() {
        return;
    }

    // Check for ZKA/SEPA structured subfields like `?20... ?32Payee Name`.
    if flat.contains("?20") || flat.contains("?32") || flat.contains("?00") {
        let mut subfields: BTreeMap<String, String> = BTreeMap::new();
        let parts: Vec<&str> = flat.split('?').collect();
        for part in parts.into_iter().skip(1) {
            if part.len() >= 2 && part.as_bytes()[..2].iter().all(u8::is_ascii_digit) {
                let code = part[..2].to_owned();
                let body = part[2..].trim().to_owned();
                if !body.is_empty() {
                    subfields
                        .entry(code)
                        .and_modify(|e| {
                            e.push(' ');
                            e.push_str(&body);
                        })
                        .or_insert(body);
                }
            }
        }
        let payee_parts: Vec<&str> = ["32", "33"]
            .iter()
            .filter_map(|k| subfields.get(*k).map(String::as_str))
            .collect();
        if !payee_parts.is_empty() {
            entry.payee = Some(payee_parts.join(" "));
        }
        let narr_parts: Vec<&str> = ["20", "21", "22", "23", "24", "25", "26", "27", "28", "29"]
            .iter()
            .filter_map(|k| subfields.get(*k).map(String::as_str))
            .collect();
        if !narr_parts.is_empty() {
            entry.narration = narr_parts.join(" ");
        } else if let Some(p) = &entry.payee {
            entry.narration = p.clone();
        }
    } else {
        entry.narration = flat;
    }
}

use chrono::Datelike;

fn parse_yymmdd(s: &str) -> Result<NaiveDate, ImportError> {
    if s.len() != 6 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ImportError::InvalidDate(s.to_owned()));
    }
    let yy: i32 = s[0..2]
        .parse()
        .map_err(|_| ImportError::InvalidDate(s.to_owned()))?;
    let mm: u32 = s[2..4]
        .parse()
        .map_err(|_| ImportError::InvalidDate(s.to_owned()))?;
    let dd: u32 = s[4..6]
        .parse()
        .map_err(|_| ImportError::InvalidDate(s.to_owned()))?;
    let year = if yy <= 79 { 2000 + yy } else { 1900 + yy };
    NaiveDate::from_ymd_opt(year, mm, dd).ok_or_else(|| ImportError::InvalidDate(s.to_owned()))
}

// ============================================================================
// CSV Detection & Parsers
// ============================================================================

fn detect_delimiter(line: &str) -> u8 {
    let mut commas = 0usize;
    let mut semicolons = 0usize;
    let mut tabs = 0usize;
    let mut in_quotes = false;
    for b in line.bytes() {
        match b {
            b'"' => in_quotes = !in_quotes,
            b',' if !in_quotes => commas += 1,
            b';' if !in_quotes => semicolons += 1,
            b'\t' if !in_quotes => tabs += 1,
            _ => {}
        }
    }
    if semicolons >= commas && semicolons > 0 {
        b';'
    } else if commas > 0 {
        b','
    } else if tabs > 0 {
        b'\t'
    } else {
        b','
    }
}

fn normalized_headers(line: &str, delim: u8) -> Vec<String> {
    let mut rdr = csv::ReaderBuilder::new()
        .has_headers(false)
        .delimiter(delim)
        .from_reader(line.as_bytes());
    let mut record = csv::StringRecord::new();
    if rdr.read_record(&mut record).unwrap_or(false) {
        record
            .iter()
            .map(|h| h.trim().trim_start_matches('\u{feff}').to_ascii_lowercase())
            .collect()
    } else {
        Vec::new()
    }
}

fn csv_header_lines(text: &str) -> impl Iterator<Item = (&str, &str)> {
    std::iter::successors(Some(text), |suffix| {
        suffix.split_once('\n').map(|(_, rest)| rest)
    })
    .filter_map(|suffix| {
        let line = suffix.lines().next()?.trim();
        (!line.is_empty()).then_some((suffix, line))
    })
}

fn detect_csv_profile(path: &Path, text: &str) -> Option<StatementFormat> {
    let filename = path
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    let named_amex = filename
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|part| part == "amex")
        || filename.contains("americanexpress")
        || filename.contains("american-express")
        || filename.contains("american_express")
        || filename.contains("american express");

    let mut generic = None;
    let mut lines = csv_header_lines(text);
    for idx in 0..25 {
        let Some((_, line)) = lines.next() else {
            break;
        };
        let lower = line.to_ascii_lowercase();
        if lower.starts_with("statement,header,")
            || lower.starts_with("cash transactions,header,")
            || lower.starts_with("deposits & withdrawals,header,")
            || lower.starts_with("dividends,header,")
        {
            return Some(StatementFormat::CsvIbkr);
        }
        let hdrs = normalized_headers(line, detect_delimiter(line));
        if col_index(&hdrs, &["total value"]).is_some()
            && col_index(&hdrs, &["investment name"]).is_some()
            && col_index(&hdrs, &["shares"]).is_some()
        {
            // Vanguard downloads can list any number of holdings before their transactions.
            return lines
                .any(|(_, line)| {
                    let headers = normalized_headers(line, detect_delimiter(line));
                    us_csv_profile(&headers, false) == Some(StatementFormat::CsvVanguard)
                })
                .then_some(StatementFormat::CsvVanguard);
        }
        if let Some(format) = us_csv_profile(&hdrs, named_amex) {
            return Some(format);
        }
        let has = |needle: &str| hdrs.iter().any(|header| header == needle);
        let has_any = |needles: &[&str]| needles.iter().any(|n| has(n));

        // Revolut
        if has("type")
            && has("product")
            && has("started date")
            && has("completed date")
            && has("amount")
            && has("fee")
            && has("currency")
        {
            return Some(StatementFormat::CsvRevolut);
        }

        if is_split_statement_header(&hdrs) || idx == 0 && is_generic_csv_header(&hdrs) {
            generic = Some(StatementFormat::CsvGeneric);
        }

        // IBKR Flex flat CSV
        if has_any(&["currencyprimary", "activitydescription", "fxratetobase"])
            && has_any(&["date/time", "settledate", "reportdate", "datetime"])
            && has("amount")
        {
            return Some(StatementFormat::CsvIbkr);
        }
    }

    generic
}

fn us_csv_profile(headers: &[String], allow_short_amex: bool) -> Option<StatementFormat> {
    let has_all = |names: &[&str]| {
        names
            .iter()
            .all(|name| col_index(headers, &[*name]).is_some())
    };
    if has_all(&["amount", "description"])
        && (has_all(&["details", "posting date", "balance"])
            || has_all(&["transaction date", "post date", "type"]))
    {
        Some(StatementFormat::CsvChase)
    } else if has_all(&["date", "description", "amount"])
        && (allow_short_amex
            || col_index(
                headers,
                &[
                    "card member",
                    "extended details",
                    "appears on your statement as",
                ],
            )
            .is_some())
    {
        Some(StatementFormat::CsvAmex)
    } else if has_all(&["run date", "action", "symbol"])
        && col_index(headers, &["amount ($)", "amount"]).is_some()
    {
        Some(StatementFormat::CsvFidelity)
    } else if has_all(&[
        "account number",
        "trade date",
        "transaction type",
        "net amount",
    ]) {
        Some(StatementFormat::CsvVanguard)
    } else {
        None
    }
}

fn is_split_statement_header(headers: &[String]) -> bool {
    col_index(
        headers,
        &[
            "trade date",
            "booking date",
            "buchungsdatum",
            "abschlussdatum",
        ],
    )
    .is_some()
        && headers.iter().any(|h| is_debit_col_name(h))
        && headers.iter().any(|h| is_credit_col_name(h))
        && col_index(
            headers,
            &[
                "description1",
                "beschreibung1",
                "balance",
                "saldo",
                "transaction no.",
                "transaktions-nr.",
            ],
        )
        .is_some()
}

fn is_generic_csv_header(headers: &[String]) -> bool {
    headers.iter().any(|h| is_date_col_name(h))
        && (headers.iter().any(|h| is_amount_col_name(h))
            || headers.iter().any(|h| is_debit_col_name(h))
                && headers.iter().any(|h| is_credit_col_name(h)))
}

fn csv_reader(text: &str, delim: u8) -> csv::Reader<&[u8]> {
    csv::ReaderBuilder::new()
        .has_headers(true)
        .flexible(true)
        .delimiter(delim)
        .from_reader(text.as_bytes())
}

fn col_index(headers: &[String], candidates: &[&str]) -> Option<usize> {
    for candidate in candidates {
        if let Some(pos) = headers.iter().position(|h| h == candidate) {
            return Some(pos);
        }
    }
    None
}

fn get_field(record: &csv::StringRecord, idx: Option<usize>) -> &str {
    idx.and_then(|i| record.get(i)).map(str::trim).unwrap_or("")
}

fn parse_csv_us(format: StatementFormat, bytes: &[u8]) -> Result<ParsedStatement, ImportError> {
    let text = decode_text(bytes);
    let (table, delimiter, headers) = csv_header_lines(strip_bom(&text))
        .take(if format == StatementFormat::CsvVanguard {
            usize::MAX
        } else {
            25
        })
        .find_map(|(table, line)| {
            let delimiter = detect_delimiter(line);
            let headers = normalized_headers(line, delimiter);
            (us_csv_profile(&headers, true) == Some(format)).then_some((table, delimiter, headers))
        })
        .ok_or_else(|| ImportError::Csv(format!("missing {format:?} transaction header")))?;
    let column = |names: &[&str]| col_index(&headers, names);
    let i_date = match format {
        StatementFormat::CsvChase => column(&["posting date", "post date"]),
        StatementFormat::CsvAmex => column(&["date"]),
        StatementFormat::CsvFidelity => column(&["run date"]),
        StatementFormat::CsvVanguard => column(&["trade date"]),
        _ => unreachable!(),
    };
    let i_value_date = column(&["settlement date", "transaction date"]);
    let i_amount = column(&["net amount", "amount ($)", "amount"]);
    let i_currency = column(&["currency", "currency code"]);
    let i_account = column(&["account number", "account #"]);
    let i_description = match format {
        StatementFormat::CsvVanguard => column(&["investment name"]),
        _ => column(&["description"]),
    };
    let i_symbol = column(&["symbol"]);
    let i_detail = match format {
        StatementFormat::CsvFidelity => column(&["action"]),
        StatementFormat::CsvVanguard => column(&["transaction description", "transaction type"]),
        _ => column(&["memo"]),
    };
    let i_category = column(&["category", "action", "transaction type", "type"]);
    let i_reference = column(&["reference", "transaction id"]);
    let brokerage = matches!(
        format,
        StatementFormat::CsvFidelity | StatementFormat::CsvVanguard
    );

    let mut entries = Vec::new();
    let mut warnings = Vec::new();
    let mut account_id = None;
    let mut multiple_accounts = false;
    let mut currency = None;
    for (row_idx, record) in csv_reader(table, delimiter).records().enumerate() {
        let record = record.map_err(|e| ImportError::Csv(format!("row {}: {e}", row_idx + 1)))?;
        let date_raw = get_field(&record, i_date);
        if date_raw.is_empty() {
            continue;
        }
        if format == StatementFormat::CsvFidelity
            && (date_raw.starts_with("Date downloaded")
                || date_raw.starts_with("The data and information in this spreadsheet"))
        {
            break;
        }
        let booking_date = parse_us_csv_date(date_raw)?;
        let value_date = match get_field(&record, i_value_date) {
            "" | "--" => None,
            date => Some(parse_us_csv_date(date)?),
        };
        let amount_raw = get_field(&record, i_amount);
        if brokerage && matches!(amount_raw, "" | "--") {
            warnings.push(format!(
                "row {}: ignored brokerage entry without a cash amount",
                row_idx + 1
            ));
            continue;
        }
        let mut number = parse_us_csv_amount(amount_raw)?;
        if format == StatementFormat::CsvAmex {
            // Amex reports charges as positive and payments and credits as negative.
            number = number
                .checked_neg()
                .map_err(|_| ImportError::InvalidDecimal(amount_raw.to_owned()))?;
        }
        let commodity = csv_currency(get_field(&record, i_currency));
        currency.get_or_insert_with(|| commodity.clone());

        let account = get_field(&record, i_account);
        if !account.is_empty() {
            if let Some(first) = account_id.as_deref() {
                multiple_accounts |= first != account;
            } else {
                account_id = Some(account.to_owned());
            }
        }

        let description = get_field(&record, i_description);
        let payee = if description.is_empty() {
            get_field(&record, i_symbol)
        } else {
            description
        };
        let detail = get_field(&record, i_detail);
        let reference = non_empty(get_field(&record, i_reference));
        entries.push(StatementEntry {
            booking_date,
            value_date,
            amount: Amount { number, commodity },
            payee: non_empty(payee),
            narration: join_description(payee, detail),
            reference: reference.clone(),
            entry_ref: reference,
            account_servicer_ref: None,
            original_amount: None,
            fee: None,
            raw_category: non_empty(get_field(&record, i_category)),
        });
    }
    if multiple_accounts {
        account_id = None;
        warnings
            .push("statement contains multiple accounts; review rows before importing".to_owned());
    }
    Ok(ParsedStatement {
        format,
        account_iban_or_id: account_id,
        currency,
        opening_balance: None,
        closing_balance: None,
        balance_tied: None,
        entries,
        warnings,
    })
}

fn parse_us_csv_amount(raw: &str) -> Result<Decimal, ImportError> {
    // A dollar mark in these exports indicates presentation, not transaction direction.
    if let Some((prefix, rest)) = raw.split_once('$')
        && matches!(prefix.trim_end(), "" | "(" | "+" | "-")
    {
        let unmarked = format!("{prefix}{rest}");
        return parse_statement_decimal(&unmarked)
            .map_err(|_| ImportError::InvalidDecimal(raw.to_owned()));
    }
    parse_statement_decimal(raw)
}

fn join_description(description: &str, detail: &str) -> String {
    match (description, detail) {
        ("", "") => "Imported transaction".to_owned(),
        ("", detail) => detail.to_owned(),
        (description, detail) if detail.is_empty() || detail == description => {
            description.to_owned()
        }
        (description, detail) => format!("{description} - {detail}"),
    }
}

fn csv_currency(raw: &str) -> String {
    if raw.is_empty() {
        "USD".to_owned()
    } else {
        raw.to_ascii_uppercase()
    }
}

fn parse_csv_split_statement(text: &str) -> Result<ParsedStatement, ImportError> {
    let mut table = text;

    let mut account_id: Option<String> = None;
    let mut currency: Option<String> = None;
    let mut opening_amt: Option<Decimal> = None;
    let mut closing_amt: Option<Decimal> = None;
    let mut from_date: Option<NaiveDate> = None;
    let mut until_date: Option<NaiveDate> = None;
    let delimiter = loop {
        if table.is_empty() {
            return Err(ImportError::Csv(
                "could not locate transaction header row".to_owned(),
            ));
        }
        let (line, rest) = table.split_once('\n').unwrap_or((table, ""));
        let trimmed = line.trim();
        let d = detect_delimiter(trimmed);
        let cols = normalized_headers(trimmed, d);
        if is_split_statement_header(&cols) {
            break d;
        }
        table = rest;

        // Read account and balance metadata above the transaction table.
        if let Some((k, v)) = trimmed.split_once(char::from(d)) {
            let key = k
                .trim()
                .trim_matches('"')
                .trim_end_matches(':')
                .to_ascii_lowercase();
            let val = v.trim().trim_matches('"').trim();
            if val.is_empty() {
                continue;
            }
            match key.as_str() {
                "iban" => {
                    account_id = Some(val.to_owned());
                }
                "account number" | "kontonummer" if account_id.is_none() => {
                    account_id = Some(val.to_owned());
                }
                "currency" | "währung" | "waehrung" => {
                    currency = Some(val.to_ascii_uppercase());
                }
                "opening balance" | "anfangssaldo" => {
                    opening_amt = parse_statement_decimal(val).ok();
                }
                "closing balance" | "schlusssaldo" => {
                    closing_amt = parse_statement_decimal(val).ok();
                }
                "from" | "von" => {
                    from_date = parse_flexible_date(val).ok();
                }
                "until" | "bis" => {
                    until_date = parse_flexible_date(val).ok();
                }
                _ => {}
            }
        }
    };
    let mut rdr = csv_reader(table, delimiter);
    let headers: Vec<String> = rdr
        .headers()
        .map_err(|e| ImportError::Csv(e.to_string()))?
        .iter()
        .map(|h| h.trim().to_ascii_lowercase())
        .collect();

    let i_book = col_index(
        &headers,
        &[
            "booking date",
            "buchungsdatum",
            "trade date",
            "abschlussdatum",
        ],
    )
    .ok_or_else(|| ImportError::Csv("missing booking/trade date column".to_owned()))?;
    let i_valuta = col_index(&headers, &["value date", "valutadatum"]);
    let i_ccy = col_index(&headers, &["currency", "währung", "waehrung"]);
    let i_debit = headers.iter().position(|h| is_debit_col_name(h));
    let i_credit = headers.iter().position(|h| is_credit_col_name(h));
    let i_d1 = col_index(
        &headers,
        &[
            "description1",
            "beschreibung1",
            "description",
            "beschreibung",
        ],
    );
    let i_d2 = col_index(&headers, &["description2", "beschreibung2"]);
    let i_d3 = col_index(&headers, &["description3", "beschreibung3"]);
    let i_ref = col_index(
        &headers,
        &["transaction no.", "transaktions-nr.", "reference"],
    );

    let mut entries = Vec::new();
    let mut warnings = Vec::new();
    for (row_idx, rec) in rdr.records().enumerate() {
        let rec = rec.map_err(|e| ImportError::Csv(format!("row {}: {e}", row_idx + 1)))?;
        let date_raw = get_field(&rec, Some(i_book));
        if date_raw.is_empty() {
            continue;
        }
        let booking_date = parse_flexible_date(date_raw)?;
        let value_date = non_empty(get_field(&rec, i_valuta))
            .map(|d| parse_flexible_date(&d))
            .transpose()?;

        let debit_raw = get_field(&rec, i_debit);
        let credit_raw = get_field(&rec, i_credit);
        let amount_num = parse_debit_credit(debit_raw, credit_raw)?;

        let ccy = non_empty(get_field(&rec, i_ccy))
            .map(|s| s.to_ascii_uppercase())
            .or_else(|| currency.clone())
            .unwrap_or_else(|| "USD".to_owned());
        if currency.is_none() {
            currency = Some(ccy.clone());
        }

        let d1 = non_empty(get_field(&rec, i_d1));
        let d2 = non_empty(get_field(&rec, i_d2));
        let d3 = non_empty(get_field(&rec, i_d3));
        let parts: Vec<&str> = [d1.as_deref(), d2.as_deref(), d3.as_deref()]
            .into_iter()
            .flatten()
            .collect();
        let narration = if parts.is_empty() {
            "Imported transaction".to_owned()
        } else {
            parts.join("; ")
        };

        let tx_ref = non_empty(get_field(&rec, i_ref));
        entries.push(StatementEntry {
            booking_date,
            value_date,
            amount: Amount {
                number: amount_num,
                commodity: ccy,
            },
            payee: d1,
            narration,
            reference: tx_ref.clone(),
            entry_ref: tx_ref,
            account_servicer_ref: None,
            original_amount: None,
            fee: None,
            raw_category: None,
        });
    }

    let ccy_final = currency.clone().unwrap_or_else(|| "USD".to_owned());
    let opening_balance = opening_amt.map(|n| StatementBalance {
        date: from_date
            .or_else(|| entries.iter().map(|e| e.booking_date).min())
            .unwrap_or_else(|| NaiveDate::from_ymd_opt(1970, 1, 1).unwrap()),
        amount: Amount {
            number: n,
            commodity: ccy_final.clone(),
        },
    });
    let closing_balance = closing_amt.map(|n| StatementBalance {
        date: until_date
            .or_else(|| entries.iter().map(|e| e.booking_date).max())
            .unwrap_or_else(|| NaiveDate::from_ymd_opt(1970, 1, 1).unwrap()),
        amount: Amount {
            number: n,
            commodity: ccy_final,
        },
    });
    let balance_tied = verify_statement_balance(
        opening_balance.as_ref(),
        closing_balance.as_ref(),
        &entries,
        &mut warnings,
    );

    Ok(ParsedStatement {
        format: StatementFormat::CsvGeneric,
        account_iban_or_id: account_id,
        currency,
        opening_balance,
        closing_balance,
        balance_tied,
        entries,
        warnings,
    })
}

fn parse_csv_revolut(bytes: &[u8]) -> Result<ParsedStatement, ImportError> {
    let text = decode_text(bytes);
    let text = strip_bom(&text).trim();
    let first_line = text.lines().next().unwrap_or_default();
    let delim = detect_delimiter(first_line);
    let mut rdr = csv_reader(text, delim);
    let headers: Vec<String> = rdr
        .headers()
        .map_err(|e| ImportError::Csv(e.to_string()))?
        .iter()
        .map(|h| h.trim().to_ascii_lowercase())
        .collect();

    let i_type = col_index(&headers, &["type"]);
    let i_started = col_index(&headers, &["started date"]);
    let i_completed = col_index(&headers, &["completed date"]);
    let i_desc = col_index(&headers, &["description"]);
    let i_amount = col_index(&headers, &["amount"])
        .ok_or_else(|| ImportError::Csv("Revolut CSV missing Amount column".to_owned()))?;
    let i_fee = col_index(&headers, &["fee"]);
    let i_ccy = col_index(&headers, &["currency"]);
    let i_state = col_index(&headers, &["state"]);

    let mut entries = Vec::new();
    let mut warnings = Vec::new();
    let mut currency = None;

    for (row_idx, rec) in rdr.records().enumerate() {
        let rec = rec.map_err(|e| ImportError::Csv(format!("row {}: {e}", row_idx + 1)))?;
        let state = get_field(&rec, i_state);
        if !state.is_empty() && !state.eq_ignore_ascii_case("COMPLETED") {
            warnings.push(format!(
                "skipped Revolut row {} with state {state:?}",
                row_idx + 1
            ));
            continue;
        }
        let completed_raw = get_field(&rec, i_completed);
        let started_raw = get_field(&rec, i_started);
        let date_raw = if !completed_raw.is_empty() {
            completed_raw
        } else {
            started_raw
        };
        if date_raw.is_empty() {
            continue;
        }
        let booking_date = parse_flexible_date(date_raw)?;
        let value_date = non_empty(started_raw).and_then(|s| parse_flexible_date(&s).ok());
        let amount_num = parse_statement_decimal(get_field(&rec, Some(i_amount)))?;
        let ccy = non_empty(get_field(&rec, i_ccy))
            .map(|s| s.to_ascii_uppercase())
            .unwrap_or_else(|| "USD".to_owned());
        if currency.is_none() {
            currency = Some(ccy.clone());
        }

        let fee_raw = get_field(&rec, i_fee);
        let fee = if !fee_raw.is_empty() {
            let fee_num = parse_statement_decimal(fee_raw)?;
            if !fee_num.is_zero() {
                Some(Amount {
                    number: fee_num,
                    commodity: ccy.clone(),
                })
            } else {
                None
            }
        } else {
            None
        };

        let desc = get_field(&rec, i_desc);
        let tx_type = get_field(&rec, i_type);
        let payee = non_empty(desc);
        let narration = if !desc.is_empty() {
            desc.to_owned()
        } else if !tx_type.is_empty() {
            tx_type.to_owned()
        } else {
            "Revolut transaction".to_owned()
        };

        entries.push(StatementEntry {
            booking_date,
            value_date,
            amount: Amount {
                number: amount_num,
                commodity: ccy,
            },
            payee,
            narration,
            reference: None,
            entry_ref: None,
            account_servicer_ref: None,
            original_amount: None,
            fee,
            raw_category: non_empty(tx_type),
        });
    }

    Ok(ParsedStatement {
        format: StatementFormat::CsvRevolut,
        account_iban_or_id: None,
        currency,
        opening_balance: None,
        closing_balance: None,
        balance_tied: None,
        entries,
        warnings,
    })
}

fn parse_csv_ibkr(bytes: &[u8]) -> Result<ParsedStatement, ImportError> {
    let text = decode_text(bytes);
    let text = strip_bom(&text).trim();

    let is_activity = text.lines().take(25).any(|l| {
        let lower = l.to_ascii_lowercase();
        lower.starts_with("statement,header,")
            || lower.starts_with("cash transactions,header,")
            || lower.starts_with("deposits & withdrawals,header,")
            || lower.starts_with("dividends,header,")
    });

    if is_activity {
        parse_csv_ibkr_activity(text)
    } else {
        parse_csv_ibkr_flex(text)
    }
}

fn parse_csv_ibkr_activity(text: &str) -> Result<ParsedStatement, ImportError> {
    let mut rdr = csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .from_reader(text.as_bytes());

    let mut section_headers: HashMap<String, Vec<String>> = HashMap::new();
    let mut entries = Vec::new();
    let mut account_id = None;
    let mut currency = None;

    for (row_idx, rec) in rdr.records().enumerate() {
        let rec = rec.map_err(|e| ImportError::Csv(format!("IBKR row {}: {e}", row_idx + 1)))?;
        if rec.len() < 3 {
            continue;
        }
        let section = rec[0].trim().to_ascii_lowercase();
        let row_kind = rec[1].trim().to_ascii_lowercase();

        if section == "account information" && row_kind == "data" && rec.len() >= 4 {
            let field = rec[2].trim().to_ascii_lowercase();
            if field == "account" && account_id.is_none() {
                account_id = non_empty(rec[3].trim());
            } else if field == "base currency" && currency.is_none() {
                currency = non_empty(rec[3].trim()).map(|s| s.to_ascii_uppercase());
            }
            continue;
        }

        if row_kind == "header" {
            let hdrs: Vec<String> = rec
                .iter()
                .skip(2)
                .map(|h| h.trim().to_ascii_lowercase())
                .collect();
            section_headers.insert(section, hdrs);
            continue;
        }

        if row_kind != "data" {
            continue;
        }

        if !matches!(
            section.as_str(),
            "deposits & withdrawals"
                | "dividends"
                | "withholding tax"
                | "interest"
                | "fees"
                | "cash transactions"
        ) {
            continue;
        }

        let Some(hdrs) = section_headers.get(&section) else {
            continue;
        };
        let fields: Vec<&str> = rec.iter().skip(2).map(str::trim).collect();
        let get = |names: &[&str]| -> &str {
            col_index(hdrs, names)
                .and_then(|i| fields.get(i).copied())
                .unwrap_or("")
        };

        let ccy_raw = get(&["currency", "currencyprimary"]);
        if ccy_raw.eq_ignore_ascii_case("total")
            || ccy_raw.to_ascii_lowercase().starts_with("total")
        {
            continue;
        }
        let date_raw = get(&["settle date", "date", "date/time", "reportdate"]);
        let amt_raw = get(&["amount"]);
        if date_raw.is_empty() || amt_raw.is_empty() {
            continue;
        }
        let booking_date = parse_flexible_date(date_raw)?;
        let amount_num = parse_statement_decimal(amt_raw)?;
        let ccy = non_empty(ccy_raw)
            .map(|s| s.to_ascii_uppercase())
            .or_else(|| currency.clone())
            .unwrap_or_else(|| "USD".to_owned());
        let desc = get(&["description", "activitydescription"]);
        let sym = get(&["symbol"]);
        let narration = if !desc.is_empty() {
            desc.to_owned()
        } else if !sym.is_empty() {
            format!("{section} {sym}")
        } else {
            format!("IBKR {section}")
        };
        entries.push(StatementEntry {
            booking_date,
            value_date: None,
            amount: Amount {
                number: amount_num,
                commodity: ccy,
            },
            payee: Some("Interactive Brokers".to_owned()),
            narration,
            reference: non_empty(get(&["transactionid", "code"])),
            entry_ref: None,
            account_servicer_ref: None,
            original_amount: None,
            fee: None,
            raw_category: Some(section),
        });
    }

    Ok(ParsedStatement {
        format: StatementFormat::CsvIbkr,
        account_iban_or_id: account_id,
        currency,
        opening_balance: None,
        closing_balance: None,
        balance_tied: None,
        entries,
        warnings: Vec::new(),
    })
}

fn parse_csv_ibkr_flex(text: &str) -> Result<ParsedStatement, ImportError> {
    let first_line = text.lines().next().unwrap_or_default();
    let delim = detect_delimiter(first_line);
    let mut rdr = csv_reader(text, delim);
    let headers: Vec<String> = rdr
        .headers()
        .map_err(|e| ImportError::Csv(e.to_string()))?
        .iter()
        .map(|h| h.trim().to_ascii_lowercase())
        .collect();

    let i_date = col_index(
        &headers,
        &["date/time", "settledate", "reportdate", "datetime", "date"],
    )
    .ok_or_else(|| ImportError::Csv("IBKR Flex CSV missing date column".to_owned()))?;
    let i_amount = col_index(&headers, &["amount"])
        .ok_or_else(|| ImportError::Csv("IBKR Flex CSV missing Amount column".to_owned()))?;
    let i_ccy = col_index(&headers, &["currencyprimary", "currency"]);
    let i_desc = col_index(&headers, &["description", "activitydescription"]);
    let i_sym = col_index(&headers, &["symbol"]);
    let i_ref = col_index(&headers, &["transactionid", "ibexecid"]);
    let i_type = col_index(&headers, &["type"]);
    let i_acct = col_index(&headers, &["clientaccountid", "accountid"]);

    let mut entries = Vec::new();
    let mut account_id = None;
    let mut currency = None;

    for (row_idx, rec) in rdr.records().enumerate() {
        let rec = rec.map_err(|e| ImportError::Csv(format!("row {}: {e}", row_idx + 1)))?;
        let date_raw = get_field(&rec, Some(i_date));
        if date_raw.is_empty() {
            continue;
        }
        if account_id.is_none() {
            account_id = non_empty(get_field(&rec, i_acct));
        }
        let booking_date = parse_flexible_date(date_raw)?;
        let amount_num = parse_statement_decimal(get_field(&rec, Some(i_amount)))?;
        let ccy = non_empty(get_field(&rec, i_ccy))
            .map(|s| s.to_ascii_uppercase())
            .unwrap_or_else(|| "USD".to_owned());
        if currency.is_none() {
            currency = Some(ccy.clone());
        }
        let desc = get_field(&rec, i_desc);
        let sym = get_field(&rec, i_sym);
        let narration = if !desc.is_empty() {
            desc.to_owned()
        } else if !sym.is_empty() {
            format!("IBKR {sym}")
        } else {
            "IBKR transaction".to_owned()
        };
        entries.push(StatementEntry {
            booking_date,
            value_date: None,
            amount: Amount {
                number: amount_num,
                commodity: ccy,
            },
            payee: Some("Interactive Brokers".to_owned()),
            narration,
            reference: non_empty(get_field(&rec, i_ref)),
            entry_ref: non_empty(get_field(&rec, i_ref)),
            account_servicer_ref: None,
            original_amount: None,
            fee: None,
            raw_category: non_empty(get_field(&rec, i_type)),
        });
    }

    Ok(ParsedStatement {
        format: StatementFormat::CsvIbkr,
        account_iban_or_id: account_id,
        currency,
        opening_balance: None,
        closing_balance: None,
        balance_tied: None,
        entries,
        warnings: Vec::new(),
    })
}

fn parse_csv_generic(bytes: &[u8]) -> Result<ParsedStatement, ImportError> {
    let text = decode_text(bytes);
    let text = strip_bom(&text).trim();
    if csv_header_lines(text).take(25).any(|(_, line)| {
        is_split_statement_header(&normalized_headers(line, detect_delimiter(line)))
    }) {
        return parse_csv_split_statement(text);
    }
    let first_line = text.lines().next().unwrap_or_default();
    let delim = detect_delimiter(first_line);
    let mut rdr = csv_reader(text, delim);
    let headers: Vec<String> = rdr
        .headers()
        .map_err(|e| ImportError::Csv(e.to_string()))?
        .iter()
        .map(|h| h.trim().to_ascii_lowercase())
        .collect();

    let card_fields = col_index(&headers, &["transactionid", "card", "kartennummer"]).is_some()
        && col_index(&headers, &["merchant", "händler", "haendler", "details"]).is_some();
    let wallet_fields = col_index(&headers, &["original amount"]).is_some()
        && col_index(&headers, &["original currency"]).is_some();
    let date_parser = if card_fields || wallet_fields {
        parse_flexible_date
    } else {
        parse_us_first_date
    };
    let i_date = headers
        .iter()
        .position(|h| is_date_col_name(h))
        .ok_or_else(|| ImportError::Csv("Generic CSV missing Date column".to_owned()))?;
    let i_valuta = col_index(
        &headers,
        &[
            "value date",
            "valuta",
            "valutadatum",
            "valuta date",
            "valutadate",
            "booking date",
        ],
    )
    .filter(|&idx| idx != i_date);
    let i_payee = col_index(
        &headers,
        &[
            "payee",
            "merchant",
            "counterparty",
            "name",
            "recipient",
            "händler",
            "haendler",
        ],
    );
    let i_desc = col_index(
        &headers,
        &[
            "description",
            "narration",
            "memo",
            "text",
            "details",
            "buchungstext",
            "subject",
        ],
    );
    let i_amount = headers.iter().position(|h| is_amount_col_name(h));
    let i_debit = headers.iter().position(|h| is_debit_col_name(h));
    let i_credit = headers.iter().position(|h| is_credit_col_name(h));
    let i_ccy = col_index(&headers, &["currency", "ccy", "währung", "waehrung"]);
    let i_ref = col_index(
        &headers,
        &["reference", "ref", "id", "transaction id", "transactionid"],
    );
    let i_orig_amount = col_index(
        &headers,
        &["original amount", "originalamount", "originalbetrag"],
    );
    let i_orig_currency = col_index(
        &headers,
        &["original currency", "originalcurrency", "originalwährung"],
    );
    let i_category = col_index(
        &headers,
        &["category", "pfmcategoryname", "pfmcategoryid", "kategorie"],
    );
    let i_card = col_index(&headers, &["card", "kartennummer", "cardnumber"]);
    let i_subject = col_index(&headers, &["subject"]);

    if i_amount.is_none() && (i_debit.is_none() || i_credit.is_none()) {
        return Err(ImportError::Csv(
            "Generic CSV requires either an Amount column or Debit + Credit columns".to_owned(),
        ));
    }

    let mut entries = Vec::new();
    let mut currency = None;
    let mut account_id = None;
    let mut warnings = Vec::new();
    for (row_idx, rec) in rdr.records().enumerate() {
        let rec = rec.map_err(|e| ImportError::Csv(format!("row {}: {e}", row_idx + 1)))?;
        let date_raw = get_field(&rec, Some(i_date));
        if date_raw.is_empty() {
            continue;
        }
        let booking_date = date_parser(date_raw)?;
        let value_date = match get_field(&rec, i_valuta) {
            "" => None,
            date => Some(date_parser(date)?),
        };

        let amount_num = if let Some(idx) = i_amount {
            parse_statement_decimal(get_field(&rec, Some(idx)))?
        } else {
            parse_debit_credit(get_field(&rec, i_debit), get_field(&rec, i_credit))?
        };

        let ccy = csv_currency(get_field(&rec, i_ccy));
        currency.get_or_insert_with(|| ccy.clone());
        if account_id.is_none() {
            account_id = non_empty(get_field(&rec, i_card));
        }

        let desc = get_field(&rec, i_desc);
        let mut payee = get_field(&rec, i_payee);
        if payee.is_empty() && (card_fields || wallet_fields) {
            payee = desc;
        }
        let narration = if wallet_fields {
            join_description(desc, get_field(&rec, i_subject))
        } else if card_fields {
            join_description(payee, desc)
        } else {
            join_description("", if desc.is_empty() { payee } else { desc })
        };
        let orig_raw = get_field(&rec, i_orig_amount);
        let orig_currency = get_field(&rec, i_orig_currency);
        let original_amount = if orig_raw.is_empty() || orig_currency.is_empty() {
            None
        } else {
            match parse_statement_decimal(orig_raw) {
                Ok(number) => Some(Amount {
                    number,
                    commodity: orig_currency.to_ascii_uppercase(),
                }),
                Err(_) => {
                    warnings.push(format!(
                        "row {}: ignored unparseable original amount {orig_raw:?}",
                        row_idx + 1
                    ));
                    None
                }
            }
        };

        let reference = non_empty(get_field(&rec, i_ref));
        entries.push(StatementEntry {
            booking_date,
            value_date,
            amount: Amount {
                number: amount_num,
                commodity: ccy,
            },
            payee: non_empty(payee),
            narration,
            reference: reference.clone(),
            entry_ref: reference,
            account_servicer_ref: None,
            original_amount,
            fee: None,
            raw_category: non_empty(get_field(&rec, i_category)),
        });
    }

    Ok(ParsedStatement {
        format: StatementFormat::CsvGeneric,
        account_iban_or_id: account_id,
        currency,
        opening_balance: None,
        closing_balance: None,
        balance_tied: None,
        entries,
        warnings,
    })
}

fn parse_debit_credit(debit_raw: &str, credit_raw: &str) -> Result<Decimal, ImportError> {
    let debit = if debit_raw.trim().is_empty() {
        Decimal::ZERO
    } else {
        parse_statement_decimal(debit_raw)?
            .checked_abs()
            .map_err(|_| ImportError::InvalidDecimal(debit_raw.to_owned()))?
    };
    let credit = if credit_raw.trim().is_empty() {
        Decimal::ZERO
    } else {
        parse_statement_decimal(credit_raw)?
            .checked_abs()
            .map_err(|_| ImportError::InvalidDecimal(credit_raw.to_owned()))?
    };
    credit
        .checked_sub(debit)
        .map_err(|_| ImportError::InvalidDecimal(format!("credit={credit_raw} debit={debit_raw}")))
}

fn is_date_col_name(h: &str) -> bool {
    matches!(
        h,
        "date"
            | "datum"
            | "booking date"
            | "buchungsdatum"
            | "trade date"
            | "transaction date"
            | "date/time"
            | "purchase date"
            | "einkaufsdatum"
    )
}

fn is_amount_col_name(h: &str) -> bool {
    matches!(h, "amount" | "betrag" | "value" | "sum" | "total")
}

fn is_debit_col_name(h: &str) -> bool {
    matches!(h, "debit" | "belastung" | "outflow" | "withdrawal")
}

fn is_credit_col_name(h: &str) -> bool {
    matches!(h, "credit" | "gutschrift" | "inflow" | "deposit")
}

fn verify_statement_balance(
    opening: Option<&StatementBalance>,
    closing: Option<&StatementBalance>,
    entries: &[StatementEntry],
    warnings: &mut Vec<String>,
) -> Option<bool> {
    let (open, close) = (opening?, closing?);
    if open.amount.commodity != close.amount.commodity {
        warnings.push(format!(
            "opening balance currency ({}) differs from closing balance currency ({})",
            open.amount.commodity, close.amount.commodity
        ));
        return Some(false);
    }
    let ccy = &open.amount.commodity;
    let mut running = open.amount.number;
    for entry in entries {
        if &entry.amount.commodity != ccy {
            continue;
        }
        match running.checked_add(entry.amount.number) {
            Ok(next) => running = next,
            Err(err) => {
                warnings.push(format!("balance verification overflow: {err}"));
                return Some(false);
            }
        }
    }
    let tied = running == close.amount.number;
    if !tied {
        warnings.push(format!(
            "statement balance mismatch: opening ({}) + entries = {} {}, expected closing {} {}",
            open.amount.number, running, ccy, close.amount.number, ccy
        ));
    }
    Some(tied)
}

fn parse_iso_date(s: &str) -> Result<NaiveDate, ImportError> {
    let trimmed = s.trim();
    if trimmed.len() >= 10
        && let Ok(d) = NaiveDate::parse_from_str(&trimmed[..10], "%Y-%m-%d")
    {
        return Ok(d);
    }
    parse_flexible_date(trimmed)
}

fn parse_us_csv_date(s: &str) -> Result<NaiveDate, ImportError> {
    let date_part = statement_date_part(s);
    for fmt in ["%Y-%m-%d", "%m/%d/%y", "%m/%d/%Y", "%Y/%m/%d", "%Y%m%d"] {
        if let Ok(date) = NaiveDate::parse_from_str(date_part, fmt) {
            return Ok(date);
        }
    }
    Err(ImportError::InvalidDate(s.to_owned()))
}

fn parse_us_first_date(s: &str) -> Result<NaiveDate, ImportError> {
    parse_us_csv_date(s).or_else(|_| parse_flexible_date(s))
}

fn parse_flexible_date(s: &str) -> Result<NaiveDate, ImportError> {
    let date_part = statement_date_part(s);

    for fmt in [
        "%Y-%m-%d", "%d.%m.%Y", "%d/%m/%Y", "%Y/%m/%d", "%Y%m%d", "%d.%m.%y", "%m/%d/%Y",
    ] {
        if let Ok(d) = NaiveDate::parse_from_str(date_part, fmt) {
            return Ok(d);
        }
    }
    Err(ImportError::InvalidDate(s.to_owned()))
}

fn statement_date_part(s: &str) -> &str {
    let trimmed = s.trim();
    // Strip the time component, including IBKR's `20260315;143000` form.
    trimmed.split([' ', 'T', ';']).next().unwrap_or(trimmed)
}

fn decode_text(bytes: &[u8]) -> Cow<'_, str> {
    match std::str::from_utf8(bytes) {
        Ok(s) => Cow::Borrowed(s),
        Err(_) => {
            // Older statement exports can use ISO-8859-1.
            Cow::Owned(bytes.iter().map(|&b| char::from(b)).collect())
        }
    }
}

fn strip_bom(s: &str) -> &str {
    s.strip_prefix('\u{feff}').unwrap_or(s)
}

fn non_empty(s: &str) -> Option<String> {
    let t = s.trim();
    (!t.is_empty()).then(|| t.to_owned())
}

// ============================================================================
// Categorization Rules & Ledger Payee History Learning
// ============================================================================

/// Returns a starter rulepack for common US merchants and payments.
pub fn default_categorization_rules() -> Vec<CategorizationRule> {
    let specs: &[(&str, &str, &str, &[&str])] = &[
        (
            "Groceries",
            r"trader joe['’]?s|whole foods|costco|kroger|safeway|aldi|farmers market",
            "Expenses:Food:Groceries",
            &[],
        ),
        (
            "Dining & Coffee",
            r"blue bottle|sweetgreen|starbucks|corner bakery|uber eats|doordash|grubhub",
            "Expenses:Food:Dining",
            &[],
        ),
        (
            "Transit & Rideshare",
            r"\bamtrak\b|\buber\b|\blyft\b|city transit",
            "Expenses:Transport:Transit",
            &[],
        ),
        (
            "Airfare",
            r"\bdelta\b|united airlines|american airlines|southwest airlines|jetblue",
            "Expenses:Travel:Flights",
            &[],
        ),
        (
            "Digital Services",
            r"spotify|netflix|apple\.com/bill|google storage|icloud|youtube|openai|anthropic|github|amazon prime|disney\+|dropbox|1password|proton",
            "Expenses:Su\u{62}scriptions:Digital",
            &["su\u{62}scription"],
        ),
        (
            "Telecom & Internet",
            r"verizon|comcast|xfinity|t-mobile|at&t",
            "Expenses:Su\u{62}scriptions:Telecom",
            &[],
        ),
        (
            "General Shopping",
            r"\btarget\b|\bamazon\b|\bikea\b|\brei\b|barnes & noble",
            "Expenses:Shopping:General",
            &[],
        ),
        (
            "Health & Insurance",
            r"\bcvs\b|walgreens|blue cross|green valley dental",
            "Expenses:Health:Medical",
            &[],
        ),
        (
            "Rent",
            r"\brent\b|property management",
            "Expenses:Housing:Rent",
            &[],
        ),
        (
            "Home Utilities",
            r"\bcon edison\b|electric utility|water utility",
            "Expenses:Housing:Utilities",
            &[],
        ),
        (
            "Home Maintenance",
            r"home depot|lowe['’]s|ace hardware",
            "Expenses:Housing:Maintenance",
            &[],
        ),
        (
            "Bank & Card Fees",
            r"bank fee|card fee|service charge|foreign transaction fee|overdraft fee",
            "Expenses:Financial:Fees",
            &[],
        ),
        (
            "Salary & Payroll",
            r"\bsalary\b|\bpayroll\b",
            "Income:US:Salary",
            &[],
        ),
    ];

    specs
        .iter()
        .map(|(name, pattern, account, tags)| CategorizationRule {
            name: (*name).to_owned(),
            pattern: (*pattern).to_owned(),
            account: (*account).to_owned(),
            tags: tags.iter().map(|t| (*t).to_owned()).collect(),
            payee_override: None,
            priority: 0,
        })
        .collect()
}

#[derive(Deserialize)]
struct RuleFileWrapper {
    rules: Vec<CategorizationRule>,
}

/// Loads categorization rules from JSON (accepts either a JSON array or `{"rules": [...]}`).
pub fn load_rules_from_json(json: &str) -> Result<Vec<CategorizationRule>, ImportError> {
    let rules = if let Ok(list) = serde_json::from_str::<Vec<CategorizationRule>>(json) {
        list
    } else {
        serde_json::from_str::<RuleFileWrapper>(json)
            .map_err(|e| ImportError::InvalidRules(format!("JSON rule parse error: {e}")))?
            .rules
    };
    validate_rules(&rules)?;
    Ok(rules)
}

/// Loads categorization rules from TOML (`[[rules]]` table array).
pub fn load_rules_from_toml(toml_str: &str) -> Result<Vec<CategorizationRule>, ImportError> {
    let wrapper: RuleFileWrapper = toml::from_str(toml_str)
        .map_err(|e| ImportError::InvalidRules(format!("TOML rule parse error: {e}")))?;
    validate_rules(&wrapper.rules)?;
    Ok(wrapper.rules)
}

fn validate_rules(rules: &[CategorizationRule]) -> Result<(), ImportError> {
    for rule in rules {
        if !is_valid_account(&rule.account) {
            return Err(ImportError::InvalidRules(format!(
                "rule {:?} has invalid account {:?}",
                rule.name, rule.account
            )));
        }
        compile_case_insensitive_regex(&rule.pattern).map_err(|e| {
            ImportError::InvalidRules(format!("rule {:?} has invalid regex: {e}", rule.name))
        })?;
    }
    Ok(())
}

fn compile_case_insensitive_regex(pattern: &str) -> Result<Regex, regex::Error> {
    Regex::new(&format!("(?i){pattern}"))
}

/// Learns the most frequent counter-account for each normalized payee in an existing `Ledger`.
pub fn learn_payee_accounts(ledger: &Ledger) -> BTreeMap<String, String> {
    let mut counts: BTreeMap<String, BTreeMap<String, usize>> = BTreeMap::new();

    for txn in ledger.transactions() {
        let Some(payee) = txn
            .payee
            .as_deref()
            .map(normalize_text)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        // Prefer Expenses:* and Income:* counter-accounts; fall back to any non-bank posting if needed.
        let mut preferred: Vec<&str> = txn
            .postings
            .iter()
            .filter(|p| {
                matches!(
                    AccountType::from_account(&p.account),
                    Some(AccountType::Expenses | AccountType::Income)
                )
            })
            .map(|p| p.account.as_str())
            .collect();

        if preferred.is_empty() && txn.postings.len() >= 2 {
            preferred.push(txn.postings[1].account.as_str());
        }

        let payee_map = counts.entry(payee).or_default();
        for account in preferred {
            *payee_map.entry(account.to_owned()).or_insert(0) += 1;
        }
    }

    counts
        .into_iter()
        .filter_map(|(payee, acct_counts)| {
            acct_counts
                .into_iter()
                .max_by(|(a_name, a_cnt), (b_name, b_cnt)| {
                    a_cnt.cmp(b_cnt).then_with(|| b_name.cmp(a_name))
                })
                .map(|(best_account, _)| (payee, best_account))
        })
        .collect()
}

// ============================================================================
// Duplicate & Transfer Detection + Staging
// ============================================================================

struct CompiledRule<'a> {
    rule: &'a CategorizationRule,
    regex: Regex,
    order: usize,
}

/// Stages a parsed bank statement against an existing `Ledger`:
/// - Categorizes rows via compiled rules + learned `Ledger` payee history
/// - Flags likely duplicates (1-to-1 against existing ledger entries within +/- 2 days
///   with exact signed amount & commodity and matching payee/narration or reference metadata)
///   without silently dropping legitimate same-day identical purchases
/// - Detects transfer candidates against opposite-signed `Assets:*`/`Liabilities:*` postings
pub fn stage_import(
    parsed: ParsedStatement,
    ledger: &Ledger,
    target_account: &str,
    rules: &[CategorizationRule],
) -> Result<StagedImport, ImportError> {
    if !is_valid_account(target_account) {
        return Err(ImportError::InvalidAccount(target_account.to_owned()));
    }

    let mut compiled_rules: Vec<CompiledRule<'_>> = Vec::with_capacity(rules.len());
    for (order, rule) in rules.iter().enumerate() {
        let regex = compile_case_insensitive_regex(&rule.pattern).map_err(|e| {
            ImportError::InvalidRules(format!("rule {:?} invalid regex: {e}", rule.name))
        })?;
        compiled_rules.push(CompiledRule { rule, regex, order });
    }
    compiled_rules.sort_by(|a, b| {
        b.rule
            .priority
            .cmp(&a.rule.priority)
            .then_with(|| a.order.cmp(&b.order))
    });

    let learned_payees = learn_payee_accounts(ledger);
    let existing_txns: Vec<&Transaction> = ledger.transactions().collect();

    // Track 1-to-1 matched existing transactions so a second identical purchase on the
    // same day is NOT falsely flagged as a duplicate of the single existing transaction.
    let mut consumed_dup_txns: HashSet<usize> = HashSet::new();
    let mut consumed_transfer_txns: HashSet<usize> = HashSet::new();

    let mut rows = Vec::with_capacity(parsed.entries.len());

    for (index, mut entry) in parsed.entries.into_iter().enumerate() {
        let (status, status_reason, transfer_counterpart) = classify_entry_status(
            &entry,
            target_account,
            &existing_txns,
            &mut consumed_dup_txns,
            &mut consumed_transfer_txns,
        );

        let (suggested_account, suggested_tags, suggestion_source) =
            if let Some(counterpart) = transfer_counterpart {
                (counterpart, Vec::new(), SuggestionSource::TransferMatch)
            } else {
                suggest_category(&mut entry, &compiled_rules, &learned_payees)
            };

        let selected = !matches!(status, ImportRowStatus::PossibleDuplicate { .. });

        rows.push(StagedImportRow {
            index,
            entry,
            suggested_account,
            suggested_tags,
            suggestion_source,
            status,
            status_reason,
            selected,
            flag: '!',
        });
    }

    Ok(StagedImport {
        format: parsed.format,
        account: target_account.to_owned(),
        opening_balance: parsed.opening_balance,
        closing_balance: parsed.closing_balance,
        balance_tied: parsed.balance_tied.unwrap_or(true),
        rows,
        warnings: parsed.warnings,
    })
}

fn suggest_category(
    entry: &mut StatementEntry,
    rules: &[CompiledRule<'_>],
    learned_payees: &BTreeMap<String, String>,
) -> (String, Vec<String>, SuggestionSource) {
    let haystack = match &entry.payee {
        Some(p) if !p.trim().is_empty() => format!("{p} {}", entry.narration),
        _ => entry.narration.clone(),
    };

    for compiled in rules {
        if compiled.regex.is_match(&haystack) {
            if let Some(override_payee) = &compiled.rule.payee_override {
                entry.payee = Some(override_payee.clone());
            }
            return (
                compiled.rule.account.clone(),
                compiled.rule.tags.clone(),
                SuggestionSource::Rule(compiled.rule.name.clone()),
            );
        }
    }

    // Check learned payee history from existing ledger.
    if let Some(payee) = entry.payee.as_deref() {
        let norm = normalize_text(payee);
        if let Some(acct) = learned_payees.get(&norm) {
            return (
                acct.clone(),
                Vec::new(),
                SuggestionSource::LearnedFromLedger,
            );
        }
    }
    let norm_narr = normalize_text(&entry.narration);
    if let Some(acct) = learned_payees.get(&norm_narr) {
        return (
            acct.clone(),
            Vec::new(),
            SuggestionSource::LearnedFromLedger,
        );
    }
    // Look for known payees (>= 4 chars) anywhere in the narration or payee.
    let norm_haystack = normalize_text(&haystack);
    if let Some((_, acct)) = learned_payees
        .iter()
        .filter(|(k, _)| k.len() >= 4 && norm_haystack.contains(k.as_str()))
        .max_by_key(|(k, _)| k.len())
    {
        return (
            acct.clone(),
            Vec::new(),
            SuggestionSource::LearnedFromLedger,
        );
    }

    let fallback = if entry.amount.number < Decimal::ZERO {
        "Expenses:Uncategorized"
    } else {
        "Income:Uncategorized"
    };
    (
        fallback.to_owned(),
        Vec::new(),
        SuggestionSource::DefaultFallback,
    )
}

fn classify_entry_status(
    entry: &StatementEntry,
    target_account: &str,
    existing_txns: &[&Transaction],
    consumed_dup_txns: &mut HashSet<usize>,
    consumed_transfer_txns: &mut HashSet<usize>,
) -> (ImportRowStatus, Option<String>, Option<String>) {
    let entry_refs = collect_entry_refs(entry);

    // 1. Check exact reference metadata match on target_account first.
    if !entry_refs.is_empty() {
        for (idx, txn) in existing_txns.iter().enumerate() {
            if consumed_dup_txns.contains(&idx) {
                continue;
            }
            if !txn.postings.iter().any(|p| p.account == target_account) {
                continue;
            }
            let txn_refs = collect_txn_refs(txn);
            if entry_refs.iter().any(|r| txn_refs.contains(r)) {
                consumed_dup_txns.insert(idx);
                return (
                    ImportRowStatus::PossibleDuplicate {
                        matched_date: txn.date,
                        matched_payee: txn.payee.clone(),
                    },
                    Some("matched existing statement reference metadata".to_owned()),
                    None,
                );
            }
        }
    }

    // 2. Check date within +/- 2 days + exact signed amount & commodity on target_account + similar text.
    let mut best_dup: Option<(usize, i64)> = None;
    for (idx, txn) in existing_txns.iter().enumerate() {
        if consumed_dup_txns.contains(&idx) {
            continue;
        }
        let day_delta = min_date_delta(txn.date, entry.booking_date, entry.value_date);
        if day_delta > 2 {
            continue;
        }
        let amount_matches = txn.postings.iter().any(|p| {
            p.account == target_account
                && p.units.as_ref().is_some_and(|u| {
                    u.number == entry.amount.number && u.commodity == entry.amount.commodity
                })
        });
        if !amount_matches {
            continue;
        }
        if texts_similar(entry, txn) {
            let better = best_dup.is_none_or(|(_, best_delta)| day_delta < best_delta);
            if better {
                best_dup = Some((idx, day_delta));
            }
        }
    }
    if let Some((idx, delta)) = best_dup {
        consumed_dup_txns.insert(idx);
        let txn = existing_txns[idx];
        return (
            ImportRowStatus::PossibleDuplicate {
                matched_date: txn.date,
                matched_payee: txn.payee.clone(),
            },
            Some(format!(
                "matched existing posting on {target_account} (delta {delta}d, exact amount)"
            )),
            None,
        );
    }

    // 3. Check for TransferCandidate: an existing transaction within +/- 2 days that does
    //    not touch target_account and has an exact opposite-signed posting on another
    //    Assets:* or Liabilities:* account.
    if let Ok(neg_amount) = entry.amount.number.checked_neg() {
        let mut best_transfer: Option<(usize, String, i64)> = None;
        for (idx, txn) in existing_txns.iter().enumerate() {
            if consumed_transfer_txns.contains(&idx) {
                continue;
            }
            let day_delta = min_date_delta(txn.date, entry.booking_date, entry.value_date);
            if day_delta > 2 {
                continue;
            }
            if txn.postings.iter().any(|p| p.account == target_account) {
                continue;
            }
            for posting in &txn.postings {
                if matches!(
                    AccountType::from_account(&posting.account),
                    Some(AccountType::Assets | AccountType::Liabilities)
                ) && posting.units.as_ref().is_some_and(|u| {
                    u.number == neg_amount && u.commodity == entry.amount.commodity
                }) {
                    let better = best_transfer
                        .as_ref()
                        .is_none_or(|(_, _, best_delta)| day_delta < *best_delta);
                    if better {
                        best_transfer = Some((idx, posting.account.clone(), day_delta));
                    }
                    break;
                }
            }
        }
        if let Some((idx, counterpart, delta)) = best_transfer {
            consumed_transfer_txns.insert(idx);
            return (
                ImportRowStatus::TransferCandidate {
                    counterpart_account: counterpart.clone(),
                },
                Some(format!(
                    "opposite-signed amount found on {counterpart} (delta {delta}d)"
                )),
                Some(counterpart),
            );
        }
    }

    (ImportRowStatus::New, None, None)
}

fn min_date_delta(
    txn_date: NaiveDate,
    booking_date: NaiveDate,
    value_date: Option<NaiveDate>,
) -> i64 {
    let d1 = (txn_date - booking_date).num_days().abs();
    match value_date {
        Some(vd) => d1.min((txn_date - vd).num_days().abs()),
        None => d1,
    }
}

fn collect_entry_refs(entry: &StatementEntry) -> Vec<String> {
    let mut refs = Vec::new();
    for r in [
        &entry.reference,
        &entry.entry_ref,
        &entry.account_servicer_ref,
    ] {
        if let Some(val) = r.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            refs.push(val.to_ascii_lowercase());
        }
    }
    refs
}

fn collect_txn_refs(txn: &Transaction) -> HashSet<String> {
    let mut set = HashSet::new();
    for (k, v) in &txn.metadata {
        let kl = k.to_ascii_lowercase();
        if matches!(
            kl.as_str(),
            "bank-ref"
                | "bank_ref"
                | "entry-ref"
                | "entry_ref"
                | "acct-svcr-ref"
                | "acct_svcr_ref"
                | "reference"
                | "ref"
        ) {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                set.insert(trimmed.to_ascii_lowercase());
            }
        }
    }
    set
}

fn texts_similar(entry: &StatementEntry, txn: &Transaction) -> bool {
    let entry_text = normalize_text(&format!(
        "{} {}",
        entry.payee.as_deref().unwrap_or(""),
        entry.narration
    ));
    let txn_text = normalize_text(&format!(
        "{} {}",
        txn.payee.as_deref().unwrap_or(""),
        txn.narration
    ));
    if entry_text.is_empty() || txn_text.is_empty() {
        return true;
    }
    if entry_text.contains(&txn_text) || txn_text.contains(&entry_text) {
        return true;
    }
    let entry_tokens: HashSet<&str> = entry_text
        .split_whitespace()
        .filter(|t| t.len() >= 3)
        .collect();
    let txn_tokens: HashSet<&str> = txn_text
        .split_whitespace()
        .filter(|t| t.len() >= 3)
        .collect();
    if entry_tokens.is_empty() || txn_tokens.is_empty() {
        return entry_text == txn_text;
    }
    entry_tokens.intersection(&txn_tokens).next().is_some()
}

fn normalize_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut prev_space = true;
    for ch in input.chars() {
        if ch.is_alphanumeric() {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
            prev_space = false;
        } else if !prev_space {
            out.push(' ');
            prev_space = true;
        }
    }
    out.trim().to_owned()
}
