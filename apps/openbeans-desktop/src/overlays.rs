//! Global `Cmd+K` financial omnibox and floating toast overlay.

use std::cell::RefCell;

use openbeans_core::model::{Amount, Entry};
use openbeans_store::{JournalFilter, JournalRow, OmniboxHit};
use rune::{
    Color, Cursor, El, Icon, Key, KeyEvent, LiveRegion, Mods, TextEdit, TextStyle, Transition, Tx,
    col, el, icon, row, spacer, text, text_input,
};

use crate::icons;
use crate::state::{Beans, Period, Workspace};
use crate::theme::Palette;
use crate::ui;

const PALETTE_KEY: &str = "palette-dialog";
const SEARCH_KEY: &str = "palette-search";
const LISTBOX_KEY: &str = "palette-options";
const LIST_KEY: &str = "palette-list-scroll";

const PANEL_MAX_W: f32 = 620.0;
const PANEL_MARGIN_X: f32 = 16.0;
const PANEL_BOTTOM_GAP: f32 = 28.0;
const PANEL_MAX_H: f32 = 560.0;
const INPUT_H: f32 = 54.0;
const FOOTER_H: f32 = 34.0;
const GROUP_H: f32 = 26.0;
const GROUP_SPLIT_H: f32 = 9.0;
const ROW_H_TXN: f32 = 46.0;
const ROW_H_QUERY: f32 = 42.0;
const ROW_H_STD: f32 = 36.0;
const EMPTY_H: f32 = 72.0;
const LIST_PAD: f32 = 6.0;

const OMNIBOX_LIMIT: usize = 48;
const MAX_TXNS: usize = 8;
const MAX_ACCOUNTS: usize = 6;
const MAX_PAYEES: usize = 5;
const MAX_QUERIES: usize = 5;
const MAX_TAGS: usize = 5;
const DEFAULT_SAVED_QUERIES: usize = 4;

const INPUT_STYLE: TextStyle = TextStyle::new(14.5, 400.0)
    .lh(22.0)
    .features("\"tnum\", \"lnum\"");
const GROUP_STYLE: TextStyle = TextStyle::new(10.5, 600.0)
    .lh(14.0)
    .tracking(0.6)
    .features("\"tnum\", \"lnum\"");

/// Persistent UI state for the global `Cmd+K` financial omnibox.
#[derive(Default)]
pub struct PaletteUi {
    pub open: bool,
    pub edit: TextEdit,
    selected: usize,
    restore_focus: Option<String>,
    enter_activated: bool,
    cache: RefCell<SearchCache>,
}

impl PaletteUi {
    /// Opens the omnibox seeded with `query` and pre-warmed all-history store hits (for scenes/tests).
    pub fn seed(s: &mut Beans, query: &str) {
        s.palette.open = true;
        s.palette.edit = TextEdit::new(query);
        s.palette.edit.focused = true;
        s.palette.selected = 0;
        s.palette.restore_focus = None;
        s.palette.enter_activated = false;
        s.palette.cache.borrow_mut().invalidate_query();
        ensure_cache(s);
    }
}

/// Scene preset entry point: opens the omnibox with a live query and populated results.
pub fn scene(s: &mut Beans, query: &str) {
    PaletteUi::seed(s, query);
}

/// Opens the omnibox with an empty query and focuses the search field.
pub fn show(s: &mut Beans, tx: &mut Tx) {
    let prev = tx
        .focused()
        .filter(|key| *key != SEARCH_KEY && *key != PALETTE_KEY)
        .map(str::to_owned);
    s.palette.restore_focus = prev;
    s.palette.open = true;
    s.palette.edit = TextEdit::new("");
    s.palette.edit.focused = true;
    s.palette.selected = 0;
    s.palette.enter_activated = false;
    s.palette.cache.borrow_mut().invalidate_query();
    ensure_cache(s);
    tx.focus(SEARCH_KEY, false);
    tx.scroll_to_instant(LIST_KEY, 0.0, 0.0);
    tx.instant();
}

/// Closes the omnibox and restores focus to the prior control.
pub fn close(s: &mut Beans, tx: &mut Tx) {
    s.palette.open = false;
    s.palette.edit.focused = false;
    s.palette.selected = 0;
    s.palette.cache.borrow_mut().invalidate_query();
    if let Some(prev) = s.palette.restore_focus.take() {
        tx.return_focus(prev, true);
    }
    tx.instant();
}

/// Handles keyboard navigation and activation while the omnibox is open.
pub fn key(s: &mut Beans, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if !s.palette.open {
        if ev.key == Key::Enter && s.palette.enter_activated {
            if tx.key_repeat() {
                return true;
            }
            s.palette.enter_activated = false;
        }
        return false;
    }
    if s.palette.edit.is_composing() {
        return false;
    }
    let bare = ev.mods == Mods::default();
    let shift_only =
        ev.mods.shift && !ev.mods.cmd && !ev.mods.alt && !ev.mods.ctrl && !ev.mods.logo;
    match ev.key {
        Key::Down if bare => move_selection(s, tx, 1),
        Key::Up if bare => move_selection(s, tx, -1),
        Key::Tab if bare => move_selection(s, tx, 1),
        Key::Tab if shift_only => move_selection(s, tx, -1),
        Key::PageDown if bare => move_selection(s, tx, 6),
        Key::PageUp if bare => move_selection(s, tx, -6),
        Key::Enter if bare => {
            if !tx.key_repeat() {
                let index = s.palette.selected;
                s.palette.enter_activated = activate(s, tx, index, None);
            }
            true
        }
        Key::Escape if bare => {
            close(s, tx);
            true
        }
        _ => false,
    }
}

