use std::cell::RefCell;
use std::collections::{BTreeSet, VecDeque};
use std::rc::Rc;

use chrono::NaiveDate;
use openbeans_core::Decimal;
use openbeans_store::{
    AccountJournalTimeline, AccountTimelineItem, AccountTimelineTxn, BalanceCheckpoint, Balances,
    JournalDisplayRow, JournalFilter, Store,
};
use rune::{
    Color, Cursor, El, GrowthSpec, Key, KeyEvent, Mods, TextEdit, Tx, col, el, row, spacer,
};

use crate::charts::{
    account_flow_bars, account_sparkline, fmt_money, fmt_money_signed, fmt_money_value,
};
use crate::state::{Beans, Period};
use crate::theme::Palette;
use crate::ui::{badge, button, card, count, field, label, mono, scroll, strong};

const ROW_HEIGHT: f32 = 44.0;
const PAGE_SIZE: usize = 64;
const PAGE_LIMIT: usize = 6;
const SEARCH: &str = "journal-search";
const AMOUNT: &str = "journal-amount";
const ROWS: &str = "journal-rows";

#[derive(Clone, PartialEq, Eq)]
struct TimelineKey {
    revision: u64,
    account: String,
    from: NaiveDate,
    to: NaiveDate,
    currency: String,
}

#[derive(Default)]
struct TimelineCache {
    key: Option<TimelineKey>,
    version: u64,
    result: Option<Result<Rc<AccountJournalTimeline>, String>>,
}

#[derive(Default)]
pub struct JournalUi {
    pub filter: JournalFilter,
    search_edit: TextEdit,
    amount_edit: TextEdit,
    amount_error: Option<&'static str>,
    commodity_open: bool,
    pub mini_dashboard_collapsed: bool,
    selection: Option<(i64, Option<usize>)>,
    results: RefCell<Results>,
    timeline: RefCell<TimelineCache>,
    commodities: RefCell<(Option<u64>, Vec<String>)>,
}

impl JournalUi {
    pub fn set_search(&mut self, value: &str) {
        self.search_edit = TextEdit::new(value);
        self.apply_search();
    }

    pub fn replace_filter(&mut self, filter: JournalFilter) {
        let amount = match (filter.amount_min, filter.amount_max) {
            (Some(min), Some(max))
                if min == max && !filter.amount_min_exclusive && !filter.amount_max_exclusive =>
            {
                min.to_string()
            }
            (Some(min), Some(max)) => format!(
                "{}{min}..{}{max}",
                if filter.amount_min_exclusive { ">" } else { "" },
                if filter.amount_max_exclusive { "<" } else { "" },
            ),
            (Some(min), None) => format!(
                "{}{min}",
                if filter.amount_min_exclusive {
                    ">"
                } else {
                    ">="
                }
            ),
            (None, Some(max)) => format!(
                "{}{max}",
                if filter.amount_max_exclusive {
                    "<"
                } else {
                    "<="
                }
            ),
            (None, None) => String::new(),
        };
        if let Some(search) = filter.search_text.as_deref() {
            self.search_edit = TextEdit::new(search);
        } else {
            self.set_search("");
        }
        self.amount_edit = TextEdit::new(&amount);
        self.amount_error = None;
        self.commodity_open = false;
        self.filter = filter;
    }

    pub fn selected_id(&self) -> Option<i64> {
        self.selection.map(|(id, _)| id)
    }

    pub fn select(&mut self, id: i64) {
        if self.selected_id() != Some(id) {
            self.selection = Some((id, None));
        }
    }

    pub fn clear_selection(&mut self) {
        self.selection = None;
    }

    fn apply_search(&mut self) {
        let search = self.search_edit.text.trim();
        self.filter.search_text = (!search.is_empty()).then(|| search.to_owned());
    }

    fn apply_amount(&mut self) {
        let (bounds, error) = match amount_bounds(&self.amount_edit.text) {
            Ok(bounds) => (bounds, None),
            Err(error) => ((None, None), Some(error)),
        };
        let (min, max) = bounds;
        self.filter.amount_min = min.map(|(number, _)| number);
        self.filter.amount_min_exclusive = min.is_some_and(|(_, exclusive)| exclusive);
        self.filter.amount_max = max.map(|(number, _)| number);
        self.filter.amount_max_exclusive = max.is_some_and(|(_, exclusive)| exclusive);
        self.amount_error = error;
    }
}

type Bound = Option<(Decimal, bool)>;

fn amount_bounds(value: &str) -> Result<(Bound, Bound), &'static str> {
    let value = value.trim();
    let parse =
        |text: &str| Decimal::parse_str(text.trim()).map_err(|_| "Enter an exact decimal amount.");
    if value.is_empty() {
        return Ok((None, None));
    }
    if let Some((left, right)) = value.split_once("..") {
        let (left, right) = (left.trim(), right.trim());
        let (min, min_exclusive) = if let Some(text) = left.strip_prefix(">=") {
            (parse(text)?, false)
        } else if let Some(text) = left.strip_prefix('>') {
            (parse(text)?, true)
        } else {
            (parse(left)?, false)
        };
        let (max, max_exclusive) = if let Some(text) = right.strip_prefix("<=") {
            (parse(text)?, false)
        } else if let Some(text) = right.strip_prefix('<') {
            (parse(text)?, true)
        } else {
            (parse(right)?, false)
        };
        return if min <= max {
            Ok((Some((min, min_exclusive)), Some((max, max_exclusive))))
        } else {
            Err("The start of the range must not exceed its end.")
        };
    }
    for (prefix, low, exclusive) in [
        (">=", true, false),
        ("<=", false, false),
        (">", true, true),
        ("<", false, true),
    ] {
        if let Some(text) = value.strip_prefix(prefix) {
            let bound = Some((parse(text)?, exclusive));
            return Ok(if low { (bound, None) } else { (None, bound) });
        }
    }
    let exact = Some((parse(value.strip_prefix('=').unwrap_or(value))?, false));
    Ok((exact, exact))
}

struct Source {
    revision: u64,
    filter: JournalFilter,
    dates: (Option<NaiveDate>, Option<NaiveDate>),
}

