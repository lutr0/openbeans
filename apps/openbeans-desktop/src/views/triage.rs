//! Fast `!` Review / Triage Workspace (Workspace `7`).
//!
//! Lists every flagged (`!`) transaction in a keyboard-first master-detail queue
//! with inline narration and account editing, live unified `.beancount` diff preview,
//! and atomic 1-key approval (`! -> *`).

use std::collections::{BTreeMap, BTreeSet};

use openbeans_core::{
    Transaction,
    import::learn_payee_accounts,
    writer::{
        WriterError, commit_preview, preview_patch_transaction_fields,
        preview_patch_transaction_flag,
    },
};
use openbeans_store::JournalFilter;
use rune::{Cursor, Curve, El, Key, KeyEvent, Mods, TextEdit, Tx, col, icon, row, spacer};

use crate::{
    charts::fmt_exact_amount,
    icons, inspector,
    quick_add::{diff_box, display_rel_path},
    state::Beans,
    theme::{HOVER, Palette},
    ui,
};

/// Persistent UI state for the Triage workspace.
#[derive(Default)]
pub struct TriageUi {
    pub selected_idx: usize,
    loaded_entry_order: Option<i64>,
    loaded_revision: u64,
    pub narration_edit: TextEdit,
    pub posting_edits: Vec<(usize, TextEdit)>,
    pub commit_error: Option<String>,
    learned_payees: BTreeMap<String, String>,
    all_accounts: Vec<String>,
    learned_revision: u64,
}

/// Returns the number of flagged (`!`) transactions in the current ledger.
pub fn pending_count(s: &Beans) -> usize {
    s.data.flagged_count
}

fn pending_transactions(s: &Beans) -> Vec<&Transaction> {
    let mut list: Vec<&Transaction> = s
        .data
        .ledger
        .transactions()
        .filter(|txn| txn.flag == '!')
        .collect();
    list.sort_by(|a, b| {
        b.date
            .cmp(&a.date)
            .then_with(|| b.entry_order.cmp(&a.entry_order))
    });
    list
}

/// Synchronizes Triage edit buffers and learned payee suggestions with the active selection.
pub fn sync(s: &mut Beans) {
    s.data.ensure_full_ledger();
    if s.triage.learned_revision != s.data.revision || s.triage.all_accounts.is_empty() {
        s.triage.learned_payees = learn_payee_accounts(&s.data.ledger);
        let mut accounts: BTreeSet<String> = s.data.ledger.accounts.keys().cloned().collect();
        for txn in s.data.ledger.transactions() {
            for p in &txn.postings {
                accounts.insert(p.account.clone());
            }
        }
        s.triage.all_accounts = accounts.into_iter().collect();
        s.triage.learned_revision = s.data.revision;
    }

    let pending = pending_transactions(s);
    if pending.is_empty() {
        s.triage.selected_idx = 0;
        s.triage.loaded_entry_order = None;
        s.triage.narration_edit = TextEdit::new("");
        s.triage.posting_edits.clear();
        return;
    }

    let clamped = s.triage.selected_idx.min(pending.len() - 1);
    let txn = pending[clamped];
    let entry_order = txn.entry_order;
    if s.triage.loaded_entry_order == Some(entry_order)
        && s.triage.loaded_revision == s.data.revision
    {
        drop(pending);
        s.triage.selected_idx = clamped;
        return;
    }

    let narration = txn.narration.clone();
    let postings: Vec<(usize, TextEdit)> = txn
        .postings
        .iter()
        .enumerate()
        .map(|(i, p)| (i, TextEdit::new(&p.account)))
        .collect();
    drop(pending);

    s.triage.selected_idx = clamped;
    s.triage.narration_edit = TextEdit::new(&narration);
    s.triage.posting_edits = postings;
    s.triage.loaded_entry_order = Some(entry_order);
    s.triage.loaded_revision = s.data.revision;
    s.triage.commit_error = None;
}