/// Renders the `Cmd+K` modal scrim and floating panel when open.
pub fn view(s: &Beans, p: &Palette, width: f32, height: f32) -> Vec<El> {
    if !s.palette.open {
        return Vec::new();
    }
    ensure_cache(s);
    let cache = s.palette.cache.borrow();
    let query = s.palette.edit.text.trim();
    let rows = build_rows(s, &cache, query);
    let selected = s.palette.selected.min(rows.len().saturating_sub(1));

    let panel_w = PANEL_MAX_W.min((width - 2.0 * PANEL_MARGIN_X).max(320.0));
    let x = ((width - panel_w) * 0.5).floor().max(PANEL_MARGIN_X);
    let top_y = (0.11 * height).floor().clamp(40.0, 96.0);
    let max_h = (height - top_y - PANEL_BOTTOM_GAP).clamp(240.0, PANEL_MAX_H);
    let max_list_h = (max_h - INPUT_H - FOOTER_H - 2.0).max(120.0);

    let mut group_counts = [0usize; 7];
    for item in &rows {
        group_counts[item.group().idx()] += 1;
    }

    let mut list = col()
        .key(LISTBOX_KEY)
        .role("listbox")
        .label_static("Omnibox results")
        .w_full()
        .min_w(0.0)
        .padding(LIST_PAD);

    let mut list_height = 2.0 * LIST_PAD;
    if rows.is_empty() {
        list_height += EMPTY_H;
        list = list.child(empty_state(p, query));
    } else {
        let mut last_group: Option<Group> = None;
        let mut shown_all_time_note = false;
        for (index, item) in rows.iter().enumerate() {
            let group = item.group();
            if last_group != Some(group) {
                if last_group.is_some() {
                    list_height += GROUP_SPLIT_H;
                    list = list.child(ui::divider(p).my(4.0).a11y_hidden());
                }
                let show_scope =
                    !shown_all_time_note && group.is_ledger_hit() && s.period != Period::All;
                if show_scope {
                    shown_all_time_note = true;
                }
                list_height += GROUP_H;
                list = list.child(group_header(
                    p,
                    group,
                    group_counts[group.idx()],
                    show_scope,
                ));
                last_group = Some(group);
            }
            list_height += item.height();
            list = list.child(render_row(s, p, item, index, index == selected));
        }
    }

    let viewport_h = list_height.min(max_list_h);

    let mut input = text_input(&s.palette.edit, INPUT_STYLE)
        .key(SEARCH_KEY)
        .label_static("Search transactions, accounts, queries, tags, or commands")
        .controls(LISTBOX_KEY)
        .single_line()
        .autofocus()
        .w_full()
        .min_w(0.0)
        .color(p.ink)
        .placeholder(
            "Search all history: payees, accounts, #tags, >500, or commands...",
            p.muted,
        )
        .caret(p.accent, p.selection())
        .selection_style(p.selection_style())
        .on_edit(|st: &mut Beans| &mut st.palette.edit)
        .on_input_change(on_input_change)
        .on_input_key(key);
    if let Some(active) = rows.get(selected) {
        input = input.active_descendant(active.key());
    }

    let status_pill = if query.is_empty() {
        ui::badge("All history", p.accent, p.tint)
    } else {
        let hit_label = if rows.len() == 1 {
            format!("1 hit · {}", format_latency(cache.elapsed_us))
        } else {
            format!(
                "{} hits · {}",
                ui::count(rows.len()),
                format_latency(cache.elapsed_us)
            )
        };
        el().px(7.0)
            .py(2.0)
            .radius(5.0)
            .fill(p.surface2)
            .border(1.0, p.hairline)
            .child(ui::mono(hit_label, 11.0, p.secondary).nowrap())
    };

    let esc_btn = row()
        .key("palette-esc-btn")
        .role("button")
        .label_static("Close omnibox")
        .px(7.0)
        .py(3.0)
        .radius(5.0)
        .center_y()
        .fill(p.surface2)
        .hover_fill(p.hover())
        .press_fill(p.pressed())
        .border(1.0, p.hairline)
        .cursor(Cursor::Pointer)
        .on_press_tx(close)
        .child(ui::mono("Esc", 11.0, p.muted).nowrap());

    let header = row()
        .w_full()
        .h(INPUT_H)
        .min_h(INPUT_H)
        .px(16.0)
        .gap(10.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], p.hairline)
        .child(
            icon(&icons::SEARCH, 16.0)
                .color(if query.is_empty() {
                    p.secondary
                } else {
                    p.accent
                })
                .a11y_hidden(),
        )
        .child(el().grow(1.0).min_w(0.0).child(input))
        .child(status_pill)
        .child(esc_btn);

    let action_hint = rows
        .get(selected)
        .map_or("Type to search all ledger history", PaletteRow::action_hint);

    let footer = row()
        .w_full()
        .h(FOOTER_H)
        .min_h(FOOTER_H)
        .px(14.0)
        .gap(12.0)
        .center_y()
        .fill(p.surface2)
        .border_sides([1.0, 0.0, 0.0, 0.0], p.hairline)
        .child(footer_hint(p, "↑↓", "Navigate"))
        .child(footer_hint(p, "↵", "Open"))
        .child(footer_hint(p, "Esc", "Close"))
        .child(spacer())
        .child(
            ui::label(action_hint, 11.0, p.secondary)
                .nowrap()
                .truncate(),
        );

    let panel = col()
        .key(PALETTE_KEY)
        .role("dialog")
        .label_static("Financial Omnibox")
        .absolute(x, top_y)
        .w(panel_w)
        .max_h(max_h)
        .radius(12.0)
        .fill(p.surface)
        .border(1.0, p.edge)
        .box_shadow(p.shadow_modal())
        .transition(Transition::none())
        .instant_changes()
        .preserve_focus_on_press(true)
        .modal_tx(true, close)
        .child(header)
        .child(
            ui::scroll(p, LIST_KEY, list)
                .min_h(viewport_h)
                .h(viewport_h),
        )
        .child(footer);

    let scrim = el()
        .key("palette-scrim")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .fill(p.scrim())
        .a11y_hidden()
        .transition(Transition::none());

    vec![scrim, panel]
}