#[derive(Default)]
struct Results {
    source: Option<Source>,
    version: u64,
    viewport: u64,
    viewport_origin: u64,
    ids: Vec<i64>,
    elapsed_us: u64,
    error: Option<String>,
    pages: VecDeque<Page>,
}

struct Page {
    index: usize,
    rows: Result<Vec<JournalDisplayRow>, String>,
}

impl Results {
    fn refresh(&mut self, s: &Beans) {
        if self.source.is_none() {
            self.viewport_origin = s.data.revision;
        }
        let filter = &s.journal.filter;
        let dates = if s.period == Period::All {
            (filter.date_from, filter.date_to)
        } else {
            let (from, to) = s.window();
            (filter.date_from.or(Some(from)), filter.date_to.or(Some(to)))
        };
        let filters_changed = self
            .source
            .as_ref()
            .is_none_or(|source| source.filter != *filter || source.dates != dates);
        if !filters_changed
            && self
                .source
                .as_ref()
                .is_some_and(|source| source.revision == s.data.revision)
        {
            return;
        }
        if filters_changed {
            self.viewport = self.viewport.wrapping_add(1);
        }
        self.version = self.version.wrapping_add(1);
        self.pages.clear();
        let mut effective = filter.clone();
        (effective.date_from, effective.date_to) = dates;
        match s.data.store.fetch_txn_ids(&effective) {
            Ok(result) => {
                self.ids = result.value;
                self.elapsed_us = result.elapsed_us;
                self.error = None;
            }
            Err(error) => {
                self.ids.clear();
                self.elapsed_us = 0;
                self.error = Some(error.to_string());
            }
        }
        self.source = Some(Source {
            revision: s.data.revision,
            filter: filter.clone(),
            dates,
        });
    }

    fn row(&mut self, store: &Store, index: usize) -> Result<Option<&JournalDisplayRow>, &str> {
        let Some(&id) = self.ids.get(index) else {
            return Ok(None);
        };
        let page_index = index / PAGE_SIZE;
        match self.pages.iter().position(|page| page.index == page_index) {
            Some(0) => {}
            Some(position) => {
                let page = self.pages.remove(position).expect("page exists");
                self.pages.push_front(page);
            }
            None => {
                let start = page_index * PAGE_SIZE;
                let end = (start + PAGE_SIZE).min(self.ids.len());
                let filter = &self
                    .source
                    .as_ref()
                    .expect("row IDs belong to a source")
                    .filter;
                let rows = store
                    .journal_display_rows(&self.ids[start..end], filter)
                    .map(|result| result.value)
                    .map_err(|error| error.to_string());
                if self.pages.len() == PAGE_LIMIT {
                    self.pages.pop_back();
                }
                self.pages.push_front(Page {
                    index: page_index,
                    rows,
                });
            }
        }
        self.pages
            .front()
            .expect("requested page is cached")
            .rows
            .as_ref()
            .map(|rows| {
                rows.get(index % PAGE_SIZE)
                    .filter(|entry| entry.transaction.id == id)
            })
            .map_err(String::as_str)
    }
}

pub fn key(s: &mut Beans, event: &KeyEvent, tx: &mut Tx) -> bool {
    if event.mods != Mods::default() {
        return false;
    }
    if event.key == Key::Escape {
        if s.journal.commodity_open {
            s.journal.commodity_open = false;
            tx.focus("journal-commodity", true);
            return true;
        }
        if s.inspector_open {
            s.inspector_open = false;
            return true;
        }
        return false;
    }
    if tx.text_focused() || s.journal.commodity_open {
        return false;
    }
    let direction = match &event.key {
        Key::Text(text) if text == "/" => {
            tx.focus(SEARCH, true);
            return true;
        }
        Key::Text(text) if text == "j" => 1,
        Key::Text(text) if text == "k" => -1,
        Key::Down => 1,
        Key::Up => -1,
        Key::Enter => 0,
        _ => return false,
    };
    let target = {
        let mut results = s.journal.results.borrow_mut();
        results.refresh(s);
        if results.ids.is_empty() {
            return false;
        }
        let selected = s.journal.selection.and_then(|(id, hint)| {
            hint.filter(|index| results.ids.get(*index) == Some(&id))
                .or_else(|| results.ids.iter().position(|&candidate| candidate == id))
        });
        let index = selected.map_or(0, |index| {
            index
                .saturating_add_signed(direction)
                .min(results.ids.len() - 1)
        });
        (index, results.ids[index])
    };
    let inspect = direction == 0 || (s.inspector_open && s.journal.selected_id() != Some(target.1));
    s.journal.selection = Some((target.1, Some(target.0)));
    tx.scroll_into_view(row_key(target.1));
    if inspect {
        s.inspect(target.1);
    }
    if direction != 0 {
        tx.blur();
    }
    true
}

impl JournalUi {
    fn refresh_timeline(
        s: &Beans,
        account_prefix: &str,
    ) -> (Option<Result<Rc<AccountJournalTimeline>, String>>, u64) {
        let (win_from, win_to) = s.window();
        let from = s.journal.filter.date_from.unwrap_or(win_from);
        let to = s.journal.filter.date_to.unwrap_or(win_to);
        let currency = s.active_currency().to_owned();
        let key = TimelineKey {
            revision: s.data.revision,
            account: account_prefix.to_owned(),
            from,
            to,
            currency: currency.clone(),
        };
        let mut cache = s.journal.timeline.borrow_mut();
        if cache.key.as_ref() != Some(&key) {
            let res = s
                .data
                .store
                .account_journal_timeline(account_prefix, from, to, &currency)
                .map(Rc::new)
                .map_err(|e| e.to_string());
            cache.key = Some(key);
            cache.version = cache.version.wrapping_add(1);
            cache.result = Some(res);
        }
        (cache.result.clone(), cache.version)
    }

    fn is_pure_account_timeline(filter: &JournalFilter) -> bool {
        filter.account_prefix.is_some()
            && filter.commodity.is_none()
            && filter.flag.is_none()
            && filter.tag.is_none()
            && filter.link.is_none()
            && filter.payee.is_none()
            && filter.amount_min.is_none()
            && filter.amount_max.is_none()
            && filter.search_text.is_none()
    }
}

