//! Keyboard-first Quick-Add Transaction modal (`Ctrl+N` / `Cmd+N`).
//!
//! Validates and previews drafts through `openbeans_core::writer::preview_append_transaction`
//! and commits atomically via `writer::commit_preview` with SHA-256 conflict detection.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use chrono::NaiveDate;
use openbeans_core::{
    import::learn_payee_accounts,
    writer::{
        DraftPosting, FileEditPreview, NewTransactionDraft, WriterError, commit_preview,
        preview_append_transaction,
    },
};
use rune::{
    Color, Cursor, El, Key, KeyEvent, Mods, TextEdit, Tx, col, el, icon, row, spacer, text,
};

use crate::{
    dataset::{DEMO_CHECKING, display_path},
    icons,
    state::Beans,
    theme::{self, Palette},
    ui,
};

const MODAL_KEY: &str = "quick-add-modal";
const PAYEE_KEY: &str = "qa-payee";

/// Editable state for a single posting leg in Quick-Add.
#[derive(Clone, Debug)]
pub struct LegEdit {
    pub account: TextEdit,
    pub amount: TextEdit,
    pub commodity: TextEdit,
}

impl LegEdit {
    fn new(account: &str, amount: &str, commodity: &str) -> Self {
        Self {
            account: TextEdit::new(account),
            amount: TextEdit::new(amount),
            commodity: TextEdit::new(commodity),
        }
    }
}

/// Persistent UI state for the Quick-Add Transaction modal.
#[derive(Default)]
pub struct QuickAddUi {
    pub open: bool,
    pub date: TextEdit,
    pub flag: char,
    pub payee: TextEdit,
    pub narration: TextEdit,
    pub tags: TextEdit,
    pub target_file_idx: usize,
    pub legs: Vec<LegEdit>,
    pub learned_payees: BTreeMap<String, String>,
    pub all_payees: Vec<String>,
    pub all_accounts: Vec<String>,
    pub commit_error: Option<String>,
    pub auto_suggested_account: Option<String>,
    restore_focus: Option<String>,
}

/// Returns all `.beancount`/`.bean` source files in the active ledger manifest.
pub(crate) fn ledger_files(s: &Beans) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = s
        .data
        .ledger
        .manifest
        .iter()
        .map(|src| src.path.clone())
        .collect();
    if files.is_empty() {
        files.push(s.data.root.clone());
    }
    files
}

/// Picks the latest year include file (e.g. `2026.beancount`) when present, otherwise the last manifest file or root.
pub(crate) fn default_target_file_idx(files: &[PathBuf]) -> usize {
    if files.len() <= 1 {
        return 0;
    }
    let mut best_year: Option<(u32, usize)> = None;
    for (idx, path) in files.iter().enumerate() {
        if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
            // Look for a 4-digit year token in the filename stem (e.g. "2026" or "txns-2026").
            for part in stem.split(['-', '_', '.', ' ']) {
                if part.len() == 4
                    && let Ok(year) = part.parse::<u32>()
                    && (1990..=2100).contains(&year)
                    && best_year.is_none_or(|(prev, _)| year >= prev)
                {
                    best_year = Some((year, idx));
                }
            }
        }
    }
    best_year.map_or(0, |(_, idx)| idx)
}

/// Formats a ledger file path relative to the ledger root directory.
pub(crate) fn display_rel_path(root: &Path, target: &Path) -> String {
    let base = root.parent().unwrap_or_else(|| Path::new(""));
    display_path(target.strip_prefix(base).unwrap_or(target))
}

/// Opens the Quick-Add modal, initialized from the active ledger.
pub fn open(s: &mut Beans, tx: &mut Tx) {
    let prev = tx
        .focused()
        .filter(|key| *key != MODAL_KEY && !key.starts_with("qa-"))
        .map(str::to_owned);
    init_state(s, prev);
    tx.focus(PAYEE_KEY, false);
    tx.instant();
}

/// Closes the Quick-Add modal and restores focus.
pub fn close(s: &mut Beans, tx: &mut Tx) {
    s.quick_add.open = false;
    s.quick_add.commit_error = None;
    if let Some(prev) = s.quick_add.restore_focus.take() {
        tx.return_focus(prev, true);
    }
    tx.instant();
}

