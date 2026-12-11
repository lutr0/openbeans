//! Bank & Card Statement Import Studio (Workspace `8`).
//!
//! Supports ISO 20022 `camt.053` XML, SWIFT MT940, and US/international CSV
//! statements with balance tie-out, duplicate & transfer detection,
//! inline counter-account editing, and atomic hash-checked batch append.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use openbeans_core::{
    import::{
        ImportRowStatus, ParsedStatement, StagedImport, StatementFormat,
        default_categorization_rules, parse_statement, stage_import,
    },
    writer::{WriterError, commit_preview, preview_append_batch},
};
use rune::{Color, Cursor, Curve, El, FileDialogOptions, TextEdit, Tx, col, icon, row, spacer};

use crate::{
    charts::fmt_exact_amount,
    dataset::{DEMO_CHECKING, display_path},
    icons,
    quick_add::{default_target_file_idx, diff_box, display_rel_path, ledger_files},
    state::Beans,
    theme::{HOVER, Palette},
    ui,
};

/// Statement file extensions accepted by file dialog and drag-and-drop.
pub const STATEMENT_EXTENSIONS: &[&str] = &["xml", "mt940", "sta", "csv", "txt"];

const SAMPLE_NAME: &str = "chase-checking-2026-03.camt053.xml";

/// Fictional USD statement. The opening 12,450.00 plus net activity of -1,228.10 ties to 11,221.90.
pub const SAMPLE_CAMT053_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<Document xmlns="urn:iso:std:iso:20022:tech:xsd:camt.053.001.08">
  <BkToCstmrStmt>
    <Stmt>
      <Id>CHASE-CHECKING-2026-03</Id>
      <Acct>
        <Id><Othr><Id>DEMO-CHECKING</Id></Othr></Id>
        <Ccy>USD</Ccy>
      </Acct>
      <Bal>
        <Tp><CdOrPrtry><Cd>OPBD</Cd></CdOrPrtry></Tp>
        <Amt Ccy="USD">12450.00</Amt>
        <CdtDbtInd>CRDT</CdtDbtInd>
        <Dt><Dt>2026-03-01</Dt></Dt>
      </Bal>
      <Bal>
        <Tp><CdOrPrtry><Cd>CLBD</Cd></CdOrPrtry></Tp>
        <Amt Ccy="USD">11221.90</Amt>
        <CdtDbtInd>CRDT</CdtDbtInd>
        <Dt><Dt>2026-03-15</Dt></Dt>
      </Bal>
      <Ntry>
        <NtryRef>CHASE260302001</NtryRef>
        <Amt Ccy="USD">64.80</Amt>
        <CdtDbtInd>DBIT</CdtDbtInd>
        <BookgDt><Dt>2026-03-02</Dt></BookgDt>
        <ValDt><Dt>2026-03-02</Dt></ValDt>
        <NtryDtls>
          <TxDtls>
            <Refs><AcctSvcrRef>CHASE-POS-99101</AcctSvcrRef></Refs>
            <RltdPties><Cdtr><Nm>Trader Joe's</Nm></Cdtr></RltdPties>
            <RmtInf><Ustrd>Weekly groceries</Ustrd></RmtInf>
          </TxDtls>
        </NtryDtls>
      </Ntry>
      <Ntry>
        <NtryRef>CHASE260304002</NtryRef>
        <Amt Ccy="USD">38.40</Amt>
        <CdtDbtInd>DBIT</CdtDbtInd>
        <BookgDt><Dt>2026-03-04</Dt></BookgDt>
        <ValDt><Dt>2026-03-04</Dt></ValDt>
        <NtryDtls>
          <TxDtls>
            <Refs><AcctSvcrRef>CHASE-POS-99102</AcctSvcrRef></Refs>
            <RltdPties><Cdtr><Nm>Amtrak</Nm></Cdtr></RltdPties>
            <RmtInf><Ustrd>Train fare to Philadelphia</Ustrd></RmtInf>
          </TxDtls>
        </NtryDtls>
      </Ntry>
      <Ntry>
        <NtryRef>CHASE260306003</NtryRef>
        <Amt Ccy="USD">129.90</Amt>
        <CdtDbtInd>DBIT</CdtDbtInd>
        <BookgDt><Dt>2026-03-06</Dt></BookgDt>
        <ValDt><Dt>2026-03-06</Dt></ValDt>
        <NtryDtls>
          <TxDtls>
            <Refs><AcctSvcrRef>CHASE-POS-99103</AcctSvcrRef></Refs>
            <RltdPties><Cdtr><Nm>Whole Foods Market</Nm></Cdtr></RltdPties>
            <RmtInf><Ustrd>Household supplies and produce</Ustrd></RmtInf>
          </TxDtls>
        </NtryDtls>
      </Ntry>
      <Ntry>
        <NtryRef>CHASE260308004</NtryRef>
        <Amt Ccy="USD">45.00</Amt>
        <CdtDbtInd>DBIT</CdtDbtInd>
        <BookgDt><Dt>2026-03-08</Dt></BookgDt>
        <ValDt><Dt>2026-03-08</Dt></ValDt>
        <NtryDtls>
          <TxDtls>
            <Refs><AcctSvcrRef>CHASE-BILL-99104</AcctSvcrRef></Refs>
            <RltdPties><Cdtr><Nm>Verizon Wireless</Nm></Cdtr></RltdPties>
            <RmtInf><Ustrd>Monthly mobile plan</Ustrd></RmtInf>
          </TxDtls>
        </NtryDtls>
      </Ntry>
      <Ntry>
        <NtryRef>CHASE260310005</NtryRef>
        <Amt Ccy="USD">1200.00</Amt>
        <CdtDbtInd>DBIT</CdtDbtInd>
        <BookgDt><Dt>2026-03-10</Dt></BookgDt>
        <ValDt><Dt>2026-03-10</Dt></ValDt>
        <NtryDtls>
          <TxDtls>
            <Refs><AcctSvcrRef>CHASE-ACH-99105</AcctSvcrRef></Refs>
            <RltdPties><Cdtr><Nm>Ally Savings Transfer</Nm></Cdtr></RltdPties>
            <RmtInf><Ustrd>Monthly transfer to savings</Ustrd></RmtInf>
          </TxDtls>
        </NtryDtls>
      </Ntry>
      <Ntry>
        <NtryRef>CHASE260314006</NtryRef>
        <Amt Ccy="USD">250.00</Amt>
        <CdtDbtInd>CRDT</CdtDbtInd>
        <BookgDt><Dt>2026-03-14</Dt></BookgDt>
        <ValDt><Dt>2026-03-14</Dt></ValDt>
        <NtryDtls>
          <TxDtls>
            <Refs><AcctSvcrRef>CHASE-ACH-99106</AcctSvcrRef></Refs>
            <RltdPties><Dbtr><Nm>Blue Cross Insurance</Nm></Dbtr></RltdPties>
            <RmtInf><Ustrd>Dental claim reimbursement</Ustrd></RmtInf>
          </TxDtls>
        </NtryDtls>
      </Ntry>
    </Stmt>
  </BkToCstmrStmt>