pub fn view(s: &Beans, p: &Palette, width: f32) -> El {
    let account_prefix = s.journal.filter.account_prefix.clone();
    let timeline_mode = JournalUi::is_pure_account_timeline(&s.journal.filter);
    let (timeline_res, timeline_version) = match account_prefix.as_deref() {
        Some(prefix) => JournalUi::refresh_timeline(s, prefix),
        None => (None, 0),
    };

    let (rows, version, viewport, origin, latency, error) = if timeline_mode {
        match &timeline_res {
            Some(Ok(tl)) => (
                tl.items.len(),
                timeline_version,
                timeline_version,
                s.data.revision,
                tl.elapsed_us,
                None,
            ),
            Some(Err(err)) => (
                0,
                timeline_version,
                timeline_version,
                s.data.revision,
                0,
                Some(err.clone()),
            ),
            None => (0, 0, 0, s.data.revision, 0, None),
        }
    } else {
        let mut results = s.journal.results.borrow_mut();
        results.refresh(s);
        (
            results.ids.len(),
            results.version,
            results.viewport,
            results.viewport_origin,
            results.elapsed_us,
            results.error.clone(),
        )
    };
    let inset = if width < 640.0 { 12.0 } else { 24.0 };
    let usable = (width - 2.0 * inset).max(0.0);
    let columns = Columns::new(usable, timeline_mode);
    let scroll_kind = if timeline_mode { "timeline" } else { "journal" };
    let mut page = col()
        .key("journal-workspace")
        .grow(1.0)
        .w_full()
        .min_h(0.0)
        .min_w(0.0)
        .px(inset)
        .pt(if width < 640.0 { 14.0 } else { 20.0 })
        .pb(inset)
        .gap(10.0)
        .child(
            col()
                .gap(3.0)
                .child(strong("GENERAL LEDGER  /  REGISTER", 10.0, p.accent))
                .child(strong("Transaction journal", 26.0, p.ink)),
        )
        .child(toolbar(s, p, usable, rows, latency, timeline_mode));
    if s.journal.commodity_open {
        page = page.child(commodity_options(s, p));
    }
    if let Some(Ok(tl)) = &timeline_res {
        page = page.child(account_mini_dashboard(s, p, tl, usable));
    }
    let colors = *p;
    let selected = s.journal.selected_id().map(row_key);
    let list = if let Some(error) = error {
        notice(p, "Journal unavailable", error)
    } else if rows == 0 {
        notice(
            p,
            "No matching transactions",
            "Change a filter or broaden the time window.",
        )
    } else if timeline_mode {
        let tl = timeline_res
            .as_ref()
            .and_then(|r| r.as_ref().ok())
            .expect("timeline loaded")
            .clone();
        let tl_keys = tl.clone();
        col()
            .key(ROWS)
            .w_full()
            .min_w(0.0)
            .growth(GrowthSpec::default())
            .virtual_rows(
                rows,
                ROW_HEIGHT,
                move |_s: &Beans, index| match &tl_keys.items[index] {
                    AccountTimelineItem::Transaction(t) => row_key(t.transaction.id).into(),
                    AccountTimelineItem::Balance(cp) => {
                        format!("journal-bal-{}-{}", cp.date, cp.entry_order).into()
                    }
                },
                move |s: &Beans, index| match &tl.items[index] {
                    AccountTimelineItem::Transaction(t) => {
                        timeline_txn_row(s, &colors, columns, t, &tl.operating_currency)
                    }
                    AccountTimelineItem::Balance(cp) => {
                        balance_checkpoint_row(&colors, columns, cp)
                    }
                },
            )
            .virtual_rows_version((s.data.revision, version))
            .reveal_selected(true)
            .virtual_selected_row(selected.as_deref())
            .virtual_overscan(0.4, 0.15)
    } else {
        col()
            .key(ROWS)
            .w_full()
            .min_w(0.0)
            .growth(GrowthSpec::default())
            .virtual_rows(
                rows,
                ROW_HEIGHT,
                |s: &Beans, index| row_key(s.journal.results.borrow().ids[index]).into(),
                move |s: &Beans, index| {
                    let mut results = s.journal.results.borrow_mut();
                    match results.row(&s.data.store, index) {
                        Ok(Some(entry)) => entry_row(s, &colors, columns, entry),
                        Ok(None) => row().h(ROW_HEIGHT).w_full(),
                        Err(error) => row().h(ROW_HEIGHT).w_full().px(10.0).center_y().children(
                            (index % PAGE_SIZE == 0)
                                .then(|| label(error, 11.0, colors.red).truncate()),
                        ),
                    }
                },
            )
            .virtual_rows_version((s.data.revision, version))
            .reveal_selected(true)
            .virtual_selected_row(selected.as_deref())
            .virtual_overscan(0.4, 0.15)
    };
    page.child(
        col()
            .key("journal-table")
            .w_full()
            .min_w(0.0)
            .min_h(0.0)
            .grow(1.0)
            .border(1.0, p.hairline)
            .radius(9.0)
            .fill(p.surface)
            .child(table_header(p, columns))
            .child(scroll(
                p,
                format!("{scroll_kind}-scroll-{origin}-{viewport}"),
                list,
            )),
    )
}

fn row_key(id: i64) -> String {
    format!("journal-txn-{id}")
}

fn notice(p: &Palette, title: &str, detail: impl Into<String>) -> El {
    col()
        .w_full()
        .min_w(0.0)
        .padding(24.0)
        .gap(6.0)
        .child(strong(title, 15.0, p.ink))
        .child(label(detail, 12.0, p.secondary).wrap_anywhere())
}