/// Renders a bottom-right status toast when `Beans` has an active toast message.
pub fn toast_view(s: &Beans, p: &Palette, width: f32, _height: f32) -> Option<El> {
    let msg = s.toast_message()?.trim();
    if msg.is_empty() {
        return None;
    }
    let inset = 20.0;
    let max_w = 360.0_f32.min((width - 2.0 * inset).max(200.0));
    Some(
        ui::toast(p, msg)
            .key("openbeans-toast")
            .role("status")
            .live_region(LiveRegion::Polite)
            .w(max_w)
            .pin(None, None, Some(inset), Some(inset))
            .transition(Transition::none()),
    )
}

// ---------------------------------------------------------------------------------------------
// Search cache & hit model

#[derive(Clone)]
struct TxnHit {
    row: JournalRow,
    posting: Option<(String, Amount)>,
}

#[derive(Clone)]
struct SavedQueryHit {
    name: String,
    query_string: String,
}

#[derive(Default)]
struct SearchCache {
    valid: bool,
    revision: u64,
    query: String,
    elapsed_us: u64,
    transactions: Vec<TxnHit>,
    accounts: Vec<String>,
    payees: Vec<String>,
    queries: Vec<SavedQueryHit>,
    tags: Vec<String>,
    queries_revision: u64,
    queries_loaded: bool,
    all_saved_queries: Vec<SavedQueryHit>,
}

impl SearchCache {
    fn invalidate_query(&mut self) {
        self.valid = false;
        self.query.clear();
        self.elapsed_us = 0;
        self.transactions.clear();
        self.accounts.clear();
        self.payees.clear();
        self.queries.clear();
        self.tags.clear();
    }
}

fn ensure_cache(s: &Beans) {
    let q = s.palette.edit.text.trim();
    let revision = s.data.revision;
    let mut cache = s.palette.cache.borrow_mut();

    if !cache.queries_loaded || cache.queries_revision != revision {
        cache.all_saved_queries.clear();
        for entry in &s.data.ledger.entries {
            if let Entry::Query(query_entry) = entry {
                cache.all_saved_queries.push(SavedQueryHit {
                    name: query_entry.name.clone(),
                    query_string: query_entry.query_string.clone(),
                });
            }
        }
        cache.queries_revision = revision;
        cache.queries_loaded = true;
    }

    if cache.valid && cache.revision == revision && cache.query == q {
        return;
    }

    cache.invalidate_query();
    cache.valid = true;
    cache.revision = revision;
    cache.query.push_str(q);

    if q.is_empty() {
        cache.queries = cache
            .all_saved_queries
            .iter()
            .take(DEFAULT_SAVED_QUERIES)
            .cloned()
            .collect();
        return;
    }

    let Ok(result) = s.data.store.omnibox_search(q, OMNIBOX_LIMIT) else {
        return;
    };
    cache.elapsed_us = result.elapsed_us;

    let mut raw_txns = Vec::with_capacity(MAX_TXNS);
    for hit in result.hits {
        match hit {
            OmniboxHit::Transaction(row) => {
                if raw_txns.len() < MAX_TXNS {
                    raw_txns.push(row);
                }
            }
            OmniboxHit::Account(account) => {
                if cache.accounts.len() < MAX_ACCOUNTS && !cache.accounts.contains(&account) {
                    cache.accounts.push(account);
                }
            }
            OmniboxHit::Payee(payee) => {
                if cache.payees.len() < MAX_PAYEES && !cache.payees.contains(&payee) {
                    cache.payees.push(payee);
                }
            }
            OmniboxHit::SavedQuery { name, query_string } => {
                if cache.queries.len() < MAX_QUERIES
                    && !cache.queries.iter().any(|existing| existing.name == name)
                {
                    cache.queries.push(SavedQueryHit { name, query_string });
                }
            }
            OmniboxHit::Tag(tag) => {
                if cache.tags.len() < MAX_TAGS && !cache.tags.contains(&tag) {
                    cache.tags.push(tag);
                }
            }
        }
    }

    // Match saved queries against BQL body as well as name (usually <= 10 directives).
    if cache.queries.len() < MAX_QUERIES {
        let needle = q.to_lowercase();
        let extra: Vec<SavedQueryHit> = cache
            .all_saved_queries
            .iter()
            .filter(|saved| {
                !cache
                    .queries
                    .iter()
                    .any(|existing| existing.name == saved.name)
                    && (saved.name.to_lowercase().contains(&needle)
                        || saved.query_string.to_lowercase().contains(&needle))
            })
            .take(MAX_QUERIES - cache.queries.len())
            .cloned()
            .collect();
        cache.queries.extend(extra);
    }

    if !raw_txns.is_empty() {
        let ids: Vec<i64> = raw_txns.iter().map(|row| row.id).collect();
        match s
            .data
            .store
            .journal_display_rows(&ids, &JournalFilter::default())
        {
            Ok(enriched) => {
                cache.elapsed_us = cache.elapsed_us.saturating_add(enriched.elapsed_us);
                cache.transactions = enriched
                    .value
                    .into_iter()
                    .map(|item| TxnHit {
                        row: item.transaction,
                        posting: item.posting,
                    })
                    .collect();
            }
            Err(_) => {
                cache.transactions = raw_txns
                    .into_iter()
                    .map(|row| TxnHit { row, posting: None })
                    .collect();
            }
        }
    }
}

fn on_input_change(s: &mut Beans, tx: &mut Tx) {
    s.palette.selected = 0;
    ensure_cache(s);
    tx.scroll_to_instant(LIST_KEY, 0.0, 0.0);
}