/// Toggles the Quick-Add modal.
pub fn toggle(s: &mut Beans, tx: &mut Tx) {
    if s.quick_add.open {
        close(s, tx);
    } else {
        open(s, tx);
    }
}

/// Seeds a realistic filled-in Quick-Add modal for headless `--snap` scenes and tests.
pub fn seed_scene(s: &mut Beans) {
    init_state(s, None);
    let currency = s.data.currency.clone();
    let checking = s
        .quick_add
        .all_accounts
        .iter()
        .find(|a| a.as_str() == DEMO_CHECKING)
        .or_else(|| {
            s.quick_add.all_accounts.iter().find(|a| {
                a.starts_with("Assets:") && (a.contains("Checking") || a.contains("Bank"))
            })
        })
        .map_or(DEMO_CHECKING, String::as_str);
    let groceries = s
        .quick_add
        .all_accounts
        .iter()
        .find(|a| a.as_str() == "Expenses:Food:Groceries")
        .or_else(|| {
            s.quick_add.all_accounts.iter().find(|a| {
                a.starts_with("Expenses:") && (a.contains("Groceries") || a.contains("Food"))
            })
        })
        .map_or("Expenses:Food:Groceries", String::as_str);

    s.quick_add.payee = TextEdit::new("Trader Joe's");
    s.quick_add.narration = TextEdit::new("Weekly groceries");
    s.quick_add.tags = TextEdit::new("#groceries");
    s.quick_add.flag = '*';
    s.quick_add.legs = vec![
        LegEdit::new(groceries, "64.80", &currency),
        LegEdit::new(checking, "", &currency),
    ];
    s.quick_add.auto_suggested_account = Some(groceries.to_owned());
}

fn init_state(s: &mut Beans, restore_focus: Option<String>) {
    s.data.ensure_full_ledger();
    let files = ledger_files(s);
    let target_file_idx = default_target_file_idx(&files);
    let learned_payees = learn_payee_accounts(&s.data.ledger);

    let mut payee_set = BTreeSet::new();
    for txn in s.data.ledger.transactions() {
        if let Some(p) = txn
            .payee
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
        {
            payee_set.insert(p.to_owned());
        }
    }
    let all_payees: Vec<String> = payee_set.into_iter().collect();

    let mut account_set: BTreeSet<String> = s.data.ledger.accounts.keys().cloned().collect();
    for txn in s.data.ledger.transactions() {
        for post in &txn.postings {
            account_set.insert(post.account.clone());
        }
    }
    let all_accounts: Vec<String> = account_set.into_iter().collect();

    let default_date = s.data.to.format("%Y-%m-%d").to_string();
    let default_asset = all_accounts
        .iter()
        .find(|a| a.starts_with("Assets:") && (a.contains("Checking") || a.contains("Bank")))
        .or_else(|| all_accounts.iter().find(|a| a.starts_with("Assets:")))
        .cloned()
        .unwrap_or_else(|| "Assets:Checking".to_owned());
    let currency = s.data.currency.clone();

    let mut payee = TextEdit::new("");
    payee.focused = true;

    s.quick_add = QuickAddUi {
        open: true,
        date: TextEdit::new(default_date),
        flag: '*',
        payee,
        narration: TextEdit::new(""),
        tags: TextEdit::new(""),
        target_file_idx,
        legs: vec![
            LegEdit::new("", "", &currency),
            LegEdit::new(&default_asset, "", &currency),
        ],
        learned_payees,
        all_payees,
        all_accounts,
        commit_error: None,
        auto_suggested_account: None,
        restore_focus,
    };
}

/// Handles keyboard shortcuts while the Quick-Add modal is open.
pub fn key(s: &mut Beans, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if !s.quick_add.open {
        return false;
    }
    if ev.key == Key::Escape && ev.mods == Mods::default() {
        close(s, tx);
        return true;
    }
    let cmd_enter = ev.key == Key::Enter
        && ((cfg!(target_os = "macos") && ev.mods.cmd)
            || (!cfg!(target_os = "macos") && ev.mods.ctrl));
    if cmd_enter && !tx.key_repeat() {
        commit(s, tx);
        return true;
    }
    false
}

enum ValidationState {
    Ready {
        interpolated: bool,
        preview: FileEditPreview,
    },
    Error(String),
}