fn toolbar(
    s: &Beans,
    p: &Palette,
    width: f32,
    matching: usize,
    latency: u64,
    timeline_mode: bool,
) -> El {
    let journal = &s.journal;
    let filter = &journal.filter;
    let search = field(
        p,
        SEARCH,
        &journal.search_edit,
        "Search payees, narration, tags…",
    )
    .label("Search transactions")
    .on_edit(|s: &mut Beans| &mut s.journal.search_edit)
    .on_input_change(|s: &mut Beans, _| s.journal.apply_search());
    let amount = field(p, AMOUNT, &journal.amount_edit, "42.50, >500, 100..500")
        .label("Exact amount or range")
        .on_edit(|s: &mut Beans| &mut s.journal.amount_edit)
        .on_input_change(|s: &mut Beans, _| s.journal.apply_amount());
    let inputs = row()
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .child(field_shell(p, "SEARCH", search, Some("/")).grow(1.0))
        .child(
            field_shell(
                p,
                "AMOUNT",
                if journal.amount_error.is_some() {
                    amount.border(1.0, p.amber)
                } else {
                    amount
                },
                None,
            )
            .w((width * 0.39).clamp(135.0, 270.0)),
        );
    let filters = row()
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .center_y()
        .flex_wrap()
        .child(
            button(
                p,
                "journal-commodity",
                format!(
                    "Commodity: {}  ▾",
                    filter.commodity.as_deref().unwrap_or("All")
                ),
                journal.commodity_open || filter.commodity.is_some(),
            )
            .expanded(journal.commodity_open)
            .on_press(|s: &mut Beans| s.journal.commodity_open = !s.journal.commodity_open),
        )
        .child(
            row()
                .gap(2.0)
                .center_y()
                .child(label("Flag", 11.0, p.secondary).px(4.0))
                .children(
                    [
                        (None, "All", "all"),
                        (Some('*'), "*", "cleared"),
                        (Some('!'), "!", "flagged"),
                    ]
                    .into_iter()
                    .map(|(flag, title, key)| {
                        button(p, format!("journal-flag-{key}"), title, filter.flag == flag)
                            .label(match flag {
                                Some('*') => "Cleared transactions",
                                Some('!') => "Flagged transactions",
                                _ => "All transaction flags",
                            })
                            .on_press(move |s: &mut Beans| s.journal.filter.flag = flag)
                    }),
                ),
        )
        .child(
            button(p, "journal-clear", "Clear filters", false).on_press(|s: &mut Beans| {
                s.journal.replace_filter(JournalFilter::default());
            }),
        )
        .child(
            button(p, "journal-pin-view", "+ Pin view", false)
                .help("Pin the current filter combination to Saved Views in the left rail")
                .on_press(Beans::pin_current_journal_filter),
        );
    let count_label = if timeline_mode {
        format!(
            "{} timeline rows · {:.1} ms",
            count(matching),
            latency as f64 / 1000.0
        )
    } else {
        format!(
            "{} of {} txns · {:.1} ms",
            count(matching),
            count(s.data.ledger.counts.transaction),
            latency as f64 / 1000.0
        )
    };
    let mut actions = row()
        .key("journal-actions")
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .center_y()
        .flex_wrap()
        .child(
            mono(count_label, 11.0, p.secondary)
                .px(9.0)
                .py(5.0)
                .radius(5.0)
                .fill(p.surface2),
        );
    if timeline_mode {
        actions = actions.child(badge("Chronological · Running Balance", p.accent, p.tint));
    }
    if s.period != Period::All || filter.date_from.is_some() || filter.date_to.is_some() {
        actions = actions.child(
            button(p, "journal-all-time", "Search All Time", false)
                .on_press(|s: &mut Beans| s.set_period(Period::All)),
        );
    }
    let mut controls = col()
        .key("journal-filters")
        .w_full()
        .min_w(0.0)
        .gap(7.0)
        .child(inputs);
    if let Some(error) = journal.amount_error {
        controls = controls.child(label(error, 11.0, p.amber));
    }
    controls = controls.child(filters);
    if let Some(chips) = active_chips(p, filter) {
        controls = controls.child(chips);
    }
    controls.child(actions)
}

fn field_shell(p: &Palette, title: &str, edit: El, shortcut: Option<&str>) -> El {
    let mut heading =
        row()
            .w_full()
            .center_y()
            .gap(4.0)
            .h(13.0)
            .child(strong(title, 9.0, p.secondary));
    if let Some(shortcut) = shortcut {
        heading = heading.child(mono(shortcut, 10.0, p.accent));
    }
    col()
        .min_w(0.0)
        .gap(3.0)
        .child(heading)
        .child(edit.w_full().min_w(0.0))
}

fn active_chips(p: &Palette, filter: &JournalFilter) -> Option<El> {
    let mut chips = row()
        .key("journal-active-chips")
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .center_y()
        .flex_wrap();
    let mut active = false;
    for (key, title, field) in [
        ("account", filter.account_prefix.as_deref(), 0),
        ("tag", filter.tag.as_deref(), 1),
        ("link", filter.link.as_deref(), 2),
        ("payee", filter.payee.as_deref(), 3),
    ] {
        if let Some(title) = title {
            let prefix = match field {
                1 => "#",
                2 => "^",
                _ => "",
            };
            chips = chips.child(
                button(
                    p,
                    format!("journal-remove-{key}"),
                    format!("{prefix}{title}  ×"),
                    true,
                )
                .label(format!("Remove {key} filter: {title}"))
                .on_press(move |s: &mut Beans| match field {
                    0 => s.journal.filter.account_prefix = None,
                    1 => s.journal.filter.tag = None,
                    2 => s.journal.filter.link = None,
                    _ => s.journal.filter.payee = None,
                }),
            );
            active = true;
        }
    }
    let dates = match (filter.date_from, filter.date_to) {
        (Some(from), Some(to)) if from == to => Some(from.to_string()),
        (Some(from), Some(to)) => Some(format!("{from} .. {to}")),
        (Some(from), None) => Some(format!("From {from}")),
        (None, Some(to)) => Some(format!("Through {to}")),
        (None, None) => None,
    };
    if let Some(dates) = dates {
        chips = chips.child(
            button(p, "journal-remove-date", format!("{dates}  ×"), true)
                .label("Remove explicit date filter")
                .on_press(|s: &mut Beans| {
                    s.journal.filter.date_from = None;
                    s.journal.filter.date_to = None;
                }),
        );
        active = true;
    }
    active.then_some(chips)
}