fn move_selection(s: &mut Beans, tx: &mut Tx, delta: isize) -> bool {
    ensure_cache(s);
    let (len, key) = {
        let cache = s.palette.cache.borrow();
        let rows = build_rows(s, &cache, s.palette.edit.text.trim());
        let len = rows.len();
        if len == 0 {
            (0, None)
        } else {
            let end = len - 1;
            let cur = s.palette.selected.min(end);
            let next = if delta >= 0 {
                cur.saturating_add(delta as usize).min(end)
            } else {
                cur.saturating_sub(delta.unsigned_abs())
            };
            s.palette.selected = next;
            (len, rows.get(next).map(PaletteRow::key))
        }
    };
    if len > 0
        && let Some(row_key) = key
    {
        tx.scroll_into_view_in(LIST_KEY, row_key);
    }
    true
}

// ---------------------------------------------------------------------------------------------
// Command registry & split categorized rows

#[derive(Clone, Copy, PartialEq, Eq)]
enum Group {
    Transactions,
    Accounts,
    Payees,
    SavedQueries,
    Tags,
    Navigation,
    Commands,
}

impl Group {
    const fn idx(self) -> usize {
        match self {
            Self::Transactions => 0,
            Self::Accounts => 1,
            Self::Payees => 2,
            Self::SavedQueries => 3,
            Self::Tags => 4,
            Self::Navigation => 5,
            Self::Commands => 6,
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Transactions => "TRANSACTIONS",
            Self::Accounts => "ACCOUNTS",
            Self::Payees => "PAYEES",
            Self::SavedQueries => "SAVED QUERIES",
            Self::Tags => "TAGS",
            Self::Navigation => "WORKSPACES",
            Self::Commands => "COMMANDS",
        }
    }

    const fn is_ledger_hit(self) -> bool {
        matches!(
            self,
            Self::Transactions | Self::Accounts | Self::Payees | Self::SavedQueries | Self::Tags
        )
    }
}

#[derive(Clone, Copy)]
enum CmdAction {
    Go(Workspace),
    SwitchTheme,
    OpenFile,
    ToggleInspector,
    SetPeriod(Period),
}

struct CommandSpec {
    id: &'static str,
    group: Group,
    title: &'static str,
    subtitle: &'static str,
    shortcut: Option<&'static str>,
    aliases: &'static [&'static str],
    default_visible: bool,
    action: CmdAction,
}

const COMMANDS: &[CommandSpec] = &[
    CommandSpec {
        id: "go-overview",
        group: Group::Navigation,
        title: "Go to Overview",
        subtitle: "Net worth, monthly cashflow, and expense breakdown",
        shortcut: Some("1"),
        aliases: &[
            "overview",
            "dashboard",
            "home",
            "net worth",
            "kpi",
            "summary",
        ],
        default_visible: true,
        action: CmdAction::Go(Workspace::Overview),
    },
    CommandSpec {
        id: "go-journal",
        group: Group::Navigation,
        title: "Go to Journal",
        subtitle: "Virtualized transaction ledger with FTS5 search",
        shortcut: Some("2"),
        aliases: &["journal", "transactions", "txns", "register", "entries"],
        default_visible: true,
        action: CmdAction::Go(Workspace::Journal),
    },
    CommandSpec {
        id: "go-accounts",
        group: Group::Navigation,
        title: "Go to Accounts",
        subtitle: "Balance sheet, income statement, and trial balance tree",
        shortcut: Some("3"),
        aliases: &[
            "accounts",
            "balance sheet",
            "income statement",
            "trial balance",
            "tree",
        ],
        default_visible: true,
        action: CmdAction::Go(Workspace::Accounts),
    },
    CommandSpec {
        id: "go-holdings",
        group: Group::Navigation,
        title: "Go to Holdings & Prices",
        subtitle: "Cost lots, unrealized P&L, and commodity price history",
        shortcut: Some("4"),
        aliases: &[
            "holdings",
            "prices",
            "portfolio",
            "lots",
            "investments",
            "cost basis",
        ],
        default_visible: true,
        action: CmdAction::Go(Workspace::Holdings),
    },
    CommandSpec {
        id: "go-queries",
        group: Group::Navigation,
        title: "Go to Queries",
        subtitle: "Run saved directives and native BQL console",
        shortcut: Some("5"),
        aliases: &["queries", "bql", "sql", "reports", "saved queries"],
        default_visible: true,
        action: CmdAction::Go(Workspace::Queries),
    },
    CommandSpec {
        id: "go-ledger",
        group: Group::Navigation,
        title: "Go to Ledger & Stats",
        subtitle: "Entries per type, budgets, balance assertions, and source files",
        shortcut: Some("6"),
        aliases: &[
            "ledger",
            "stats",
            "diagnostics",
            "budgets",
            "assertions",
            "notes",
            "files",
        ],
        default_visible: true,
        action: CmdAction::Go(Workspace::Ledger),
    },
    CommandSpec {
        id: "toggle-theme",
        group: Group::Commands,
        title: "Toggle Dark/Light Theme",
        subtitle: "Switch between Espresso Obsidian and Archival Paper",
        shortcut: Some(crate::shell::THEME_CHORD),
        aliases: &[
            "theme",
            "dark",
            "light",
            "mode",
            "appearance",
            "paper",
            "obsidian",
            "espresso",
        ],
        default_visible: true,
        action: CmdAction::SwitchTheme,
    },
    CommandSpec {
        id: "open-file",
        group: Group::Commands,
        title: "Open .beancount File",
        subtitle: "Choose a local Beancount ledger from disk",
        shortcut: Some(crate::shell::OPEN_CHORD),
        aliases: &[
            "open",
            "file",
            "beancount",
            "bean",
            "load",
            "import",
            "browse",
        ],
        default_visible: true,
        action: CmdAction::OpenFile,
    },
    CommandSpec {
        id: "toggle-inspector",
        group: Group::Commands,
        title: "Toggle Transaction Inspector",
        subtitle: "Show or hide the right-hand posting and source drawer",
        shortcut: Some(crate::shell::INSPECTOR_CHORD),
        aliases: &["inspector", "drawer", "detail", "source", "sidebar"],
        default_visible: true,
        action: CmdAction::ToggleInspector,
    },
    CommandSpec {
        id: "period-all",
        group: Group::Commands,
        title: "Switch Time Window: All Time",
        subtitle: "Show complete multi-year ledger history",
        shortcut: None,
        aliases: &[
            "all time",
            "all",
            "window",
            "period",
            "full history",
            "everything",
        ],
        default_visible: true,
        action: CmdAction::SetPeriod(Period::All),
    },
    CommandSpec {
        id: "period-ytd",
        group: Group::Commands,
        title: "Switch Time Window: YTD",
        subtitle: "Filter workspaces to year-to-date",
        shortcut: None,
        aliases: &["ytd", "year to date", "this year", "window", "period"],
        default_visible: false,
        action: CmdAction::SetPeriod(Period::Ytd),
    },
    CommandSpec {
        id: "period-1y",
        group: Group::Commands,
        title: "Switch Time Window: 1Y",
        subtitle: "Filter workspaces to trailing 12 months",
        shortcut: None,
        aliases: &["1y", "1 year", "one year", "last year", "window", "period"],
        default_visible: false,
        action: CmdAction::SetPeriod(Period::Year),
    },
    CommandSpec {
        id: "period-3y",
        group: Group::Commands,
        title: "Switch Time Window: 3Y",
        subtitle: "Filter workspaces to trailing 3 years",
        shortcut: None,
        aliases: &["3y", "3 years", "three years", "window", "period"],
        default_visible: false,
        action: CmdAction::SetPeriod(Period::Three),
    },
    CommandSpec {
        id: "period-5y",
        group: Group::Commands,
        title: "Switch Time Window: 5Y",
        subtitle: "Filter workspaces to trailing 5 years",
        shortcut: None,
        aliases: &["5y", "5 years", "five years", "window", "period"],
        default_visible: false,
        action: CmdAction::SetPeriod(Period::Five),
    },
    CommandSpec {
        id: "period-10y",
        group: Group::Commands,
        title: "Switch Time Window: 10Y",
        subtitle: "Filter workspaces to trailing 10 years",
        shortcut: None,
        aliases: &["10y", "10 years", "ten years", "window", "period"],
        default_visible: false,
        action: CmdAction::SetPeriod(Period::Ten),
    },
];