</Document>
"#;

/// Persistent UI state for the Bank & Card Statement Import Studio.
pub struct ImportUi {
    pub source_name: Option<String>,
    pub parsed: Option<ParsedStatement>,
    pub staged: Option<StagedImport>,
    pub target_account_idx: usize,
    pub target_file_idx: usize,
    pub editing_row: Option<usize>,
    pub row_account_edit: TextEdit,
    pub show_diff: bool,
    pub error: Option<String>,
    target_accounts: Vec<String>,
    all_accounts: Vec<String>,
    accounts_revision: u64,
}

impl Default for ImportUi {
    fn default() -> Self {
        Self {
            source_name: None,
            parsed: None,
            staged: None,
            target_account_idx: 0,
            target_file_idx: 0,
            editing_row: None,
            row_account_edit: TextEdit::new(""),
            show_diff: true,
            error: None,
            target_accounts: Vec::new(),
            all_accounts: Vec::new(),
            accounts_revision: u64::MAX,
        }
    }
}

/// Returns the number of currently selected staged rows (for left rail badge).
pub fn staged_selected_count(s: &Beans) -> Option<usize> {
    s.import
        .staged
        .as_ref()
        .map(|st| st.rows.iter().filter(|r| r.selected).count())
}

fn ensure_accounts(s: &mut Beans) {
    s.data.ensure_full_ledger();
    if s.import.accounts_revision == s.data.revision && !s.import.target_accounts.is_empty() {
        return;
    }
    let mut all_set: BTreeSet<String> = s.data.ledger.accounts.keys().cloned().collect();
    for txn in s.data.ledger.transactions() {
        for post in &txn.postings {
            all_set.insert(post.account.clone());
        }
    }
    let all_accounts: Vec<String> = all_set.into_iter().collect();
    let mut target_accounts: Vec<String> = all_accounts
        .iter()
        .filter(|a| a.starts_with("Assets:") || a.starts_with("Liabilities:"))
        .cloned()
        .collect();
    if target_accounts.is_empty() {
        target_accounts.push(DEMO_CHECKING.to_owned());
    }
    let default_idx = target_accounts
        .iter()
        .position(|a| a == DEMO_CHECKING)
        .or_else(|| {
            target_accounts.iter().position(|a| {
                a.starts_with("Assets:") && (a.contains("Checking") || a.contains("Bank"))
            })
        })
        .unwrap_or(0);

    let files = ledger_files(s);
    s.import.target_file_idx = default_target_file_idx(&files);
    s.import.target_accounts = target_accounts;
    s.import.all_accounts = all_accounts;
    if s.import.accounts_revision == u64::MAX {
        s.import.target_account_idx = default_idx;
    } else if s.import.target_account_idx >= s.import.target_accounts.len() {
        s.import.target_account_idx = 0;
    }
    s.import.accounts_revision = s.data.revision;
}