fn commodity_options(s: &Beans, p: &Palette) -> El {
    let mut cached = s.journal.commodities.borrow_mut();
    if cached.0 != Some(s.data.revision) {
        let mut set = BTreeSet::<String>::new();
        set.insert(s.data.currency.clone());
        for lot in &s.data.ledger.holdings {
            set.insert(lot.commodity.clone());
            if let Some(cost_ccy) = &lot.cost_currency {
                set.insert(cost_ccy.clone());
            }
        }
        for txn in s.data.ledger.transactions() {
            for posting in &txn.postings {
                if let Some(amount) = &posting.units {
                    set.insert(amount.commodity.clone());
                }
            }
        }
        cached.1 = set.into_iter().collect();
        cached.0 = Some(s.data.revision);
    }
    let options = row()
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .flex_wrap()
        .padding(7.0)
        .children(
            std::iter::once(None)
                .chain(cached.1.iter().map(|commodity| Some(commodity.as_str())))
                .map(|commodity| {
                    let selected = s.journal.filter.commodity.as_deref() == commodity;
                    let title = commodity.unwrap_or("All");
                    let commodity = commodity.map(str::to_owned);
                    button(
                        p,
                        format!("journal-commodity-value-{title}"),
                        title,
                        selected,
                    )
                    .on_press_tx(move |s: &mut Beans, tx| {
                        s.journal.filter.commodity.clone_from(&commodity);
                        s.journal.commodity_open = false;
                        tx.focus("journal-commodity", false);
                    })
                }),
        );
    col()
        .w_full()
        .min_w(0.0)
        .max_h(138.0)
        .radius(7.0)
        .fill(p.surface2)
        .border(1.0, p.hairline)
        .child(scroll(p, "journal-commodities", options))
}

#[derive(Clone, Copy)]
struct Columns {
    date: f32,
    flag: f32,
    account: f32,
    amount: f32,
    running: Option<f32>,
    gap: f32,
    pad: f32,
}

impl Columns {
    fn new(width: f32, show_running: bool) -> Self {
        if width < 570.0 {
            Self {
                date: 72.0,
                flag: 23.0,
                account: (width * 0.20).clamp(50.0, 110.0),
                amount: (width * 0.20).clamp(72.0, 116.0),
                running: show_running.then(|| (width * 0.20).clamp(76.0, 120.0)),
                gap: 6.0,
                pad: 8.0,
            }
        } else if show_running {
            Self {
                date: 88.0,
                flag: 34.0,
                account: (width * 0.21).clamp(115.0, 230.0),
                amount: (width * 0.14).clamp(108.0, 160.0),
                running: Some((width * 0.15).clamp(116.0, 174.0)),
                gap: 10.0,
                pad: 12.0,
            }
        } else {
            Self {
                date: 92.0,
                flag: 36.0,
                account: (width * 0.27).clamp(132.0, 300.0),
                amount: (width * 0.19).clamp(127.0, 210.0),
                running: None,
                gap: 12.0,
                pad: 12.0,
            }
        }
    }

    fn base(self) -> El {
        row()
            .w_full()
            .min_w(0.0)
            .center_y()
            .px(self.pad)
            .gap(self.gap)
    }
}