fn build_draft(qa: &QuickAddUi) -> Result<(NewTransactionDraft, bool), String> {
    let date_str = qa.date.text.trim();
    let date = NaiveDate::parse_from_str(date_str, "%Y-%m-%d")
        .map_err(|_| format!("Invalid date {date_str:?} (use YYYY-MM-DD)"))?;

    let payee_trimmed = qa.payee.text.trim();
    let payee = (!payee_trimmed.is_empty()).then(|| payee_trimmed.to_owned());
    let narration = qa.narration.text.trim().to_owned();

    let tags: Vec<String> = qa
        .tags
        .text
        .split(|c: char| c.is_whitespace() || c == ',')
        .map(|t| t.trim().trim_start_matches('#'))
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
        .collect();

    let mut postings = Vec::with_capacity(qa.legs.len());
    let mut interpolated_count = 0usize;
    for leg in &qa.legs {
        let acct = leg.account.text.trim();
        let amt = leg.amount.text.trim();
        let comm = leg.commodity.text.trim();
        if amt.is_empty() {
            interpolated_count += 1;
            postings.push(DraftPosting {
                account: acct.to_owned(),
                amount: None,
                commodity: None,
                ..DraftPosting::default()
            });
        } else {
            postings.push(DraftPosting {
                account: acct.to_owned(),
                amount: Some(amt.to_owned()),
                commodity: Some(comm.to_owned()),
                ..DraftPosting::default()
            });
        }
    }

    let draft = NewTransactionDraft {
        date,
        flag: if qa.flag == '!' { '!' } else { '*' },
        payee,
        narration,
        tags,
        links: Vec::new(),
        postings,
        metadata: Vec::new(),
    };
    Ok((draft, interpolated_count == 1))
}

fn validate_and_preview(s: &Beans) -> ValidationState {
    let files = ledger_files(s);
    let target = files
        .get(s.quick_add.target_file_idx)
        .or_else(|| files.first())
        .cloned()
        .unwrap_or_else(|| s.data.root.clone());

    let (draft, interpolated) = match build_draft(&s.quick_add) {
        Ok(res) => res,
        Err(msg) => return ValidationState::Error(msg),
    };

    match preview_append_transaction(&target, &draft) {
        Ok(preview) => ValidationState::Ready {
            interpolated,
            preview,
        },
        Err(err) => ValidationState::Error(err.to_string()),
    }
}

fn apply_payee_suggestion(s: &mut Beans, payee_name: String) {
    s.quick_add.payee = TextEdit::new(&payee_name);
    let norm = payee_name
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if let Some(suggested) = s.quick_add.learned_payees.get(&norm).cloned() {
        let should_fill = s.quick_add.legs.first().is_some_and(|leg| {
            let cur = leg.account.text.trim();
            cur.is_empty()
                || s.quick_add
                    .auto_suggested_account
                    .as_deref()
                    .is_some_and(|prev| prev == cur)
        });
        if should_fill && let Some(leg0) = s.quick_add.legs.first_mut() {
            leg0.account = TextEdit::new(&suggested);
            s.quick_add.auto_suggested_account = Some(suggested);
        }
    }
}

fn maybe_auto_suggest_on_payee_edit(s: &mut Beans) {
    let norm = s
        .quick_add
        .payee
        .text
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if norm.len() < 2 {
        return;
    }
    if let Some(suggested) = s.quick_add.learned_payees.get(&norm).cloned() {
        let should_fill = s.quick_add.legs.first().is_some_and(|leg| {
            let cur = leg.account.text.trim();
            cur.is_empty()
                || s.quick_add
                    .auto_suggested_account
                    .as_deref()
                    .is_some_and(|prev| prev == cur)
        });
        if should_fill && let Some(leg0) = s.quick_add.legs.first_mut() {
            leg0.account = TextEdit::new(&suggested);
            s.quick_add.auto_suggested_account = Some(suggested);
        }
    }
}