fn restage(s: &mut Beans) {
    ensure_accounts(s);
    let Some(parsed) = s.import.parsed.clone() else {
        s.import.staged = None;
        return;
    };
    let target_account = s
        .import
        .target_accounts
        .get(s.import.target_account_idx)
        .cloned()
        .unwrap_or_else(|| DEMO_CHECKING.to_owned());
    let rules = default_categorization_rules();
    match stage_import(parsed, &s.data.ledger, &target_account, &rules) {
        Ok(staged) => {
            s.import.staged = Some(staged);
            s.import.error = None;
            s.import.editing_row = None;
        }
        Err(err) => {
            s.import.error = Some(err.to_string());
        }
    }
}

/// Loads and stages a bank statement file from disk (file picker or drag-and-drop).
pub fn load_path(s: &mut Beans, path: PathBuf) {
    ensure_accounts(s);
    let bytes = match fs::read(&path) {
        Ok(b) => b,
        Err(err) => {
            s.import.error = Some(format!("Could not read {}: {err}", display_path(&path)));
            return;
        }
    };
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| display_path(&path));
    match parse_statement(&path, &bytes) {
        Ok(parsed) => {
            s.import.source_name = Some(name.clone());
            s.import.parsed = Some(parsed);
            restage(s);
            s.toast(format!("Parsed statement {name}"));
        }
        Err(err) => {
            s.import.error = Some(format!("Could not parse {name}: {err}"));
        }
    }
}

/// Loads the embedded USD `camt.053` statement and stages it against the active ledger.
pub fn load_sample(s: &mut Beans) {
    ensure_accounts(s);
    match parse_statement(Path::new(SAMPLE_NAME), SAMPLE_CAMT053_XML.as_bytes()) {
        Ok(parsed) => {
            s.import.source_name = Some(format!("{SAMPLE_NAME} (Sample)"));
            s.import.parsed = Some(parsed);
            restage(s);
        }
        Err(err) => {
            s.import.error = Some(format!("Sample parse failed: {err}"));
        }
    }
}