fn table_header(p: &Palette, cols: Columns) -> El {
    let mut hdr = cols
        .base()
        .key("journal-columns")
        .h(34.0)
        .fill(p.surface2)
        .border_sides([0.0, 0.0, 1.0, 0.0], p.hairline)
        .child(strong("Date", 11.0, p.secondary).w(cols.date))
        .child(strong("Flag", 11.0, p.secondary).w(cols.flag))
        .child(
            strong("Payee & Narration", 11.0, p.secondary)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .child(
            strong("Account", 11.0, p.secondary)
                .w(cols.account)
                .truncate(),
        )
        .child(
            row()
                .justify_end()
                .w(cols.amount)
                .child(strong("Amount", 11.0, p.secondary)),
        );
    if let Some(run_w) = cols.running {
        hdr = hdr.child(row().justify_end().w(run_w).child(strong(
            "Running Balance",
            11.0,
            p.accent,
        )));
    }
    hdr
}

fn account_cell(p: &Palette, width: f32, account: Option<&str>) -> El {
    let Some(account) = account else {
        return label("None", 11.0, p.secondary).w(width).truncate_head();
    };
    let target = account.to_owned();
    row()
        .w(width)
        .h_full()
        .px(4.0)
        .center_y()
        .radius(4.0)
        .hover_fill(p.tint)
        .cursor(Cursor::Pointer)
        .role("button")
        .label(format!("Open account {account}"))
        .focusable(true)
        .press_on_return()
        .focus_ring(2.0, 0.0, p.blue)
        .child(
            label(account, 11.0, p.accent)
                .w_full()
                .min_w(0.0)
                .truncate_head(),
        )
        .on_press(move |s: &mut Beans| s.journal_account(target.clone()))
}

fn entry_row(s: &Beans, p: &Palette, cols: Columns, entry: &JournalDisplayRow) -> El {
    let transaction = &entry.transaction;
    let id = transaction.id;
    let selected = s.journal.selected_id() == Some(id);
    let flagged = transaction.flag == '!';
    let status_color = if flagged {
        p.amber
    } else if transaction.flag == '*' {
        p.green
    } else {
        p.secondary
    };
    let display_account = entry.posting.as_ref().map(|(account, _)| account.as_str());
    let filter = &s.journal.filter;
    let category = (filter.account_prefix.is_none()
        && filter.commodity.is_none()
        && filter.amount_min.is_none()
        && filter.amount_max.is_none())
    .then(|| {
        transaction
            .accounts
            .iter()
            .find(|account| account.starts_with("Expenses:") || account.starts_with("Income:"))
            .map(String::as_str)
    })
    .flatten()
    .or(display_account)
    .or_else(|| transaction.accounts.first().map(String::as_str));
    let amount = match entry.posting.as_ref() {
        Some((_, amount)) => {
            let tint = if amount.number < Decimal::ZERO {
                p.red
            } else if amount.number > Decimal::ZERO {
                p.green
            } else {
                p.secondary
            };
            let decimals = if amount.commodity == s.data.currency {
                2
            } else {
                0
            };
            mono(
                format!(
                    "{} {}",
                    amount.number.format_display(decimals),
                    amount.commodity
                ),
                11.0,
                tint,
            )
            .truncate()
        }
        None => mono("No amount", 10.0, p.muted),
    };
    let (title, note) = match transaction
        .payee
        .as_deref()
        .filter(|payee| !payee.is_empty())
    {
        Some(payee) => (payee, transaction.narration.as_str()),
        None => (transaction.narration.as_str(), ""),
    };
    let mut specifics = row().w_full().min_w(0.0).gap(5.0).center_y();
    if !note.is_empty() {
        specifics = specifics.child(label(note, 10.0, p.secondary).truncate());
    }
    if let Some(tag) = transaction.tags.first() {
        specifics = specifics.child(
            row()
                .h(15.0)
                .px(4.0)
                .center_y()
                .max_w(85.0)
                .radius(3.0)
                .fill(p.surface2)
                .child(mono(format!("#{tag}"), 9.0, p.accent).truncate()),
        );
    }
    let mut description = col()
        .w_full()
        .min_w(0.0)
        .gap(1.0)
        .child(strong(title, 12.0, p.ink).w_full().min_w(0.0).truncate());
    if !note.is_empty() || !transaction.tags.is_empty() {
        description = description.child(specifics);
    }
    cols.base()
        .h(ROW_HEIGHT)
        .fill(if selected { p.tint } else { p.surface })
        .hover_fill(if selected { p.tint } else { p.surface2 })
        .border_sides(
            [0.0, 0.0, 1.0, 0.0],
            if selected {
                p.accent.alpha(0.45)
            } else {
                p.hairline
            },
        )
        .role("button")
        .cursor(Cursor::Pointer)
        .focusable(true)
        .press_on_return()
        .focus_ring(2.0, 0.0, p.blue)
        .on_press(move |s: &mut Beans| s.inspect(id))
        .child(
            mono(
                transaction.date.to_string(),
                11.0,
                if selected { p.accent } else { p.secondary },
            )
            .w(cols.date),
        )
        .child(
            row()
                .w(cols.flag)
                .gap(3.0)
                .center_y()
                .child(el().size(5.0, 5.0).radius(3.0).fill(status_color))
                .child(mono(transaction.flag.to_string(), 11.0, status_color)),
        )
        .child(description.grow(1.0))
        .child(account_cell(p, cols.account, category))
        .child(row().w(cols.amount).min_w(0.0).justify_end().child(amount))
}

fn format_balances_compact(bal: &Balances, currency: &str) -> String {
    if bal.units.is_empty() {
        return fmt_money(Decimal::ZERO, currency);
    }
    if bal.units.len() == 1
        && let Some((ccy, &num)) = bal.units.iter().next()
    {
        return format!("{} {}", fmt_money_value(num, ccy), ccy);
    }
    if bal.unpriced_commodities == 0 {
        fmt_money(bal.value, currency)
    } else {
        format!(
            "{} (+{} unpriced)",
            fmt_money(bal.value, currency),
            bal.unpriced_commodities
        )
    }
}

fn account_mini_dashboard(s: &Beans, p: &Palette, tl: &AccountJournalTimeline, width: f32) -> El {
    let collapsed = s.journal.mini_dashboard_collapsed;
    let ccy = &tl.operating_currency;
    let mut pass_count = 0usize;
    let mut fail_count = 0usize;
    let mut txn_count = 0usize;
    for item in &tl.items {
        match item {
            AccountTimelineItem::Transaction(_) => txn_count += 1,
            AccountTimelineItem::Balance(cp) => match cp.passed {
                Some(true) => pass_count += 1,
                Some(false) => fail_count += 1,
                None => {}
            },
        }
    }

    let mut header = row()
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .center_y()
        .child(strong(tl.account_prefix.clone(), 13.5, p.ink).truncate())
        .child(mono(
            format!("{} to {}", tl.date_from, tl.date_to),
            10.5,
            p.muted,
        ))
        .child(badge(
            format!("{} txns", count(txn_count)),
            p.secondary,
            p.surface2,
        ));
    if pass_count > 0 {
        header = header.child(badge(
            format!("{pass_count} PASS"),
            p.green,
            p.green.alpha(0.16),
        ));
    }
    if fail_count > 0 {
        header = header.child(badge(
            format!("{fail_count} FAIL"),
            p.red,
            p.red.alpha(0.16),
        ));
    }
    header = header.child(spacer()).child(
        button(
            p,
            "journal-toggle-mini-dash",
            if collapsed {
                "Show summary"
            } else {
                "Hide summary"
            },
            false,
        )
        .h(24.0)
        .px(8.0)
        .on_press(|s: &mut Beans| {
            s.journal.mini_dashboard_collapsed = !s.journal.mini_dashboard_collapsed;
        }),
    );

    if collapsed {
        return card(p)
            .key("account-mini-dashboard")
            .padding(10.0)
            .gap(0.0)
            .child(header);
    }

    let open_str = format_balances_compact(&tl.summary.opening_balance, ccy);
    let close_str = format_balances_compact(&tl.summary.closing_balance, ccy);
    let (net_str, net_color) = match tl.summary.value_delta {
        Some(delta) => (
            fmt_money_signed(delta, ccy),
            if delta > Decimal::ZERO {
                p.green
            } else if delta < Decimal::ZERO {
                p.red
            } else {
                p.secondary
            },
        ),
        None => (format_balances_compact(&tl.summary.net_change, ccy), p.ink),
    };

    let kpi_tile = |title: &str, value: String, color: Color| {
        col()
            .grow(1.0)
            .min_w(0.0)
            .px(10.0)
            .py(7.0)
            .gap(2.0)
            .radius(6.0)
            .fill(p.surface2)
            .child(mono(title, 9.5, p.muted))
            .child(mono(value, 13.5, color).truncate())
    };

    let kpis = row()
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .child(kpi_tile("OPENING BALANCE", open_str, p.secondary))
        .child(kpi_tile("CLOSING BALANCE", close_str, p.ink))
        .child(kpi_tile("NET CHANGE", net_str, net_color));

    let inner_w = (width - 28.0).max(240.0);
    let chart_w = ((inner_w - 10.0) * 0.5).max(120.0);
    let spark_box = col()
        .grow(1.0)
        .min_w(0.0)
        .px(8.0)
        .py(6.0)
        .gap(3.0)
        .radius(6.0)
        .fill(p.surface2)
        .child(
            row()
                .w_full()
                .justify_between()
                .child(mono("BALANCE SPARKLINE", 9.5, p.muted))
                .child(mono(
                    format!("{} pts", tl.summary.sparkline.len()),
                    9.5,
                    p.secondary,
                )),
        )
        .child(account_sparkline(
            &tl.summary.sparkline,
            p,
            chart_w - 16.0,
            48.0,
        ));

    let flow_box = col()
        .grow(1.0)
        .min_w(0.0)
        .px(8.0)
        .py(6.0)
        .gap(3.0)
        .radius(6.0)
        .fill(p.surface2)
        .child(
            row()
                .w_full()
                .justify_between()
                .child(mono("MONTHLY INFLOW / OUTFLOW", 9.5, p.muted))
                .child(
                    row()
                        .gap(6.0)
                        .child(mono("In", 9.5, p.green))
                        .child(mono("Out", 9.5, p.red)),
                ),
        )
        .child(account_flow_bars(
            &tl.summary.monthly_buckets,
            p,
            chart_w - 16.0,
            48.0,
        ));

    card(p)
        .key("account-mini-dashboard")
        .padding(12.0)
        .gap(8.0)
        .child(header)
        .child(kpis)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(10.0)
                .child(spark_box)
                .child(flow_box),
        )
}