/// Handles keyboard triage shortcuts (`j`/`k`/Up/Down, `a` to approve, `o` to jump to journal).
pub fn key(s: &mut Beans, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if ev.mods != Mods::default() || tx.text_focused() {
        return false;
    }
    let count = pending_count(s);
    if count == 0 {
        return false;
    }
    match &ev.key {
        Key::Down => {
            step(s, 1);
            true
        }
        Key::Up => {
            step(s, -1);
            true
        }
        Key::Text(ch) if ch == "j" => {
            step(s, 1);
            true
        }
        Key::Text(ch) if ch == "k" => {
            step(s, -1);
            true
        }
        Key::Text(ch) if ch == "a" && !tx.key_repeat() => {
            approve_flag_only(s);
            true
        }
        Key::Text(ch) if ch == "o" && !tx.key_repeat() => {
            jump_to_journal(s);
            true
        }
        _ => false,
    }
}

fn step(s: &mut Beans, delta: isize) {
    let count = pending_count(s);
    if count == 0 {
        return;
    }
    let next = (s.triage.selected_idx as isize + delta).clamp(0, count as isize - 1) as usize;
    s.triage.selected_idx = next;
    s.triage.loaded_entry_order = None;
    sync(s);
}

fn select_index(s: &mut Beans, idx: usize) {
    s.triage.selected_idx = idx;
    s.triage.loaded_entry_order = None;
    sync(s);
}

fn field_changes(txn: &Transaction, triage: &TriageUi) -> (Option<String>, Vec<(usize, String)>) {
    let new_narration = if triage.loaded_entry_order == Some(txn.entry_order) {
        let edited = triage.narration_edit.text.trim();
        if edited != txn.narration {
            Some(edited.to_owned())
        } else {
            None
        }
    } else {
        None
    };

    let mut replacements = Vec::new();
    if triage.loaded_entry_order == Some(txn.entry_order) {
        for (idx, edit) in &triage.posting_edits {
            if let Some(orig) = txn.postings.get(*idx) {
                let edited = edit.text.trim();
                if !edited.is_empty() && edited != orig.account {
                    replacements.push((*idx, edited.to_owned()));
                }
            }
        }
    }
    (new_narration, replacements)
}

fn approve_flag_only(s: &mut Beans) {
    sync(s);
    let Some(span) = pending_transactions(s)
        .get(s.triage.selected_idx)
        .map(|txn| txn.span.clone())
    else {
        return;
    };
    let rel = display_rel_path(&s.data.root, &span.file);
    match preview_patch_transaction_flag(&span, '*') {
        Ok(preview) => match commit_preview(&preview) {
            Ok(_) => {
                s.triage.loaded_entry_order = None;
                s.triage.commit_error = None;
                s.reload_now();
                sync(s);
                s.toast(format!("Approved transaction in {rel}"));
            }
            Err(WriterError::Conflict { .. }) => {
                s.triage.commit_error = Some(format!(
                    "File conflict: {rel} changed on disk. Review the updated diff and try again."
                ));
            }
            Err(err) => s.triage.commit_error = Some(err.to_string()),
        },
        Err(err) => s.triage.commit_error = Some(err.to_string()),
    }
}

fn save_edit_and_approve(s: &mut Beans) {
    sync(s);
    let Some((span, new_narration, replacements)) = pending_transactions(s)
        .get(s.triage.selected_idx)
        .map(|txn| {
            let (narr, repls) = field_changes(txn, &s.triage);
            (txn.span.clone(), narr, repls)
        })
    else {
        return;
    };
    let rel = display_rel_path(&s.data.root, &span.file);
    let preview_res = if new_narration.is_none() && replacements.is_empty() {
        preview_patch_transaction_flag(&span, '*')
    } else {
        preview_patch_transaction_fields(&span, Some('*'), new_narration.as_deref(), &replacements)
    };
    match preview_res {
        Ok(preview) => match commit_preview(&preview) {
            Ok(_) => {
                s.triage.loaded_entry_order = None;
                s.triage.commit_error = None;
                s.reload_now();
                sync(s);
                s.toast(format!("Saved edits & approved in {rel}"));
            }
            Err(WriterError::Conflict { .. }) => {
                s.triage.commit_error = Some(format!(
                    "File conflict: {rel} changed on disk. Review the updated diff and try again."
                ));
            }
            Err(err) => s.triage.commit_error = Some(err.to_string()),
        },
        Err(err) => s.triage.commit_error = Some(err.to_string()),
    }
}