fn open_statement_dialog(s: &mut Beans, tx: &mut Tx) {
    let options = FileDialogOptions {
        title: "Open a bank or card statement".into(),
        directory: s.data.root.parent().map(Path::to_path_buf),
        ..FileDialogOptions::default()
    }
    .filter("Bank Statements (XML, MT940, CSV)", STATEMENT_EXTENSIONS);
    tx.open_file(options, |st: &mut Beans, result, _| match result {
        Ok(Some(path)) => load_path(st, path),
        Ok(None) => {}
        Err(err) => st.toast(format!("File chooser unavailable: {err}")),
    });
}

fn commit_import(s: &mut Beans) {
    let Some(staged) = &s.import.staged else {
        return;
    };
    let drafts = staged.to_drafts();
    if drafts.is_empty() {
        s.import.error = Some("Select at least one row to append.".to_owned());
        return;
    }
    let files = ledger_files(s);
    let target_file = files
        .get(s.import.target_file_idx)
        .or_else(|| files.first())
        .cloned()
        .unwrap_or_else(|| s.data.root.clone());
    let rel = display_rel_path(&s.data.root, &target_file);
    let count = drafts.len();

    match preview_append_batch(&target_file, &drafts) {
        Ok(preview) => match commit_preview(&preview) {
            Ok(_) => {
                s.import.error = None;
                s.reload_now();
                restage(s);
                s.toast(format!("Appended {count} transactions to {rel}"));
            }
            Err(WriterError::Conflict { .. }) => {
                s.import.error = Some(format!(
                    "File conflict: {rel} changed on disk since preview. Review the refreshed diff and click Append again."
                ));
            }
            Err(err) => s.import.error = Some(err.to_string()),
        },
        Err(err) => s.import.error = Some(err.to_string()),
    }
}

fn format_label(fmt: StatementFormat) -> &'static str {
    match fmt {
        StatementFormat::Camt053 => "ISO 20022 camt.053",
        StatementFormat::Mt940 => "SWIFT MT940",
        StatementFormat::CsvChase => "Chase CSV",
        StatementFormat::CsvAmex => "Amex CSV",
        StatementFormat::CsvFidelity => "Fidelity CSV",
        StatementFormat::CsvVanguard => "Vanguard CSV",
        StatementFormat::CsvRevolut => "Revolut CSV",
        StatementFormat::CsvIbkr => "IBKR CSV",
        StatementFormat::CsvGeneric => "Generic CSV",
    }
}