enum PaletteRow<'a> {
    Transaction(&'a TxnHit),
    Account(&'a str),
    Payee(&'a str),
    SavedQuery(&'a SavedQueryHit),
    Tag(&'a str),
    Command(&'static CommandSpec),
}

impl PaletteRow<'_> {
    fn key(&self) -> String {
        match self {
            Self::Transaction(hit) => format!("pal-txn-{}", hit.row.id),
            Self::Account(acc) => format!("pal-acc-{acc}"),
            Self::Payee(payee) => format!("pal-payee-{payee}"),
            Self::SavedQuery(q) => format!("pal-query-{}", q.name),
            Self::Tag(tag) => format!("pal-tag-{tag}"),
            Self::Command(cmd) => format!("pal-cmd-{}", cmd.id),
        }
    }

    const fn group(&self) -> Group {
        match self {
            Self::Transaction(_) => Group::Transactions,
            Self::Account(_) => Group::Accounts,
            Self::Payee(_) => Group::Payees,
            Self::SavedQuery(_) => Group::SavedQueries,
            Self::Tag(_) => Group::Tags,
            Self::Command(cmd) => cmd.group,
        }
    }

    const fn height(&self) -> f32 {
        match self {
            Self::Transaction(_) => ROW_H_TXN,
            Self::SavedQuery(_) => ROW_H_QUERY,
            Self::Account(_) | Self::Payee(_) | Self::Tag(_) | Self::Command(_) => ROW_H_STD,
        }
    }

    const fn action_hint(&self) -> &'static str {
        match self {
            Self::Transaction(_) => "Open in Journal + Inspector",
            Self::Account(_) => "Filter all-time Journal by account",
            Self::Payee(_) => "Filter all-time Journal by payee",
            Self::SavedQuery(_) => "Execute saved BQL query",
            Self::Tag(_) => "Filter all-time Journal by #tag",
            Self::Command(cmd) => match cmd.action {
                CmdAction::Go(_) => "Switch workspace",
                CmdAction::SwitchTheme => "Toggle theme",
                CmdAction::OpenFile => "Open file dialog",
                CmdAction::ToggleInspector => "Toggle inspector",
                CmdAction::SetPeriod(_) => "Update global time window",
            },
        }
    }
}

fn match_rank(term: &str, needle: &str) -> Option<u8> {
    let lower = term.to_lowercase();
    if lower == needle {
        Some(0)
    } else if lower.starts_with(needle) {
        Some(1)
    } else if lower.contains(needle) {
        Some(2)
    } else {
        None
    }
}

fn ranked_commands(query: &str) -> (Vec<&'static CommandSpec>, Option<u8>) {
    let q = query.trim();
    if q.is_empty() {
        return (
            COMMANDS.iter().filter(|cmd| cmd.default_visible).collect(),
            None,
        );
    }
    let needle = q.to_lowercase();
    let tokens: Vec<&str> = needle.split_whitespace().collect();
    let mut matched: Vec<(u8, &'static CommandSpec)> = Vec::new();
    for cmd in COMMANDS {
        let mut best = match_rank(cmd.title, &needle)
            .into_iter()
            .chain(match_rank(cmd.subtitle, &needle))
            .chain(
                cmd.aliases
                    .iter()
                    .filter_map(|alias| match_rank(alias, &needle)),
            )
            .min();
        if best.is_none() && tokens.len() > 1 {
            let haystack = format!(
                "{} {} {}",
                cmd.title.to_lowercase(),
                cmd.subtitle.to_lowercase(),
                cmd.aliases.join(" ")
            );
            if tokens.iter().all(|tok| haystack.contains(tok)) {
                best = Some(2);
            }
        }
        if let Some(rank) = best {
            matched.push((rank, cmd));
        }
    }
    matched.sort_by_key(|(rank, _)| *rank);
    let top_rank = matched.first().map(|(rank, _)| *rank);
    (matched.into_iter().map(|(_, cmd)| cmd).collect(), top_rank)
}

fn build_rows<'a>(_s: &Beans, cache: &'a SearchCache, query: &str) -> Vec<PaletteRow<'a>> {
    let mut rows = Vec::new();
    if query.is_empty() {
        let (cmds, _) = ranked_commands("");
        for cmd in cmds
            .iter()
            .copied()
            .filter(|c| c.group == Group::Navigation)
        {
            rows.push(PaletteRow::Command(cmd));
        }
        for cmd in cmds.iter().copied().filter(|c| c.group == Group::Commands) {
            rows.push(PaletteRow::Command(cmd));
        }
        for saved in &cache.queries {
            rows.push(PaletteRow::SavedQuery(saved));
        }
        return rows;
    }

    let (cmds, best_cmd_rank) = ranked_commands(query);
    let commands_first = best_cmd_rank == Some(0);

    if commands_first {
        push_commands(&mut rows, &cmds);
    }
    for txn in &cache.transactions {
        rows.push(PaletteRow::Transaction(txn));
    }
    for account in &cache.accounts {
        rows.push(PaletteRow::Account(account));
    }
    for payee in &cache.payees {
        rows.push(PaletteRow::Payee(payee));
    }
    for saved in &cache.queries {
        rows.push(PaletteRow::SavedQuery(saved));
    }
    for tag in &cache.tags {
        rows.push(PaletteRow::Tag(tag));
    }
    if !commands_first {
        push_commands(&mut rows, &cmds);
    }
    rows
}

fn push_commands(rows: &mut Vec<PaletteRow<'_>>, cmds: &[&'static CommandSpec]) {
    for &cmd in cmds {
        if cmd.group == Group::Navigation {
            rows.push(PaletteRow::Command(cmd));
        }
    }
    for &cmd in cmds {
        if cmd.group == Group::Commands {
            rows.push(PaletteRow::Command(cmd));
        }
    }
}

enum OwnedPick {
    Transaction(i64),
    Account(String),
    Payee(String),
    SavedQuery(String),
    Tag(String),
    Command(CmdAction),
}

fn activate(s: &mut Beans, tx: &mut Tx, index: usize, expected_key: Option<&str>) -> bool {
    if !s.palette.open {
        return false;
    }
    ensure_cache(s);
    let pick = {
        let cache = s.palette.cache.borrow();
        let rows = build_rows(s, &cache, s.palette.edit.text.trim());
        let index = if expected_key.is_none() {
            index.min(rows.len().saturating_sub(1))
        } else {
            index
        };
        let Some(item) = rows.get(index) else {
            return false;
        };
        if expected_key.is_some_and(|key| item.key() != key) {
            return false;
        }
        match item {
            PaletteRow::Transaction(hit) => OwnedPick::Transaction(hit.row.id),
            PaletteRow::Account(acc) => OwnedPick::Account((*acc).to_owned()),
            PaletteRow::Payee(payee) => OwnedPick::Payee((*payee).to_owned()),
            PaletteRow::SavedQuery(q) => OwnedPick::SavedQuery(q.name.clone()),
            PaletteRow::Tag(tag) => OwnedPick::Tag((*tag).to_owned()),
            PaletteRow::Command(cmd) => OwnedPick::Command(cmd.action),
        }
    };

    // Navigation and file dialogs own the next focus target rather than returning focus.
    if !matches!(
        pick,
        OwnedPick::Command(
            CmdAction::SwitchTheme | CmdAction::ToggleInspector | CmdAction::SetPeriod(_)
        )
    ) {
        s.palette.restore_focus = None;
    }
    close(s, tx);

    match pick {
        OwnedPick::Transaction(id) => {
            s.journal_transaction(id);
        }
        OwnedPick::Account(account) => {
            s.set_period(Period::All);
            s.journal_account(account);
        }
        OwnedPick::Payee(payee) => {
            s.journal_payee(payee);
        }
        OwnedPick::SavedQuery(name) => {
            crate::views::queries::open(s, &name);
        }
        OwnedPick::Tag(tag) => {
            s.set_period(Period::All);
            s.journal_tag(tag);
        }
        OwnedPick::Command(CmdAction::Go(ws)) => {
            s.go(ws);
        }
        OwnedPick::Command(CmdAction::SwitchTheme) => {
            s.dark = !s.dark;
        }
        OwnedPick::Command(CmdAction::OpenFile) => {
            s.open_dialog(tx);
        }
        OwnedPick::Command(CmdAction::ToggleInspector) => {
            s.inspector_open = !s.inspector_open;
            tx.instant();
        }
        OwnedPick::Command(CmdAction::SetPeriod(period)) => {
            s.set_period(period);
        }
    }
    true
}

// ---------------------------------------------------------------------------------------------
// Row and chrome rendering

fn group_header(p: &Palette, group: Group, count: usize, show_scope: bool) -> El {
    let mut header = row()
        .w_full()
        .h(GROUP_H)
        .px(10.0)
        .gap(6.0)
        .center_y()
        .child(
            text(group.label())
                .font(GROUP_STYLE)
                .color(p.muted)
                .nowrap(),
        )
        .child(ui::mono(ui::count(count), 10.5, p.muted).nowrap())
        .child(spacer());
    if show_scope {
        header = header.child(ui::label("Searching all history", 10.5, p.muted).nowrap());
    }
    header
}

fn empty_state(p: &Palette, query: &str) -> El {
    col()
        .w_full()
        .h(EMPTY_H)
        .px(16.0)
        .gap(4.0)
        .center()
        .child(
            ui::strong(format!("No results for \"{query}\""), 13.0, p.secondary)
                .nowrap()
                .truncate(),
        )
        .child(
            ui::label(
                "Try a payee, account segment, #tag, saved query, or amount like >500.",
                11.5,
                p.muted,
            )
            .nowrap()
            .truncate(),
        )
}

fn render_row(s: &Beans, p: &Palette, item: &PaletteRow<'_>, index: usize, active: bool) -> El {
    let key = item.key();
    let click_key = key.clone();
    let label = row_a11y_label(s, item);

    let base = row()
        .key(key)
        .role("option")
        .w_full()
        .h(item.height())
        .px(10.0)
        .gap(10.0)
        .center_y()
        .radius(7.0)
        .label(label.clone())
        .help(label)
        .focusable(false)
        .focus_selected(active)
        .preserve_focus_on_press(true)
        .cursor(Cursor::Pointer)
        .fill(if active { p.tint } else { Color::TRANSPARENT })
        .hover_fill(if active { p.tint } else { p.hover() })
        .press_fill(p.pressed())
        .border(
            1.0,
            if active {
                p.accent.alpha(0.35)
            } else {
                Color::TRANSPARENT
            },
        )
        .on_press_tx(move |st: &mut Beans, tx| {
            activate(st, tx, index, Some(&click_key));
        });

    match item {
        PaletteRow::Transaction(hit) => render_txn_row(base, p, hit, active),
        PaletteRow::Account(account) => render_account_row(base, p, account, active),
        PaletteRow::Payee(payee) => render_payee_row(base, p, payee, active),
        PaletteRow::SavedQuery(saved) => render_query_row(base, p, saved, active),
        PaletteRow::Tag(tag) => render_tag_row(base, p, tag, active),
        PaletteRow::Command(cmd) => render_command_row(base, s, p, cmd, active),
    }
}

fn render_txn_row(base: El, p: &Palette, hit: &TxnHit, active: bool) -> El {
    let txn = &hit.row;
    let status_color = match txn.flag {
        '*' => p.green,
        '!' => p.amber,
        _ => p.muted,
    };
    let date_str = txn.date.format("%Y-%m-%d").to_string();
    let primary_title = match txn.payee.as_deref().filter(|v| !v.is_empty()) {
        Some(payee) if !txn.narration.is_empty() => format!("{payee} · {}", txn.narration),
        Some(payee) => payee.to_owned(),
        None if !txn.narration.is_empty() => txn.narration.clone(),
        None => "(Untitled transaction)".to_owned(),
    };
    let category_account = primary_category_account(txn, hit.posting.as_ref());
    let mut sub = row().w_full().min_w(0.0).gap(6.0).center_y();
    if let Some(acc) = category_account {
        sub = sub.child(ui::mono(acc, 11.0, p.muted).min_w(0.0).shrink().truncate());
    }
    if let Some(tag) = txn.tags.first() {
        sub = sub.child(
            el().px(5.0)
                .py(1.0)
                .radius(4.0)
                .fill(p.surface2)
                .child(ui::mono(format!("#{tag}"), 10.0, p.accent).nowrap()),
        );
    }

    let middle = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(1.0)
        .child(if active {
            ui::strong(primary_title, 13.0, p.ink)
                .min_w(0.0)
                .shrink()
                .truncate()
        } else {
            ui::label(primary_title, 13.0, p.ink)
                .min_w(0.0)
                .shrink()
                .truncate()
        })
        .child(sub);

    let mut el_row = base
        .child(ui::dot(status_color).a11y_hidden())
        .child(ui::mono(date_str, 11.5, p.secondary).w(76.0).nowrap())
        .child(middle);

    if let Some((_, amount)) = &hit.posting {
        let amt_color = if amount.number.mantissa() > 0 {
            p.green
        } else if amount.number.mantissa() < 0 {
            p.red
        } else {
            p.secondary
        };
        el_row = el_row.child(ui::mono(format_amount(amount), 12.0, amt_color).nowrap());
    }
    el_row
}

fn render_account_row(base: El, p: &Palette, account: &str, active: bool) -> El {
    let icon_color = account_accent(p, account);
    let text_el = if active {
        ui::strong(account, 12.5, p.ink)
    } else {
        ui::label(account, 12.5, p.ink)
    };
    base.child(icon(&icons::ACCOUNTS, 14.0).color(icon_color).a11y_hidden())
        .child(text_el.grow(1.0).min_w(0.0).shrink().truncate())
        .child(ui::label("Filter journal", 11.0, p.muted).nowrap())
}

fn render_payee_row(base: El, p: &Palette, payee: &str, active: bool) -> El {
    let text_el = if active {
        ui::strong(payee, 13.0, p.ink)
    } else {
        ui::label(payee, 13.0, p.ink)
    };
    base.child(
        icon(&icons::JOURNAL, 14.0)
            .color(if active { p.accent } else { p.secondary })
            .a11y_hidden(),
    )
    .child(text_el.grow(1.0).min_w(0.0).shrink().truncate())
    .child(ui::label("All transactions", 11.0, p.muted).nowrap())
}

fn render_query_row(base: El, p: &Palette, saved: &SavedQueryHit, active: bool) -> El {
    let title = if active {
        ui::strong(&saved.name, 13.0, p.ink)
    } else {
        ui::label(&saved.name, 13.0, p.ink)
    };
    let preview = compact_whitespace(&saved.query_string);
    base.child(icon(&icons::QUERIES, 14.0).color(p.amber).a11y_hidden())
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(title.min_w(0.0).shrink().truncate())
                .child(
                    ui::mono(preview, 11.0, p.muted)
                        .min_w(0.0)
                        .shrink()
                        .truncate(),
                ),
        )
        .child(
            el().px(6.0)
                .py(2.0)
                .radius(4.0)
                .fill(p.surface2)
                .border(1.0, p.hairline)
                .child(ui::mono("BQL", 10.5, p.accent).nowrap()),
        )
}