fn jump_to_journal(s: &mut Beans) {
    let Some((date, entry_order)) = pending_transactions(s)
        .get(s.triage.selected_idx)
        .map(|txn| (txn.date, txn.entry_order))
    else {
        return;
    };
    let filter = JournalFilter {
        date_from: Some(date),
        date_to: Some(date),
        flag: Some('!'),
        ..JournalFilter::default()
    };
    if let Ok(page) = s.data.store.query_journal_page(&filter, 256, 0)
        && let Some(row) = page.rows.iter().find(|r| r.entry_order == entry_order)
    {
        s.journal_transaction(row.id);
    } else {
        s.toast("Could not locate transaction in journal index");
    }
}

fn primary_amount_label(txn: &Transaction) -> String {
    for post in &txn.postings {
        if let Some(units) = &post.units {
            return fmt_exact_amount(units);
        }
    }
    String::new()
}

/// Renders Workspace `7`: Fast `!` Review / Triage Workspace.
pub fn view(s: &Beans, p: &Palette, width: f32) -> El {
    let pending = pending_transactions(s);
    let total = pending.len();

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
                .child(
                    row()
                        .gap(8.0)
                        .center_y()
                        .child(ui::strong("Flagged Review Queue", 16.0, p.ink))
                        .child(ui::badge(
                            if total == 1 {
                                "1 pending".to_owned()
                            } else {
                                format!("{} pending", ui::count(total))
                            },
                            if total == 0 { p.green } else { p.amber },
                            if total == 0 {
                                p.green.alpha(0.15)
                            } else {
                                p.amber.alpha(0.15)
                            },
                        )),
                )
                .child(ui::label(
                    "Review and categorize flagged (!) transactions with atomic file patching.",
                    12.0,
                    p.secondary,
                )),
        )
        .child(ui::kbd(p, "j/k"))
        .child(ui::label("step", 11.0, p.muted))
        .child(ui::kbd(p, "a"))
        .child(ui::label("approve *", 11.0, p.muted))
        .child(ui::kbd(p, "o"))
        .child(ui::label("journal", 11.0, p.muted));

    if pending.is_empty() {
        return col().w_full().h_full().child(top_bar).child(
            col()
                .grow(1.0)
                .w_full()
                .center()
                .gap(10.0)
                .child(
                    row()
                        .size(44.0, 44.0)
                        .center()
                        .radius(12.0)
                        .fill(p.green.alpha(0.14))
                        .child(icon(&icons::CHECK, 22.0).color(p.green).a11y_hidden()),
                )
                .child(ui::strong("All transactions cleared", 17.0, p.ink))
                .child(ui::label(
                    "There are no flagged (!) transactions waiting for review in this ledger.",
                    13.0,
                    p.secondary,
                )),
        );
    }

    let sel_idx = s.triage.selected_idx.min(total - 1);
    let selected = pending[sel_idx];

    // Left master list
    let list_w = if width >= 1060.0 { 360.0 } else { 300.0 };
    let mut list_rows = col().w_full().min_w(0.0).padding(10.0).gap(4.0);
    for (idx, txn) in pending.iter().enumerate() {
        let active = idx == sel_idx;
        let title =
            txn.payee
                .as_deref()
                .filter(|t| !t.is_empty())
                .unwrap_or(if txn.narration.is_empty() {
                    "Untitled transaction"
                } else {
                    &txn.narration
                });
        let sub = if txn.payee.as_deref().is_some_and(|t| !t.is_empty()) {
            txn.narration.as_str()
        } else {
            ""
        };
        let amt = primary_amount_label(txn);

        let mut item = row()
            .key(format!("triage-row-{idx}"))
            .role("button")
            .focusable(true)
            .press_on_return()
            .w_full()
            .px(10.0)
            .py(9.0)
            .gap(8.0)
            .center_y()
            .radius(7.0)
            .cursor(Cursor::Pointer)
            .focus_ring(2.0, 1.0, p.blue)
            .on_press(move |st: &mut Beans| select_index(st, idx));

        if active {
            item = item.fill(p.tint).border(1.0, p.accent.alpha(0.45));
        } else {
            item = item
                .fill(p.surface)
                .hover_fill(p.surface2)
                .press_fill(p.pressed())
                .hover_motion(HOVER, HOVER)
                .press_motion(Curve::Instant, Curve::Instant)
                .border(1.0, p.hairline);
        }

        let item = item
            .child(
                row()
                    .size(20.0, 20.0)
                    .center()
                    .radius(5.0)
                    .fill(p.amber.alpha(0.16))
                    .child(ui::mono("!", 11.0, p.amber)),
            )
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(2.0)
                    .child(
                        row()
                            .w_full()
                            .gap(6.0)
                            .center_y()
                            .child(
                                ui::strong(title, 12.5, p.ink)
                                    .grow(1.0)
                                    .min_w(0.0)
                                    .truncate(),
                            )
                            .child(ui::mono(amt, 11.5, p.ink)),
                    )
                    .child(
                        row()
                            .w_full()
                            .gap(6.0)
                            .center_y()
                            .child(ui::mono(txn.date.to_string(), 10.5, p.muted))
                            .child(
                                ui::label(sub, 11.0, p.secondary)
                                    .grow(1.0)
                                    .min_w(0.0)
                                    .truncate(),
                            ),
                    ),
            );
        list_rows = list_rows.child(item);
    }

    let master_pane = col()
        .w(list_w)
        .h_full()
        .min_h(0.0)
        .fill(p.rail)
        .border_sides([0.0, 1.0, 0.0, 0.0], p.hairline)
        .child(ui::scroll(p, "triage-list-scroll", list_rows));

    // Right detail pane
    let detail_pane = detail_view(s, p, selected, sel_idx, total);

    col().w_full().h_full().min_h(0.0).child(top_bar).child(
        row()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .min_w(0.0)
            .child(master_pane)
            .child(detail_pane),
    )
}