fn timeline_txn_row(
    s: &Beans,
    p: &Palette,
    cols: Columns,
    entry: &AccountTimelineTxn,
    currency: &str,
) -> El {
    let transaction = &entry.transaction;
    let id = transaction.id;
    let selected = s.journal.selected_id() == Some(id);
    let flagged = transaction.flag == '!';
    let status_color = if flagged {
        p.amber
    } else if transaction.flag == '*' {
        p.green
    } else {
        p.secondary
    };

    // Show the counter-account (other side of the transaction) if available, else the matched account.
    let prefix = s.journal.filter.account_prefix.as_deref().unwrap_or("");
    let counter_account = transaction
        .accounts
        .iter()
        .find(|acct| {
            acct.as_str() != prefix
                && !acct
                    .strip_prefix(prefix)
                    .is_some_and(|rest| rest.starts_with(':'))
        })
        .map(String::as_str)
        .or_else(|| entry.postings.first().map(|(a, _)| a.as_str()))
        .unwrap_or(prefix);

    let (amount_text, amount_color) = if entry.postings.len() == 1 {
        let (_, amt) = &entry.postings[0];
        let tint = if amt.number < Decimal::ZERO {
            p.red
        } else if amt.number > Decimal::ZERO {
            p.green
        } else {
            p.secondary
        };
        (
            format!(
                "{} {}",
                fmt_money_value(amt.number, &amt.commodity),
                amt.commodity
            ),
            tint,
        )
    } else {
        let v = entry.delta.value;
        let tint = if v < Decimal::ZERO {
            p.red
        } else if v > Decimal::ZERO {
            p.green
        } else {
            p.secondary
        };
        (fmt_money_signed(v, currency), tint)
    };

    let running_str = format_balances_compact(&entry.running_balance, currency);
    let running_color = if entry.running_balance.value < Decimal::ZERO {
        p.red
    } else {
        p.ink
    };

    let (title, note) = match transaction
        .payee
        .as_deref()
        .filter(|payee| !payee.is_empty())
    {
        Some(payee) => (payee, transaction.narration.as_str()),
        None => (transaction.narration.as_str(), ""),
    };
    let mut specifics = row().w_full().min_w(0.0).gap(5.0).center_y();
    if !note.is_empty() {
        specifics = specifics.child(label(note, 10.0, p.secondary).truncate());
    }
    if let Some(tag) = transaction.tags.first() {
        specifics = specifics.child(
            row()
                .h(15.0)
                .px(4.0)
                .center_y()
                .max_w(85.0)
                .radius(3.0)
                .fill(p.surface2)
                .child(mono(format!("#{tag}"), 9.0, p.accent).truncate()),
        );
    }
    let mut description = col()
        .w_full()
        .min_w(0.0)
        .gap(1.0)
        .child(strong(title, 12.0, p.ink).w_full().min_w(0.0).truncate());
    if !note.is_empty() || !transaction.tags.is_empty() {
        description = description.child(specifics);
    }

    let mut r = cols
        .base()
        .h(ROW_HEIGHT)
        .fill(if selected { p.tint } else { p.surface })
        .hover_fill(if selected { p.tint } else { p.surface2 })
        .border_sides(
            [0.0, 0.0, 1.0, 0.0],
            if selected {
                p.accent.alpha(0.45)
            } else {
                p.hairline
            },
        )
        .role("button")
        .cursor(Cursor::Pointer)
        .focusable(true)
        .press_on_return()
        .focus_ring(2.0, 0.0, p.blue)
        .on_press(move |s: &mut Beans| s.inspect(id))
        .child(
            mono(
                transaction.date.to_string(),
                11.0,
                if selected { p.accent } else { p.secondary },
            )
            .w(cols.date),
        )
        .child(
            row()
                .w(cols.flag)
                .gap(3.0)
                .center_y()
                .child(el().size(5.0, 5.0).radius(3.0).fill(status_color))
                .child(mono(transaction.flag.to_string(), 11.0, status_color)),
        )
        .child(description.grow(1.0))
        .child(account_cell(p, cols.account, Some(counter_account)))
        .child(
            row()
                .w(cols.amount)
                .min_w(0.0)
                .justify_end()
                .child(mono(amount_text, 11.0, amount_color).truncate()),
        );
    if let Some(run_w) = cols.running {
        r = r.child(
            row()
                .w(run_w)
                .min_w(0.0)
                .justify_end()
                .child(mono(running_str, 11.0, running_color).truncate()),
        );
    }
    r
}