fn render_tag_row(base: El, p: &Palette, tag: &str, active: bool) -> El {
    let label = format!("#{tag}");
    let text_el = if active {
        ui::strong(label, 13.0, p.ink)
    } else {
        ui::label(label, 13.0, p.ink)
    };
    base.child(icon(&icons::TAG, 14.0).color(p.accent).a11y_hidden())
        .child(text_el.grow(1.0).min_w(0.0).shrink().truncate())
        .child(ui::label("Filter by tag", 11.0, p.muted).nowrap())
}

fn render_command_row(
    mut base: El,
    s: &Beans,
    p: &Palette,
    cmd: &'static CommandSpec,
    active: bool,
) -> El {
    let ic = command_icon(s, cmd.action);
    let title_str = command_title(s, cmd);
    let is_current = match cmd.action {
        CmdAction::Go(ws) => s.workspace == ws,
        CmdAction::SetPeriod(period) => s.period == period,
        _ => false,
    };

    let title_el = if active {
        ui::strong(title_str, 13.0, p.ink)
    } else {
        ui::label(title_str, 13.0, p.ink)
    };

    base = base
        .child(
            icon(ic, 14.0)
                .color(if active { p.accent } else { p.secondary })
                .a11y_hidden(),
        )
        .child(title_el.min_w(0.0).nowrap())
        .child(
            ui::label(cmd.subtitle, 11.5, p.muted)
                .grow(1.0)
                .min_w(0.0)
                .shrink()
                .truncate(),
        );

    if is_current {
        base = base.child(ui::badge("Active", p.accent, p.tint));
    }

    if let Some(shortcut) = cmd.shortcut {
        base = base
            .shortcut_hint(shortcut)
            .child(ui::kbd(p, shortcut).a11y_hidden());
    }
    base
}