/// Renders Workspace `8`: Bank & Card Statement Import Studio.
pub fn view(s: &Beans, p: &Palette, _width: f32) -> El {
    let top_bar = row()
        .w_full()
        .px(20.0)
        .py(12.0)
        .gap(10.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], p.hairline)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(ui::strong("Bank & Card Statement Import Studio", 16.0, p.ink))
                .child(ui::label(
                    "Drop or open ISO 20022 camt.053 XML, SWIFT MT940, or US/International CSV statements.",
                    12.0,
                    p.secondary,
                )),
        )
        .child(
            ui::button(p, "import-load-sample", "Load Sample Bank Statement", false)
                .on_press(load_sample),
        )
        .child(
            ui::primary_button(p, "import-open-file", "Open Statement File")
                .on_press_tx(open_statement_dialog),
        );

    let err_banner = s.import.error.as_ref().map(|err| {
        row()
            .w_full()
            .px(14.0)
            .py(10.0)
            .gap(8.0)
            .center_y()
            .radius(7.0)
            .fill(p.red.alpha(0.14))
            .border(1.0, p.red.alpha(0.35))
            .child(icon(&icons::WARNING, 14.0).color(p.red).a11y_hidden())
            .child(
                ui::label(err.as_str(), 12.0, p.red)
                    .grow(1.0)
                    .min_w(0.0)
                    .wrap(),
            )
    });

    let Some(staged) = &s.import.staged else {
        let empty = col()
            .grow(1.0)
            .w_full()
            .center()
            .padding(28.0)
            .gap(12.0)
            .children(err_banner)
            .child(
                row()
                    .size(48.0, 48.0)
                    .center()
                    .radius(12.0)
                    .fill(p.tint)
                    .border(1.0, p.accent.alpha(0.35))
                    .child(icon(&icons::IMPORT, 22.0).color(p.accent).a11y_hidden()),
            )
            .child(ui::strong("Drop a bank statement anywhere on this window", 16.0, p.ink))
            .child(ui::label(
                "Supported formats: ISO 20022 camt.053, SWIFT MT940, Chase, Amex, Fidelity, Vanguard, Revolut, IBKR, and generic CSV.",
                12.5,
                p.secondary,
            ))
            .child(
                row()
                    .gap(10.0)
                    .pt(6.0)
                    .child(
                        ui::primary_button(p, "import-empty-open", "Choose Statement File")
                            .on_press_tx(open_statement_dialog),
                    )
                    .child(
                        ui::button(
                            p,
                            "import-empty-sample",
                            "Load Sample Bank Statement",
                            false,
                        )
                        .on_press(load_sample),
                    ),
            );
        return col().w_full().h_full().child(top_bar).child(empty);
    };

    // Summary counts
    let mut new_count = 0usize;
    let mut dup_count = 0usize;
    let mut xfer_count = 0usize;
    let mut selected_count = 0usize;
    for r in &staged.rows {
        if r.selected {
            selected_count += 1;
        }
        match r.status {
            ImportRowStatus::New => new_count += 1,
            ImportRowStatus::PossibleDuplicate { .. } => dup_count += 1,
            ImportRowStatus::TransferCandidate { .. } => xfer_count += 1,
        }
    }

    let files = ledger_files(s);
    let target_file = files
        .get(s.import.target_file_idx)
        .or_else(|| files.first())
        .cloned()
        .unwrap_or_else(|| s.data.root.clone());
    let target_rel = display_rel_path(&s.data.root, &target_file);

    // Metadata & balance tie-out strip
    let balance_summary = match (&staged.opening_balance, &staged.closing_balance) {
        (Some(open), Some(close)) => format!(
            "{} → {}",
            fmt_exact_amount(&open.amount),
            fmt_exact_amount(&close.amount)
        ),
        _ => "No statement balances".to_owned(),
    };
    let (tie_label, tie_fg, tie_bg) = if staged.balance_tied {
        ("Balanced", p.green, p.green.alpha(0.15))
    } else {
        ("Check delta", p.amber, p.amber.alpha(0.15))
    };

    let summary_strip = ui::card(p)
        .padding(12.0)
        .gap(10.0)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .flex_wrap()
                .child(ui::badge(format_label(staged.format), p.accent, p.tint))
                .child(ui::mono(
                    s.import.source_name.as_deref().unwrap_or("statement"),
                    11.5,
                    p.ink,
                ))
                .child(ui::badge(tie_label, tie_fg, tie_bg))
                .child(ui::mono(balance_summary, 11.0, p.secondary))
                .child(spacer())
                .child(ui::badge(
                    format!("{new_count} new"),
                    p.green,
                    p.green.alpha(0.14),
                ))
                .child(ui::badge(
                    format!("{dup_count} possible dup"),
                    p.amber,
                    p.amber.alpha(0.14),
                ))
                .child(ui::badge(
                    format!("{xfer_count} transfer"),
                    p.blue,
                    p.blue.alpha(0.14),
                )),
        )
        .child(
            row()
                .w_full()
                .gap(10.0)
                .center_y()
                .flex_wrap()
                .child(ui::label("Target account:", 11.5, p.secondary))
                .child(
                    row()
                        .key("import-target-account")
                        .role("button")
                        .focusable(true)
                        .press_on_return()
                        .h(28.0)
                        .px(9.0)
                        .center_y()
                        .radius(6.0)
                        .fill(p.surface2)
                        .hover_fill(p.hover())
                        .border(1.0, p.edge)
                        .cursor(Cursor::Pointer)
                        .help("Click to cycle target Asset/Liability account")
                        .on_press(|st: &mut Beans| {
                            ensure_accounts(st);
                            let len = st.import.target_accounts.len().max(1);
                            st.import.target_account_idx = (st.import.target_account_idx + 1) % len;
                            restage(st);
                        })
                        .child(ui::mono(staged.account.as_str(), 11.5, p.ink)),
                )
                .child(ui::label("Target file:", 11.5, p.secondary))
                .child(
                    row()
                        .key("import-target-file")
                        .role("button")
                        .focusable(true)
                        .press_on_return()
                        .h(28.0)
                        .px(9.0)
                        .center_y()
                        .radius(6.0)
                        .fill(p.surface2)
                        .hover_fill(p.hover())
                        .border(1.0, p.edge)
                        .cursor(Cursor::Pointer)
                        .help("Click to cycle target .beancount file")
                        .on_press(|st: &mut Beans| {
                            let len = ledger_files(st).len().max(1);
                            st.import.target_file_idx = (st.import.target_file_idx + 1) % len;
                        })
                        .child(ui::mono(target_rel.clone(), 11.5, p.ink)),
                )
                .child(spacer())
                .child(
                    ui::button(p, "import-select-new", "Select New", false)
                        .h(26.0)
                        .px(8.0)
                        .on_press(|st: &mut Beans| {
                            if let Some(staged) = &mut st.import.staged {
                                for r in &mut staged.rows {
                                    r.selected = !matches!(
                                        r.status,
                                        ImportRowStatus::PossibleDuplicate { .. }
                                    );
                                }
                            }
                        }),
                )
                .child(
                    ui::button(
                        p,
                        "import-toggle-diff",
                        if s.import.show_diff {
                            "Hide Diff"
                        } else {
                            "Show Diff"
                        },
                        s.import.show_diff,
                    )
                    .h(26.0)
                    .px(8.0)
                    .on_press(|st: &mut Beans| st.import.show_diff = !st.import.show_diff),
                ),
        );

    // Interactive staged rows table
    let mut table = col()
        .w_full()
        .min_w(0.0)
        .radius(8.0)
        .fill(p.surface)
        .border(1.0, p.hairline)
        .child(
            row()
                .w_full()
                .h(30.0)
                .px(12.0)
                .gap(10.0)
                .center_y()
                .fill(p.surface2)
                .border_sides([0.0, 0.0, 1.0, 0.0], p.hairline)
                .child(ui::strong("Use", 10.5, p.secondary).w(32.0))
                .child(ui::strong("Date", 10.5, p.secondary).w(88.0))
                .child(
                    ui::strong("Payee / Memo", 10.5, p.secondary)
                        .grow(1.4)
                        .min_w(0.0),
                )
                .child(
                    row()
                        .w(116.0)
                        .justify_end()
                        .child(ui::strong("Amount", 10.5, p.secondary)),
                )
                .child(ui::strong("Status", 10.5, p.secondary).w(96.0))
                .child(
                    ui::strong("Counter-Account", 10.5, p.secondary)
                        .grow(1.2)
                        .min_w(0.0),
                ),
        );

    for (idx, r) in staged.rows.iter().enumerate() {
        let is_editing = s.import.editing_row == Some(idx);
        let title = r
            .entry
            .payee
            .as_deref()
            .filter(|t| !t.is_empty())
            .unwrap_or(&r.entry.narration);
        let memo = if r.entry.payee.as_deref().is_some_and(|t| !t.is_empty()) {
            r.entry.narration.as_str()
        } else {
            ""
        };
        let amt_str = fmt_exact_amount(&r.entry.amount);
        let amt_color = if r.entry.amount.number < openbeans_core::Decimal::ZERO {
            p.ink
        } else {
            p.green
        };

        let (st_label, st_fg, st_bg) = match &r.status {
            ImportRowStatus::New => ("New", p.green, p.green.alpha(0.15)),
            ImportRowStatus::PossibleDuplicate { .. } => {
                ("Duplicate?", p.amber, p.amber.alpha(0.16))
            }
            ImportRowStatus::TransferCandidate { .. } => ("Transfer", p.blue, p.blue.alpha(0.15)),
        };

        let checkbox = row()
            .key(format!("import-chk-{idx}"))
            .role("checkbox")
            .label(format!("Include {title} in import"))
            .checked(r.selected)
            .focusable(true)
            .press_on_return()
            .size(18.0, 18.0)
            .center()
            .radius(4.0)
            .fill(if r.selected { p.accent } else { p.surface2 })
            .border(1.0, if r.selected { p.accent } else { p.edge })
            .cursor(Cursor::Pointer)
            .on_press(move |st: &mut Beans| {
                if let Some(staged) = &mut st.import.staged
                    && let Some(row) = staged.rows.get_mut(idx)
                {
                    row.selected = !row.selected;
                }
            })
            .children(
                r.selected
                    .then(|| icon(&icons::CHECK, 12.0).color(p.on_accent()).a11y_hidden()),
            );

        let account_cell = if is_editing {
            row()
                .grow(1.2)
                .min_w(0.0)
                .gap(4.0)
                .center_y()
                .child(
                    ui::field(
                        p,
                        "import-row-acct-edit",
                        &s.import.row_account_edit,
                        "Account",
                    )
                    .label("Counter-account")
                    .h(26.0)
                    .grow(1.0)
                    .on_edit(|st: &mut Beans| &mut st.import.row_account_edit)
                    .on_submit(move |st: &mut Beans, _| {
                        let val = st.import.row_account_edit.text.trim().to_owned();
                        if !val.is_empty()
                            && let Some(staged) = &mut st.import.staged
                            && let Some(row) = staged.rows.get_mut(idx)
                        {
                            row.suggested_account = val;
                        }
                        st.import.editing_row = None;
                    }),
                )
                .child(
                    ui::button(p, format!("import-row-save-{idx}"), "OK", true)
                        .h(26.0)
                        .px(7.0)
                        .on_press(move |st: &mut Beans| {
                            let val = st.import.row_account_edit.text.trim().to_owned();
                            if !val.is_empty()
                                && let Some(staged) = &mut st.import.staged
                                && let Some(row) = staged.rows.get_mut(idx)
                            {
                                row.suggested_account = val;
                            }
                            st.import.editing_row = None;
                        }),
                )
        } else {
            let current_acct = r.suggested_account.clone();
            row()
                .key(format!("import-acct-{idx}"))
                .role("button")
                .focusable(true)
                .press_on_return()
                .grow(1.2)
                .min_w(0.0)
                .h(26.0)
                .px(7.0)
                .center_y()
                .radius(5.0)
                .fill(p.surface2)
                .hover_fill(p.tint)
                .border(1.0, p.hairline)
                .cursor(Cursor::Pointer)
                .help("Click to edit counter-account")
                .on_press(move |st: &mut Beans| {
                    st.import.editing_row = Some(idx);
                    let mut ed = TextEdit::new(&current_acct);
                    ed.focused = true;
                    st.import.row_account_edit = ed;
                })
                .child(ui::mono(r.suggested_account.as_str(), 11.0, p.ink).truncate())
        };

        let row_bg = if !r.selected {
            p.canvas.alpha(0.45)
        } else {
            Color::TRANSPARENT
        };

        let table_row = row()
            .key(format!("import-row-{idx}"))
            .w_full()
            .px(12.0)
            .py(8.0)
            .gap(10.0)
            .center_y()
            .fill(row_bg)
            .hover_fill(p.hover())
            .hover_motion(HOVER, HOVER)
            .press_motion(Curve::Instant, Curve::Instant)
            .border_sides(
                [
                    0.0,
                    0.0,
                    if idx + 1 < staged.rows.len() {
                        1.0
                    } else {
                        0.0
                    },
                    0.0,
                ],
                p.hairline,
            )
            .child(row().w(32.0).center_y().child(checkbox))
            .child(ui::mono(r.entry.booking_date.to_string(), 11.0, p.secondary).w(88.0))
            .child(
                col()
                    .grow(1.4)
                    .min_w(0.0)
                    .gap(1.0)
                    .child(ui::strong(title, 12.0, p.ink).truncate())
                    .children(
                        (!memo.is_empty()).then(|| ui::label(memo, 10.5, p.muted).truncate()),
                    ),
            )
            .child(
                row()
                    .w(116.0)
                    .justify_end()
                    .child(ui::mono(amt_str, 11.5, amt_color)),
            )
            .child(row().w(96.0).child(ui::badge(st_label, st_fg, st_bg)))
            .child(account_cell);

        table = table.child(table_row);
    }

    // Live batch unified diff drawer
    let drafts = staged.to_drafts();
    let (diff_text, preview_err) = if drafts.is_empty() {
        (String::new(), None)
    } else {
        match preview_append_batch(&target_file, &drafts) {
            Ok(preview) => (preview.unified_diff, None),
            Err(err) => (String::new(), Some(err.to_string())),
        }
    };

    let diff_drawer = s.import.show_diff.then(|| {
        ui::card(p)
            .gap(8.0)
            .child(
                row()
                    .w_full()
                    .center_y()
                    .child(ui::strong(
                        "Live .beancount Batch Diff Preview",
                        13.0,
                        p.ink,
                    ))
                    .child(spacer())
                    .child(ui::mono(
                        format!("{selected_count} selected -> {target_rel}"),
                        11.0,
                        p.muted,
                    )),
            )
            .child(diff_box(
                p,
                &diff_text,
                preview_err
                    .as_deref()
                    .unwrap_or("Select one or more rows to preview the batch append diff."),
            ))
    });

    let commit_btn = if selected_count > 0 && preview_err.is_none() {
        ui::primary_button(
            p,
            "import-commit",
            if selected_count == 1 {
                "Append 1 Transaction".to_owned()
            } else {
                format!("Append {selected_count} Transactions")
            },
        )
        .h(34.0)
        .px(16.0)
        .on_press(commit_import)
    } else {
        ui::button(p, "import-commit-disabled", "Append 0 Transactions", false)
            .h(34.0)
            .opacity(0.5)
    };

    let footer = row()
        .w_full()
        .px(20.0)
        .py(12.0)
        .gap(10.0)
        .center_y()
        .border_sides([1.0, 0.0, 0.0, 0.0], p.hairline)
        .fill(p.surface)
        .child(ui::label(
            format!("Atomic hash-checked append to {target_rel}"),
            12.0,
            p.secondary,
        ))
        .child(spacer())
        .child(commit_btn);

    let scroll_body = col()
        .w_full()
        .min_w(0.0)
        .padding(18.0)
        .gap(14.0)
        .children(err_banner)
        .child(summary_strip)
        .child(table)
        .children(diff_drawer);

    col()
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(top_bar)
        .child(ui::scroll(p, "import-scroll", scroll_body))
        .child(footer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_camt053_parses_and_ties_out() {
        let parsed = parse_statement(Path::new("sample.xml"), SAMPLE_CAMT053_XML.as_bytes())
            .expect("sample camt.053 must parse");
        assert_eq!(parsed.format, StatementFormat::Camt053);
        assert_eq!(parsed.entries.len(), 6);
        assert_eq!(parsed.balance_tied, Some(true));
        assert!(
            parsed.warnings.is_empty(),
            "warnings: {:?}",
            parsed.warnings
        );
    }
}