fn detail_view(s: &Beans, p: &Palette, txn: &Transaction, sel_idx: usize, total: usize) -> El {
    let synced = s.triage.loaded_entry_order == Some(txn.entry_order);
    let rel_file = display_rel_path(&s.data.root, &txn.span.file);
    let source_ref = format!("{rel_file}:{}", txn.span.line);

    let (new_narration, replacements) = field_changes(txn, &s.triage);
    let has_field_edits = new_narration.is_some() || !replacements.is_empty();

    let preview_result = if has_field_edits {
        preview_patch_transaction_fields(
            &txn.span,
            Some('*'),
            new_narration.as_deref(),
            &replacements,
        )
    } else {
        preview_patch_transaction_flag(&txn.span, '*')
    };

    let (diff_text, preview_error) = match preview_result {
        Ok(preview) => (preview.unified_diff, None),
        Err(err) => (String::new(), Some(err.to_string())),
    };

    let heading =
        txn.payee
            .as_deref()
            .filter(|v| !v.is_empty())
            .unwrap_or(if txn.narration.is_empty() {
                "Flagged Transaction"
            } else {
                &txn.narration
            });

    let open_path = txn.span.file.clone();
    let open_line = txn.span.line;

    // Header card
    let header_card = ui::card(p)
        .gap(8.0)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(ui::badge(
                    format!("Item {} of {}", sel_idx + 1, total),
                    p.accent,
                    p.tint,
                ))
                .child(ui::badge("Flagged !", p.amber, p.amber.alpha(0.15)))
                .child(ui::mono(txn.date.to_string(), 11.5, p.secondary))
                .child(spacer())
                .child(
                    ui::button(p, "triage-jump-journal", "Jump to Journal", false)
                        .on_press(jump_to_journal),
                )
                .child(
                    ui::button(p, "triage-open-editor", "Open in $EDITOR", false)
                        .gap(5.0)
                        .child(
                            icon(&icons::EXTERNAL, 12.0)
                                .color(p.secondary)
                                .a11y_hidden(),
                        )
                        .on_press(move |st: &mut Beans| {
                            if let Err(err) = inspector::open_in_editor(&open_path, open_line) {
                                st.toast(format!("Could not open editor: {err}"));
                            }
                        }),
                ),
        )
        .child(
            row()
                .w_full()
                .gap(10.0)
                .center_y()
                .child(
                    ui::strong(heading, 20.0, p.ink)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                )
                .child(ui::mono(source_ref, 11.0, p.muted)),
        );

    // Inline editing card
    let mut edit_card = ui::card(p).gap(12.0).child(
        row()
            .w_full()
            .center_y()
            .child(ui::strong("Inline Categorization", 13.0, p.ink))
            .child(spacer())
            .children(has_field_edits.then(|| {
                ui::button(p, "triage-reset", "Reset Edits", false)
                    .h(26.0)
                    .px(8.0)
                    .on_press(|st: &mut Beans| {
                        st.triage.loaded_entry_order = None;
                        sync(st);
                    })
            })),
    );

    if synced {
        edit_card = edit_card.child(
            col()
                .w_full()
                .gap(4.0)
                .child(ui::label("Narration", 11.0, p.secondary))
                .child(
                    ui::field(
                        p,
                        "triage-narration",
                        &s.triage.narration_edit,
                        "Transaction narration",
                    )
                    .label("Transaction narration")
                    .w_full()
                    .on_edit(|st: &mut Beans| &mut st.triage.narration_edit),
                ),
        );

        let mut postings_col =
            col()
                .w_full()
                .gap(6.0)
                .child(ui::label("Posting Accounts", 11.0, p.secondary));

        let mut focused_posting: Option<usize> = None;
        for (edit_pos, (post_idx, edit)) in s.triage.posting_edits.iter().enumerate() {
            if edit.focused {
                focused_posting = Some(edit_pos);
            }
            let amt_str = txn
                .postings
                .get(*post_idx)
                .and_then(|post| post.units.as_ref())
                .map(fmt_exact_amount)
                .unwrap_or_else(|| "(interpolated)".to_owned());
            let key: &'static str = match edit_pos {
                0 => "triage-post-0",
                1 => "triage-post-1",
                2 => "triage-post-2",
                3 => "triage-post-3",
                _ => "triage-post-n",
            };
            postings_col = postings_col.child(
                row()
                    .w_full()
                    .gap(10.0)
                    .center_y()
                    .child(
                        ui::field(p, key, edit, "Account")
                            .label(format!("Posting {} account", edit_pos + 1))
                            .grow(1.0)
                            .on_edit(move |st: &mut Beans| {
                                &mut st.triage.posting_edits[edit_pos].1
                            }),
                    )
                    .child(row().w(136.0).justify_end().child(ui::mono(
                        amt_str,
                        12.0,
                        p.secondary,
                    ))),
            );
        }

        // Learned payee suggestion pill + account autocomplete suggestions
        let mut suggestions: Vec<(String, bool)> = Vec::new();
        if let Some(payee) = txn.payee.as_deref() {
            let norm = payee
                .to_lowercase()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            if let Some(learned) = s.triage.learned_payees.get(&norm) {
                suggestions.push((learned.clone(), true));
            }
        }
        if let Some(edit_pos) = focused_posting {
            let query = s.triage.posting_edits[edit_pos]
                .1
                .text
                .trim()
                .to_lowercase();
            for acct in &s.triage.all_accounts {
                if suggestions.len() >= 6 {
                    break;
                }
                let low = acct.to_lowercase();
                if (query.is_empty() || (low.contains(&query) && low != query))
                    && !suggestions.iter().any(|(a, _)| a == acct)
                {
                    suggestions.push((acct.clone(), false));
                }
            }
        }

        if !suggestions.is_empty() {
            let default_pos = usize::from(s.triage.posting_edits.len() > 1);
            let target_pos = focused_posting.unwrap_or(default_pos);
            let mut sug_row = row().w_full().gap(5.0).flex_wrap().pt(2.0);
            for (i, (acct, is_learned)) in suggestions.into_iter().enumerate() {
                let pick = acct.clone();
                let label_text = if is_learned {
                    format!("Usual: {acct}")
                } else {
                    acct
                };
                sug_row = sug_row.child(
                    row()
                        .key(format!("triage-sug-{i}"))
                        .role("button")
                        .focusable(true)
                        .press_on_return()
                        .h(23.0)
                        .px(8.0)
                        .center_y()
                        .radius(4.0)
                        .fill(if is_learned { p.tint } else { p.surface2 })
                        .hover_fill(p.accent.alpha(0.22))
                        .border(
                            1.0,
                            if is_learned {
                                p.accent.alpha(0.4)
                            } else {
                                p.hairline
                            },
                        )
                        .cursor(Cursor::Pointer)
                        .on_press(move |st: &mut Beans| {
                            if let Some((_, edit)) = st.triage.posting_edits.get_mut(target_pos) {
                                *edit = TextEdit::new(&pick);
                            }
                        })
                        .child(ui::mono(
                            label_text,
                            10.5,
                            if is_learned { p.accent } else { p.secondary },
                        )),
                );
            }
            postings_col = postings_col.child(sug_row);
        }

        edit_card = edit_card.child(postings_col);
    } else {
        edit_card = edit_card
            .child(ui::button(p, "triage-sync-btn", "Load Editable Fields", false).on_press(sync));
    }

    // Live unified diff card
    let diff_card = ui::card(p)
        .gap(8.0)
        .child(
            row()
                .w_full()
                .center_y()
                .child(ui::strong("Live Unified .beancount Diff", 13.0, p.ink))
                .child(spacer())
                .child(ui::badge(
                    if has_field_edits {
                        "Flag + field patch"
                    } else {
                        "Exact byte flag patch (! -> *)"
                    },
                    p.blue,
                    p.blue.alpha(0.14),
                )),
        )
        .child(diff_box(
            p,
            &diff_text,
            preview_error.as_deref().unwrap_or("No changes to preview."),
        ));

    // Error banner
    let err_banner = s
        .triage
        .commit_error
        .as_ref()
        .or(preview_error.as_ref())
        .map(|err| {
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

    // Action bar
    let actions = row()
        .w_full()
        .gap(10.0)
        .center_y()
        .child(
            ui::button(p, "triage-approve", "Approve (*)", !has_field_edits)
                .h(34.0)
                .px(14.0)
                .child(ui::kbd(p, "a"))
                .on_press(approve_flag_only),
        )
        .child(
            ui::primary_button(
                p,
                "triage-save-approve",
                if has_field_edits {
                    "Save Edit & Approve (*)"
                } else {
                    "Approve & Next"
                },
            )
            .h(34.0)
            .px(16.0)
            .on_press(save_edit_and_approve),
        )
        .child(spacer())
        .child(ui::button(p, "triage-prev", "Prev", false).on_press(|st: &mut Beans| step(st, -1)))
        .child(ui::button(p, "triage-next", "Next", false).on_press(|st: &mut Beans| step(st, 1)));

    let detail_body = col()
        .w_full()
        .min_w(0.0)
        .padding(18.0)
        .gap(14.0)
        .child(header_card)
        .child(edit_card)
        .children(err_banner)
        .child(diff_card)
        .child(actions);

    col()
        .grow(1.0)
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .child(ui::scroll(p, "triage-detail-scroll", detail_body))
}