fn footer_hint(p: &Palette, keys: &str, label: &str) -> El {
    row()
        .gap(5.0)
        .center_y()
        .child(ui::kbd(p, keys))
        .child(ui::label(label, 11.0, p.muted).nowrap())
}

// ---------------------------------------------------------------------------------------------
// Helpers

fn command_icon(s: &Beans, action: CmdAction) -> &'static Icon {
    match action {
        CmdAction::Go(ws) => icons::workspace(ws),
        CmdAction::SwitchTheme => {
            if s.dark {
                &icons::SUN
            } else {
                &icons::MOON
            }
        }
        CmdAction::OpenFile => &icons::FOLDER_OPEN,
        CmdAction::ToggleInspector => &icons::INSPECTOR,
        CmdAction::SetPeriod(_) => &icons::COMMAND,
    }
}

fn command_title(s: &Beans, cmd: &'static CommandSpec) -> &'static str {
    match cmd.action {
        CmdAction::SwitchTheme => {
            if s.dark {
                "Switch to Archival Paper Light"
            } else {
                "Switch to Espresso Obsidian Dark"
            }
        }
        _ => cmd.title,
    }
}

fn row_a11y_label(s: &Beans, item: &PaletteRow<'_>) -> String {
    match item {
        PaletteRow::Transaction(hit) => {
            let title = hit
                .row
                .payee
                .as_deref()
                .filter(|v| !v.is_empty())
                .unwrap_or(&hit.row.narration);
            match &hit.posting {
                Some((_, amt)) => format!(
                    "Transaction {}, {}, {}",
                    hit.row.date.format("%Y-%m-%d"),
                    title,
                    format_amount(amt)
                ),
                None => format!("Transaction {}, {}", hit.row.date.format("%Y-%m-%d"), title),
            }
        }
        PaletteRow::Account(acc) => format!("Account {acc}"),
        PaletteRow::Payee(payee) => format!("Payee {payee}"),
        PaletteRow::SavedQuery(q) => format!("Saved query {}", q.name),
        PaletteRow::Tag(tag) => format!("Tag #{tag}"),
        PaletteRow::Command(cmd) => format!("{}, {}", command_title(s, cmd), cmd.subtitle),
    }
}

fn primary_category_account<'a>(
    txn: &'a JournalRow,
    posting: Option<&'a (String, Amount)>,
) -> Option<&'a str> {
    txn.accounts
        .iter()
        .map(String::as_str)
        .find(|acc| {
            !acc.starts_with("Assets:")
                && !acc.starts_with("Liabilities:")
                && *acc != "Assets"
                && *acc != "Liabilities"
        })
        .or_else(|| posting.map(|(acc, _)| acc.as_str()))
        .or_else(|| txn.accounts.first().map(String::as_str))
}