fn commit(s: &mut Beans, tx: &mut Tx) {
    s.quick_add.commit_error = None;
    let preview = match validate_and_preview(s) {
        ValidationState::Ready { preview, .. } => preview,
        ValidationState::Error(err) => {
            s.quick_add.commit_error = Some(err);
            return;
        }
    };
    let rel = display_rel_path(&s.data.root, &preview.target_file);
    match commit_preview(&preview) {
        Ok(_receipt) => {
            close(s, tx);
            s.reload_now();
            s.toast(format!("Saved transaction to {rel}"));
        }
        Err(WriterError::Conflict { .. }) => {
            s.quick_add.commit_error = Some(format!(
                "File conflict: {rel} changed on disk since preview. Review the refreshed diff and click Save again."
            ));
        }
        Err(err) => {
            s.quick_add.commit_error = Some(err.to_string());
        }
    }
}

/// Renders the Quick-Add Transaction modal overlay layers when open.
pub fn view(s: &Beans, p: &Palette, width: f32, height: f32) -> Vec<El> {
    if !s.quick_add.open {
        return Vec::new();
    }
    let qa = &s.quick_add;
    let files = ledger_files(s);
    let target_file = files
        .get(qa.target_file_idx)
        .or_else(|| files.first())
        .cloned()
        .unwrap_or_else(|| s.data.root.clone());
    let target_rel = display_rel_path(&s.data.root, &target_file);

    let validation = validate_and_preview(s);
    let (status_label, status_fg, status_bg, can_save, diff_text) = match &validation {
        ValidationState::Ready {
            interpolated: false,
            preview,
        } => (
            "Balanced".to_owned(),
            p.green,
            p.green.alpha(0.15),
            true,
            preview.unified_diff.clone(),
        ),
        ValidationState::Ready {
            interpolated: true,
            preview,
        } => (
            "1 leg interpolated".to_owned(),
            p.blue,
            p.blue.alpha(0.15),
            true,
            preview.unified_diff.clone(),
        ),
        ValidationState::Error(msg) => (
            msg.clone(),
            p.amber,
            p.amber.alpha(0.15),
            false,
            String::new(),
        ),
    };

    // Modal header
    let header = row()
        .w_full()
        .px(18.0)
        .py(14.0)
        .gap(10.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], p.hairline)
        .child(
            row()
                .size(26.0, 26.0)
                .center()
                .radius(6.0)
                .fill(p.tint)
                .child(icon(&icons::PLUS, 14.0).color(p.accent).a11y_hidden()),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(ui::strong("New Transaction", 15.0, p.ink))
                .child(ui::label(
                    "Atomic append with live balance verification and diff preview",
                    11.5,
                    p.secondary,
                )),
        )
        .child(ui::badge(status_label.clone(), status_fg, status_bg))
        .child(ui::icon_btn(p, "qa-close", &icons::CLOSE, "Close (Esc)", false).on_press_tx(close));

    // Row 1: Date | Flag (* / !) | Target file selector
    let flag_cleared = qa.flag != '!';
    let flag_group = row()
        .gap(4.0)
        .child(
            ui::button(p, "qa-flag-cleared", "* Cleared", flag_cleared)
                .h(32.0)
                .on_press(|s: &mut Beans| s.quick_add.flag = '*'),
        )
        .child(
            ui::button(p, "qa-flag-pending", "! Flagged", !flag_cleared)
                .h(32.0)
                .on_press(|s: &mut Beans| s.quick_add.flag = '!'),
        );

    let file_count = files.len();
    let target_btn = row()
        .key("qa-target-file")
        .role("button")
        .focusable(true)
        .press_on_return()
        .h(32.0)
        .px(10.0)
        .gap(6.0)
        .center_y()
        .radius(6.0)
        .fill(p.surface2)
        .hover_fill(p.hover())
        .border(1.0, p.edge)
        .cursor(Cursor::Pointer)
        .help(format!(
            "Target .beancount file ({file_count} available, click to cycle)"
        ))
        .on_press(move |s: &mut Beans| {
            let len = ledger_files(s).len().max(1);
            s.quick_add.target_file_idx = (s.quick_add.target_file_idx + 1) % len;
        })
        .child(ui::label("File:", 11.0, p.muted))
        .child(ui::mono(target_rel, 11.5, p.ink).truncate());

    let meta_row = row()
        .w_full()
        .gap(10.0)
        .items_end()
        .child(
            col()
                .w(132.0)
                .gap(4.0)
                .child(ui::label("Date", 11.0, p.secondary))
                .child(
                    ui::field(p, "qa-date", &qa.date, "YYYY-MM-DD")
                        .label("Transaction date")
                        .w_full()
                        .on_edit(|s: &mut Beans| &mut s.quick_add.date),
                ),
        )
        .child(
            col()
                .gap(4.0)
                .child(ui::label("Status", 11.0, p.secondary))
                .child(flag_group),
        )
        .child(spacer())
        .child(
            col()
                .gap(4.0)
                .child(ui::label("Target file", 11.0, p.secondary))
                .child(target_btn),
        );

    // Row 2: Payee (with autocomplete) + Narration
    let payee_query = qa.payee.text.trim().to_lowercase();
    let payee_matches: Vec<String> = if qa.payee.focused && !payee_query.is_empty() {
        qa.all_payees
            .iter()
            .filter(|name| {
                let low = name.to_lowercase();
                low.contains(&payee_query) && low != payee_query
            })
            .take(5)
            .cloned()
            .collect()
    } else {
        Vec::new()
    };

    let mut payee_col = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(4.0)
        .child(ui::label("Payee", 11.0, p.secondary))
        .child(
            ui::field(p, PAYEE_KEY, &qa.payee, "e.g. Trader Joe's, Amtrak")
                .label("Payee")
                .w_full()
                .on_edit(|s: &mut Beans| &mut s.quick_add.payee)
                .on_input_change(|s: &mut Beans, _| maybe_auto_suggest_on_payee_edit(s)),
        );

    if !payee_matches.is_empty() {
        let mut chips = row().w_full().gap(5.0).flex_wrap().pt(2.0);
        for (idx, candidate) in payee_matches.into_iter().enumerate() {
            let norm = candidate
                .to_lowercase()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            let hint_acct = qa.learned_payees.get(&norm).cloned();
            let chip_label = match hint_acct {
                Some(acct) => format!("{candidate} -> {acct}"),
                None => candidate.clone(),
            };
            let pick = candidate.clone();
            chips = chips.child(
                row()
                    .key(format!("qa-payee-sug-{idx}"))
                    .role("button")
                    .focusable(true)
                    .press_on_return()
                    .h(24.0)
                    .px(8.0)
                    .center_y()
                    .radius(5.0)
                    .fill(p.tint)
                    .hover_fill(p.accent.alpha(0.24))
                    .cursor(Cursor::Pointer)
                    .on_press(move |s: &mut Beans| apply_payee_suggestion(s, pick.clone()))
                    .child(ui::label(chip_label, 11.0, p.accent).truncate()),
            );
        }
        payee_col = payee_col.child(chips);
    }

    let narration_col = col()
        .grow(1.3)
        .min_w(0.0)
        .gap(4.0)
        .child(ui::label("Narration", 11.0, p.secondary))
        .child(
            ui::field(p, "qa-narration", &qa.narration, "Description or memo")
                .label("Narration")
                .w_full()
                .on_edit(|s: &mut Beans| &mut s.quick_add.narration),
        );

    let tags_col = col()
        .w(180.0)
        .gap(4.0)
        .child(ui::label("Tags", 11.0, p.secondary))
        .child(
            ui::field(p, "qa-tags", &qa.tags, "#groceries #trip")
                .label("Tags")
                .w_full()
                .on_edit(|s: &mut Beans| &mut s.quick_add.tags),
        );

    let desc_row = row()
        .w_full()
        .gap(10.0)
        .items_start()
        .child(payee_col)
        .child(narration_col)
        .child(tags_col);

    // Posting legs section
    let mut legs_col = col().w_full().gap(6.0).child(
        row()
            .w_full()
            .center_y()
            .child(ui::strong("Postings", 12.5, p.ink))
            .child(spacer())
            .child(
                ui::button(p, "qa-add-leg", "+ Add leg", false)
                    .h(26.0)
                    .px(9.0)
                    .on_press(|s: &mut Beans| {
                        let currency = s.data.currency.clone();
                        s.quick_add.legs.push(LegEdit::new("", "", &currency));
                    }),
            ),
    );

    let leg_count = qa.legs.len();
    let mut focused_leg_idx: Option<usize> = None;
    for (idx, leg) in qa.legs.iter().enumerate() {
        if leg.account.focused {
            focused_leg_idx = Some(idx);
        }
        let acct_key: &'static str = match idx {
            0 => "qa-leg-acct-0",
            1 => "qa-leg-acct-1",
            2 => "qa-leg-acct-2",
            3 => "qa-leg-acct-3",
            4 => "qa-leg-acct-4",
            _ => "qa-leg-acct-n",
        };
        let amt_key: &'static str = match idx {
            0 => "qa-leg-amt-0",
            1 => "qa-leg-amt-1",
            2 => "qa-leg-amt-2",
            3 => "qa-leg-amt-3",
            4 => "qa-leg-amt-4",
            _ => "qa-leg-amt-n",
        };
        let comm_key: &'static str = match idx {
            0 => "qa-leg-comm-0",
            1 => "qa-leg-comm-1",
            2 => "qa-leg-comm-2",
            3 => "qa-leg-comm-3",
            4 => "qa-leg-comm-4",
            _ => "qa-leg-comm-n",
        };

        let mut leg_row = row()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(
                ui::field(
                    p,
                    acct_key,
                    &leg.account,
                    "Account (e.g. Expenses:Food:Groceries)",
                )
                .label(format!("Posting {} account", idx + 1))
                .grow(1.0)
                .on_edit(move |s: &mut Beans| &mut s.quick_add.legs[idx].account),
            )
            .child(
                ui::field(p, amt_key, &leg.amount, "Auto")
                    .label(format!("Posting {} amount", idx + 1))
                    .w(116.0)
                    .on_edit(move |s: &mut Beans| &mut s.quick_add.legs[idx].amount),
            )
            .child(
                ui::field(p, comm_key, &leg.commodity, &s.data.currency)
                    .label(format!("Posting {} commodity", idx + 1))
                    .w(74.0)
                    .on_edit(move |s: &mut Beans| &mut s.quick_add.legs[idx].commodity),
            );

        if leg_count > 2 {
            leg_row = leg_row.child(
                ui::icon_btn(
                    p,
                    format!("qa-rm-leg-{idx}"),
                    &icons::CLOSE,
                    "Remove posting leg",
                    false,
                )
                .on_press(move |s: &mut Beans| {
                    if s.quick_add.legs.len() > 2 && idx < s.quick_add.legs.len() {
                        s.quick_add.legs.remove(idx);
                    }
                }),
            );
        }
        legs_col = legs_col.child(leg_row);
    }

    // Account autocomplete suggestions for focused leg
    if let Some(leg_idx) = focused_leg_idx {
        let query = qa.legs[leg_idx].account.text.trim().to_lowercase();
        let matches: Vec<String> = qa
            .all_accounts
            .iter()
            .filter(|a| {
                if query.is_empty() {
                    true
                } else {
                    let low = a.to_lowercase();
                    low.contains(&query) && low != query
                }
            })
            .take(5)
            .cloned()
            .collect();
        if !matches.is_empty() {
            let mut sug_row = row().w_full().gap(5.0).flex_wrap().pt(2.0);
            for (s_idx, acct) in matches.into_iter().enumerate() {
                let pick = acct.clone();
                sug_row = sug_row.child(
                    row()
                        .key(format!("qa-acct-sug-{s_idx}"))
                        .role("button")
                        .focusable(true)
                        .press_on_return()
                        .h(23.0)
                        .px(7.0)
                        .center_y()
                        .radius(4.0)
                        .fill(p.surface2)
                        .hover_fill(p.tint)
                        .border(1.0, p.hairline)
                        .cursor(Cursor::Pointer)
                        .on_press(move |s: &mut Beans| {
                            if let Some(leg) = s.quick_add.legs.get_mut(leg_idx) {
                                leg.account = TextEdit::new(&pick);
                            }
                        })
                        .child(ui::mono(acct, 10.5, p.secondary).truncate()),
                );
            }
            legs_col = legs_col.child(sug_row);
        }
    }

    // Unified diff preview
    let diff_section = col()
        .w_full()
        .gap(6.0)
        .child(
            row()
                .w_full()
                .center_y()
                .child(ui::strong("Live .beancount Diff Preview", 12.0, p.ink))
                .child(spacer())
                .child(ui::mono(
                    format!(
                        "sha256 verified | {}",
                        display_rel_path(&s.data.root, &target_file)
                    ),
                    10.5,
                    p.muted,
                )),
        )
        .child(diff_box(
            p,
            &diff_text,
            "Complete the postings above to preview the exact .beancount diff.",
        ));

    // Error banner if commit failed (e.g. WriterError::Conflict)
    let error_banner = qa.commit_error.as_ref().map(|err| {
        row()
            .w_full()
            .px(12.0)
            .py(9.0)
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

    // Footer bar
    let save_chord = if cfg!(target_os = "macos") {
        "Cmd+Enter"
    } else {
        "Ctrl+Enter"
    };
    let save_btn = if can_save {
        ui::primary_button(p, "qa-save", "Save to .beancount").on_press_tx(commit)
    } else {
        ui::button(p, "qa-save-disabled", "Save to .beancount", false).opacity(0.5)
    };

    let footer = row()
        .w_full()
        .px(18.0)
        .py(12.0)
        .gap(10.0)
        .center_y()
        .border_sides([1.0, 0.0, 0.0, 0.0], p.hairline)
        .child(ui::kbd(p, save_chord))
        .child(ui::label("to save", 11.5, p.muted))
        .child(spacer())
        .child(ui::button(p, "qa-cancel", "Cancel", false).on_press_tx(close))
        .child(save_btn);

    let body_content = col()
        .w_full()
        .px(18.0)
        .py(14.0)
        .gap(14.0)
        .child(meta_row)
        .child(desc_row)
        .child(legs_col)
        .children(error_banner)
        .child(diff_section);

    let modal_w = (width - 48.0).clamp(560.0, 820.0);
    let modal_h = (height - 64.0).clamp(440.0, 690.0);

    let panel = col()
        .key(MODAL_KEY)
        .w(modal_w)
        .h(modal_h)
        .min_h(0.0)
        .radius(12.0)
        .fill(p.surface)
        .border(1.0, p.edge)
        .box_shadow(p.shadow_modal())
        .child(header)
        .child(ui::scroll(p, "qa-scroll", body_content))
        .child(footer)
        .modal_tx(true, close);

    vec![
        el().key("qa-scrim")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .fill(p.scrim())
            .on_press_tx(close),
        col()
            .key("qa-layer")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .center()
            .child(panel)
            .raise(),
    ]
}

/// Shared syntax-colored unified diff box for Quick-Add, Triage, and Import previews.
pub(crate) fn diff_box(p: &Palette, diff: &str, empty_msg: &str) -> El {
    let mut box_col = col()
        .w_full()
        .min_w(0.0)
        .px(10.0)
        .py(8.0)
        .gap(2.0)
        .radius(7.0)
        .fill(p.canvas)
        .border(1.0, p.hairline);

    if diff.trim().is_empty() {
        return box_col.child(ui::label(empty_msg, 11.5, p.muted));
    }

    for line in diff.lines().take(64) {
        let (fg, bg) = if line.starts_with("+++") || line.starts_with("---") {
            (p.muted, Color::TRANSPARENT)
        } else if line.starts_with("@@") {
            (p.blue, p.blue.alpha(0.08))
        } else if line.starts_with('+') {
            (p.green, p.green.alpha(0.10))
        } else if line.starts_with('-') {
            (p.red, p.red.alpha(0.10))
        } else {
            (p.secondary, Color::TRANSPARENT)
        };
        box_col = box_col.child(
            row()
                .w_full()
                .min_w(0.0)
                .px(4.0)
                .py(1.0)
                .radius(3.0)
                .fill(bg)
                .child(
                    text(line.to_owned())
                        .font(theme::mono(11.0, 400.0).lh(15.0))
                        .color(fg)
                        .grow(1.0)
                        .min_w(0.0)
                        .wrap_anywhere(),
                ),
        );
    }
    box_col
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_target_file_prefers_latest_year() {
        let files = vec![
            PathBuf::from("/ledger/main.beancount"),
            PathBuf::from("/ledger/2024.beancount"),
            PathBuf::from("/ledger/2026.beancount"),
            PathBuf::from("/ledger/2025.beancount"),
        ];
        assert_eq!(default_target_file_idx(&files), 2);
    }
}