fn balance_checkpoint_row(p: &Palette, cols: Columns, cp: &BalanceCheckpoint) -> El {
    let (status_label, status_fg, row_bg, left_bar) = match cp.passed {
        Some(true) => ("PASS", p.green, p.green.alpha(0.08), p.green),
        Some(false) => ("FAIL", p.red, p.red.alpha(0.11), p.red),
        None => ("BAL", p.secondary, p.surface2, p.muted),
    };
    let expected_str = format!(
        "{} {}",
        fmt_money_value(cp.expected.number, &cp.expected.commodity),
        cp.expected.commodity
    );
    let detail = match (cp.passed, cp.actual, cp.delta) {
        (Some(false), Some(actual), Some(delta)) => format!(
            "Balance assertion failed · actual {} {} (delta {} {})",
            fmt_money_value(actual, &cp.expected.commodity),
            cp.expected.commodity,
            fmt_money_value(delta, &cp.expected.commodity),
            cp.expected.commodity
        ),
        (Some(true), _, _) => "Balance assertion verified".to_owned(),
        _ => "Balance assertion checkpoint".to_owned(),
    };

    let mut r = cols
        .base()
        .h(ROW_HEIGHT)
        .fill(row_bg)
        .border_sides([0.0, 0.0, 1.0, 3.0], left_bar.alpha(0.65))
        .child(mono(cp.date.to_string(), 11.0, status_fg).w(cols.date))
        .child(row().w(cols.flag).center_y().child(badge(
            status_label,
            status_fg,
            status_fg.alpha(0.18),
        )))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(strong(detail, 11.5, p.ink).truncate())
                .child(mono(cp.account.clone(), 10.0, p.secondary).truncate_head()),
        )
        .child(
            label("Balance Assertion", 10.5, status_fg)
                .w(cols.account)
                .truncate(),
        )
        .child(
            row()
                .w(cols.amount)
                .min_w(0.0)
                .justify_end()
                .child(mono("Expected", 10.0, p.muted)),
        );
    if let Some(run_w) = cols.running {
        r = r.child(
            row()
                .w(run_w)
                .min_w(0.0)
                .justify_end()
                .child(mono(expected_str, 11.5, status_fg).truncate()),
        );
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{dataset::Dataset, state::Workspace};
    use rune::{Env, Runtime};

    #[test]
    fn amount_input_distinguishes_strict_bounds_and_exact_cents_beyond_f64() {
        let a = Decimal::parse_str("9007199254740992.01").unwrap();
        let b = Decimal::parse_str("9007199254740992.02").unwrap();
        assert_eq!(
            amount_bounds(" > 9007199254740992.01 "),
            Ok((Some((a, true)), None))
        );
        assert_eq!(
            amount_bounds("<=9007199254740992.01"),
            Ok((None, Some((a, false))))
        );
        assert_eq!(
            amount_bounds("9007199254740992.01..9007199254740992.02"),
            Ok((Some((a, false)), Some((b, false))))
        );
        assert_eq!(
            amount_bounds("=9007199254740992.02"),
            Ok((Some((b, false)), Some((b, false))))
        );
        assert!(amount_bounds("9007199254740992.02..9007199254740992.01").is_err());
    }

    #[test]
    fn keyboard_movement_refreshes_the_open_inspector_without_opening_a_closed_dock() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("register.bean");
        std::fs::write(
            &path,
            r#"2025-01-01 open Assets:Cash USD
2025-01-01 open Expenses:Food USD
2025-01-02 * "Oldest"
  Assets:Cash  -10 USD
  Expenses:Food  10 USD
2025-01-03 * "Middle"
  Assets:Cash  -20 USD
  Expenses:Food  20 USD
2025-01-04 * "Newest"
  Assets:Cash  -30 USD
  Expenses:Food  30 USD
"#,
        )
        .unwrap();
        let mut state = Beans::new(Dataset::load(&path).unwrap(), true, false);
        state.go(Workspace::Journal);
        state.set_period(Period::All);
        let ids = state
            .data
            .store
            .fetch_txn_ids(&JournalFilter::default())
            .unwrap()
            .value;
        let mut rt = Runtime::new(state, crate::view, (1440.0, 900.0), Env::new(true, 1.0));
        rt.frame(0.0);
        let press = |rt: &mut Runtime<Beans>, key| {
            let event = KeyEvent {
                key,
                mods: Mods::default(),
            };
            rt.update(|s, tx| assert!(super::key(s, &event, tx)));
            rt.frame(0.0);
        };

        press(&mut rt, Key::Text("j".into()));
        press(&mut rt, Key::Down);
        assert_eq!(rt.state.journal.selected_id(), Some(ids[1]));
        assert!(!rt.state.inspector_open);
        assert!(rt.state.inspector.is_none());

        for (key, index, narration, amount) in [
            (Key::Enter, 1, "Middle", "20"),
            (Key::Text("k".into()), 0, "Newest", "30"),
            (Key::Text("j".into()), 1, "Middle", "20"),
            (Key::Down, 2, "Oldest", "10"),
            (Key::Up, 1, "Middle", "20"),
        ] {
            press(&mut rt, key);
            assert_eq!(rt.state.journal.selected_id(), Some(ids[index]));
            assert!(rt.state.inspector_open);
            let txn = rt.state.inspector.as_ref().unwrap();
            assert_eq!(txn.narration, narration);
            assert!(txn.span.raw_text.contains(narration));
            assert_eq!(txn.postings.len(), 2);
            assert_eq!(
                txn.postings[1].units.as_ref().unwrap().number,
                amount.parse::<Decimal>().unwrap()
            );
        }

        press(&mut rt, Key::Escape);
        press(&mut rt, Key::Up);
        assert_eq!(rt.state.journal.selected_id(), Some(ids[0]));
        assert!(!rt.state.inspector_open);
    }
}