fn account_accent(p: &Palette, account: &str) -> Color {
    if account.starts_with("Assets") {
        p.blue
    } else if account.starts_with("Income") {
        p.green
    } else if account.starts_with("Expenses") || account.starts_with("Liabilities") {
        p.red
    } else {
        p.secondary
    }
}

fn compact_whitespace(input: &str) -> String {
    let mut out = String::with_capacity(input.len().min(96));
    let mut prev_space = false;
    for ch in input.trim().chars() {
        if ch.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
        if out.len() >= 110 {
            out.push_str("...");
            break;
        }
    }
    out
}

fn format_latency(us: u64) -> String {
    if us < 1000 {
        format!("{us} us")
    } else {
        format!("{:.1} ms", us as f64 / 1000.0)
    }
}

fn format_amount(amount: &Amount) -> String {
    let number = crate::charts::fmt_decimal(amount.number, 2);
    let sign = if amount.number.mantissa() > 0 {
        "+"
    } else {
        ""
    };
    format!("{sign}{number} {}", amount.commodity)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_preserves_fractional_assets() {
        let amount = Amount {
            number: "0.00000001".parse().unwrap(),
            commodity: "VTSAX".into(),
        };
        assert_eq!(format_amount(&amount), "+0.00000001 VTSAX");
        let amount = Amount {
            number: "-12345.678999".parse().unwrap(),
            commodity: "USD".into(),
        };
        assert_eq!(format_amount(&amount), "−12,345.678999 USD");
    }
}
