use std::{borrow::Cow, cell::RefCell, collections::BTreeMap, rc::Rc};

use chrono::NaiveDate;
use openbeans_core::{AccountType, Decimal};
use openbeans_store::{AccountNode, Balances, ConversionMode, Inventory, MultiYearReport, MultiYearRow};
use rune::{Color, Cursor, El, GrowthSpec, TextEdit, col, el, icon, row, spacer};

use crate::{
    charts::{fmt_money_signed, fmt_money_value, fmt_money_value_signed},
    icons::{CHEVRON_DOWN, CHEVRON_RIGHT},
    state::Beans,
    theme::Palette,
    ui::{badge, button, card, count, field, label, mono, scroll, strong},
};

const SCROLL: &str = "accounts-scroll";
const MULTI_SCROLL: &str = "accounts-multi-scroll";
const FILTER: &str = "accounts-filter";
const RULE: [f32; 4] = [0.0, 0.0, 1.0, 0.0];
const ROW_H: f32 = 45.0;

type Window = (u64, NaiveDate, NaiveDate, ConversionMode);
type MultiKey = (u64, Tab, ConversionMode);
type Report = Result<Rc<Tree>, String>;

#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
enum Tab {
    #[default]
    Balance,
    Income,
    Trial,
}

impl Tab {
    const ALL: [Self; 3] = [Self::Balance, Self::Income, Self::Trial];

    fn label(self) -> &'static str {
        match self {
            Self::Balance => "Balance Sheet",
            Self::Income => "Income Statement",
            Self::Trial => "Trial Balance",
        }
    }

    fn roots(self) -> &'static [AccountType] {
        use AccountType::{Assets, Equity, Expenses, Income, Liabilities};
        match self {
            Self::Balance => &[Assets, Liabilities, Equity],
            Self::Income => &[Income, Expenses],
            Self::Trial => &[],
        }
    }
}

#[derive(Default)]
struct Expansion {
    // None means use the default depth, or reveal matching paths while searching.
    uniform: Option<bool>,
    overrides: BTreeMap<String, bool>,
}

impl Expansion {
    fn open(&self, node: &TreeRow, searching: bool) -> bool {
        self.overrides
            .get(&node.account)
            .copied()
            .or(self.uniform)
            .unwrap_or(searching || node.depth == 0)
    }
}

pub struct AccountsUi {
    tab: Tab,
    pub multi_year: bool,
    pub selected_driver_account: Option<String>,
    hide_inactive: bool,
    filter: TextEdit,
    expansion: [Expansion; 3],
    search_expansion: Expansion,
    cache: RefCell<Cache>,
    multi_cache: RefCell<MultiCache>,
}

impl Default for AccountsUi {
    fn default() -> Self {
        Self {
            tab: Tab::Balance,
            multi_year: false,
            selected_driver_account: None,
            hide_inactive: true,
            filter: TextEdit::default(),
            expansion: Default::default(),
            search_expansion: Expansion::default(),
            cache: RefCell::new(Cache::default()),
            multi_cache: RefCell::new(MultiCache::default()),
        }
    }
}

impl AccountsUi {
    pub fn scene(&mut self, income: bool) {
        self.multi_year = false;
        self.selected_driver_account = None;
        self.tab = if income { Tab::Income } else { Tab::Balance };
        self.expansion[self.tab as usize] = Expansion::default();
        // Show each root's immediate children and one representative detail branch.
        let branch = if income {
            "Income:US"
        } else {
            "Assets:US"
        };
        self.expansion[self.tab as usize]
            .overrides
            .insert(branch.into(), true);
        self.invalidate_rows();
    }

    pub fn scene_multi_year(&mut self, account: Option<&str>) {
        self.tab = Tab::Income;
        self.multi_year = true;
        self.selected_driver_account = account.map(str::to_owned);
        self.filter = account.map_or_else(TextEdit::default, TextEdit::new);
        self.filter_changed();
    }

    fn searching(&self) -> bool {
        !self.filter.text.trim().is_empty()
    }

    fn active_expansion_mut(&mut self) -> &mut Expansion {
        if self.searching() {
            &mut self.search_expansion
        } else {
            &mut self.expansion[self.tab as usize]
        }
    }

    fn invalidate_rows(&mut self) {
        self.cache.get_mut().visible = None;
    }

    fn expand_all(&mut self, open: bool) {
        *self.active_expansion_mut() = Expansion {
            uniform: Some(open),
            overrides: BTreeMap::new(),
        };
        self.invalidate_rows();
    }

    fn filter_changed(&mut self) {
        self.search_expansion = Expansion::default();
        self.invalidate_rows();
    }
}

#[derive(Default)]
struct Cache {
    window: Option<Window>,
    reports: BTreeMap<(Tab, bool), Report>,
    visible: Option<Rc<Visible>>,
    version: u64,
}

#[derive(Default)]
struct MultiCache {
    key: Option<MultiKey>,
    version: u64,
    report: Option<Result<Rc<MultiYearReport>, String>>,
}

struct Tree {
    rows: Vec<TreeRow>,
    scale: f64,
}

struct TreeRow {
    account: String,
    search: String,
    depth: usize,
    parent: Option<usize>,
    end: usize,
    direct: Balances,
    total: Balances,
    delta: Option<Decimal>,
    closed: bool,
}

impl Tree {
    fn new(mut roots: Vec<AccountNode>, as_of: NaiveDate) -> Self {
        roots.sort_by_key(|root| AccountType::from_account(&root.account));
        let mut rows = Vec::new();
        for root in roots {
            flatten(root, None, 0, as_of, &mut rows);
        }
        let scale = rows
            .iter()
            .map(|r| r.total.value.to_f64().abs())
            .fold(0.0, f64::max);
        Self { rows, scale }
    }
}

fn flatten(
    node: AccountNode,
    parent: Option<usize>,
    depth: usize,
    as_of: NaiveDate,
    rows: &mut Vec<TreeRow>,
) {
    let index = rows.len();
    rows.push(TreeRow {
        search: node.account.to_lowercase(),
        account: node.account,
        depth,
        parent,
        end: index + 1,
        direct: node.direct,
        total: node.total,
        delta: node.delta,
        closed: node.closed.is_some_and(|d| d <= as_of),
    });
    for child in node.children {
        flatten(child, Some(index), depth + 1, as_of, rows);
    }
    rows[index].end = rows.len();
}

#[derive(Clone, Copy)]
struct VisibleRow {
    index: usize,
    branch: bool,
    open: bool,
}

struct Visible {
    tree: Rc<Tree>,
    rows: Vec<VisibleRow>,
    matching: usize,
    version: u64,
}

impl Visible {
    fn new(tree: Rc<Tree>, ui: &AccountsUi, version: u64) -> Self {
        let query = ui.filter.text.trim();
        let searching = !query.is_empty();
        let expansion = if searching {
            &ui.search_expansion
        } else {
            &ui.expansion[ui.tab as usize]
        };
        let included = searching.then(|| {
            let query = query.to_lowercase();
            let mut included = vec![false; tree.rows.len()];
            for (i, node) in tree.rows.iter().enumerate().rev() {
                if included[i] || node.search.contains(&query) {
                    included[i] = true;
                    if let Some(parent) = node.parent {
                        included[parent] = true;
                    }
                }
            }
            included
        });
        let matching = included.as_ref().map_or(tree.rows.len(), |hits| {
            hits.iter().filter(|&&hit| hit).count()
        });
        let mut rows = Vec::new();
        let mut i = 0;
        while i < tree.rows.len() {
            let node = &tree.rows[i];
            if let Some(hits) = &included
                && !hits[i]
            {
                i = node.end;
                continue;
            }
            let branch = node.end > i + 1
                && included
                    .as_ref()
                    .is_none_or(|hits| hits[i + 1..node.end].contains(&true));
            let open = branch && expansion.open(node, searching);
            rows.push(VisibleRow {
                index: i,
                branch,
                open,
            });
            i = if open { i + 1 } else { node.end };
        }
        Self {
            tree,
            rows,
            matching,
            version,
        }
    }
}

fn materialize(s: &Beans, from: NaiveDate, to: NaiveDate) -> Result<Rc<Visible>, String> {
    let ui = &s.accounts;
    let mut cache = ui.cache.borrow_mut();
    let window = (s.data.revision, from, to, s.conversion.clone());
    if cache.window.as_ref() != Some(&window) {
        cache.window = Some(window);
        cache.reports.clear();
        cache.visible = None;
    }
    if let Some(visible) = &cache.visible {
        return Ok(visible.clone());
    }
    let key = (ui.tab, ui.hide_inactive);
    let tree = cache
        .reports
        .entry(key)
        .or_insert_with(|| {
            s.data
                .store
                .account_tree_with_mode(
                    ui.tab.roots(),
                    from,
                    to,
                    &s.conversion,
                    ui.hide_inactive,
                )
                .map(|report| Rc::new(Tree::new(report.roots, to)))
                .map_err(|error| error.to_string())
        })
        .clone()?;
    cache.version = cache.version.wrapping_add(1);
    let visible = Rc::new(Visible::new(tree, ui, cache.version));
    cache.visible = Some(visible.clone());
    Ok(visible)
}

fn materialize_multi_year(s: &Beans) -> (Result<Rc<MultiYearReport>, String>, u64) {
    let ui = &s.accounts;
    let mut cache = ui.multi_cache.borrow_mut();
    let key = (s.data.revision, ui.tab, s.conversion.clone());
    if cache.key.as_ref() != Some(&key) {
        let res = s
            .data
            .store
            .multi_year_comparison(ui.tab.roots(), &[], &s.data.currency, &s.conversion)
            .map(Rc::new)
            .map_err(|e| e.to_string());
        cache.key = Some(key);
        cache.version = cache.version.wrapping_add(1);
        cache.report = Some(res);
    }
    (
        cache
            .report
            .clone()
            .expect("multi-year report materialized"),
        cache.version,
    )
}

#[derive(Clone, Copy)]
struct Columns {
    balance: f32,
    delta: f32,
    size: f32,
    inset: f32,
    gap: f32,
}

impl Columns {
    fn new(width: f32) -> Self {
        if width >= 690.0 {
            Self {
                balance: 167.0,
                delta: 152.0,
                size: 102.0,
                inset: 16.0,
                gap: 14.0,
            }
        } else if width >= 490.0 {
            Self {
                balance: 138.0,
                delta: 126.0,
                size: 55.0,
                inset: 12.0,
                gap: 9.0,
            }
        } else {
            Self {
                balance: 105.0,
                delta: 90.0,
                size: 21.0,
                inset: 8.0,
                gap: 5.0,
            }
        }
    }
}

pub fn view(s: &Beans, p: &Palette, width: f32) -> El {
    let (from, to) = s.window();
    let inset = if width >= 620.0 { 24.0 } else { 14.0 };
    let usable = (width - 2.0 * inset).max(0.0);
    let columns = Columns::new(usable);
    let ui = &s.accounts;
    let currency = s.active_currency();
    let conv_badge = match &s.conversion {
        ConversionMode::Market(_) => None,
        ConversionMode::AtCost(ccy) => Some(badge(
            format!("At Cost ({ccy})"),
            p.amber,
            p.amber.alpha(0.16),
        )),
        ConversionMode::Units => Some(badge("Units Mode", p.blue, p.blue.alpha(0.16))),
    };

    let heading = row()
        .w_full()
        .center_y()
        .gap(12.0)
        .flex_wrap()
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(4.0)
                .child(
                    row()
                        .gap(8.0)
                        .center_y()
                        .child(strong("Chart of accounts", 27.0, p.ink))
                        .children(conv_badge),
                )
                .child(
                    label(
                        if ui.multi_year {
                            "Multi-year comparison across active years with YoY variance and top driver payees."
                        } else {
                            "Account balances, changes and journal activity."
                        },
                        12.0,
                        p.secondary,
                    )
                    .wrap(),
                ),
        )
        .child(
            col()
                .gap(4.0)
                .child(strong(
                    if ui.multi_year {
                        "COMPARISON MODE"
                    } else if ui.tab == Tab::Income {
                        "REPORTING PERIOD"
                    } else {
                        "BALANCES AS OF"
                    },
                    10.0,
                    p.muted,
                ))
                .child(mono(
                    if ui.multi_year {
                        format!("Multi-Year · {currency}")
                    } else if ui.tab == Tab::Income {
                        format!("{from} to {to}")
                    } else {
                        to.to_string()
                    },
                    11.0,
                    p.secondary,
                )),
        );

    let mut tabs = row()
        .w_full()
        .center_y()
        .gap(6.0)
        .flex_wrap()
        .role("tablist");
    for tab in Tab::ALL {
        let selected = tab == ui.tab;
        tabs = tabs.child(
            button(
                p,
                format!("account-tab-{}", tab as usize),
                tab.label(),
                selected,
            )
            .role("tab")
            .checked(selected)
            .on_press_tx(move |s: &mut Beans, tx| {
                s.accounts.tab = tab;
                s.accounts.selected_driver_account = None;
                s.accounts.invalidate_rows();
                tx.scroll_to(SCROLL, 0.0, 0.0);
                tx.scroll_to(MULTI_SCROLL, 0.0, 0.0);
            }),
        );
    }
    tabs = tabs.child(spacer()).child(
        row()
            .key("accounts-mode-toggle")
            .role("radiogroup")
            .gap(4.0)
            .center_y()
            .child(
                button(p, "accounts-mode-single", "Single Period", !ui.multi_year).on_press_tx(
                    |s: &mut Beans, tx| {
                        s.accounts.multi_year = false;
                        tx.scroll_to(SCROLL, 0.0, 0.0);
                    },
                ),
            )
            .child(
                button(p, "accounts-mode-multi", "Multi-Year", ui.multi_year).on_press_tx(
                    |s: &mut Beans, tx| {
                        s.accounts.multi_year = true;
                        tx.scroll_to(MULTI_SCROLL, 0.0, 0.0);
                    },
                ),
            ),
    );

    if ui.multi_year {
        return multi_year_view(s, p, inset, usable, heading, tabs);
    }

    let data = materialize(s, from, to);
    let mut controls = row()
        .w_full()
        .center_y()
        .gap(7.0)
        .flex_wrap()
        .child(
            field(p, FILTER, &ui.filter, "Filter accounts...")
                .w(if width >= 620.0 { 202.0 } else { 176.0 })
                .label_static("Filter accounts")
                .on_edit(|s: &mut Beans| &mut s.accounts.filter)
                .on_input_change(|s: &mut Beans, tx| {
                    s.accounts.filter_changed();
                    tx.scroll_to(SCROLL, 0.0, 0.0);
                }),
        )
        .child(
            button(p, "accounts-active", "Hide inactive", ui.hide_inactive)
                .role("checkbox")
                .checked(ui.hide_inactive)
                .on_press_tx(|s: &mut Beans, tx| {
                    s.accounts.hide_inactive = !s.accounts.hide_inactive;
                    s.accounts.invalidate_rows();
                    tx.scroll_to(SCROLL, 0.0, 0.0);
                }),
        );
    for (open, name) in [(true, "Expand all"), (false, "Collapse all")] {
        controls = controls.child(button(p, name, name, false).on_press_tx(
            move |s: &mut Beans, tx| {
                s.accounts.expand_all(open);
                tx.scroll_to(SCROLL, 0.0, 0.0);
            },
        ));
    }

    let col_unit = match &s.conversion {
        ConversionMode::Units => "UNITS",
        _ => currency,
    };
    let table = col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .min_w(0.0)
        .radius(10.0)
        .fill(p.surface)
        .border(1.0, p.hairline)
        .child(table_head(p, columns, col_unit, ui.tab));
    let table = match &data {
        Ok(visible) if !visible.rows.is_empty() => {
            let keys = visible.clone();
            let content = visible.clone();
            let p = *p;
            let currency = currency.to_owned();
            let list = col()
                .key("accounts-rows")
                .w_full()
                .growth(GrowthSpec::default())
                .virtual_rows::<Beans>(
                    visible.rows.len(),
                    ROW_H,
                    move |_, i| Cow::Owned(keys.tree.rows[keys.rows[i].index].account.clone()),
                    move |_, i| account_row(&content, i, &p, columns, &currency),
                )
                .virtual_rows_version(visible.version);
            table.child(scroll(&p, SCROLL, list))
        }
        Ok(_) => table.child(empty(
            p,
            "No matching accounts",
            if ui.searching() {
                "Try a different account name or show inactive accounts."
            } else {
                "No accounts in this statement and reporting period."
            },
        )),
        Err(error) => table.child(empty(p, "Could not load accounts", error)),
    };
    let status = data.as_ref().map_or_else(
        |_| "Statement unavailable".into(),
        |visible| {
            if ui.searching() {
                format!(
                    "{} shown · {} matching paths",
                    count(visible.rows.len()),
                    count(visible.matching)
                )
            } else {
                format!(
                    "{} shown · {} in statement",
                    count(visible.rows.len()),
                    count(visible.matching)
                )
            }
        },
    );
    col()
        .key("accounts-workspace")
        .w_full()
        .h_full()
        .min_h(0.0)
        .min_w(0.0)
        .padding(inset)
        .gap(12.0)
        .child(heading)
        .child(tabs)
        .child(controls)
        .child(table)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .flex_wrap()
                .child(mono(status, 10.0, p.muted).grow(1.0))
                .child(label(
                    "Select an account to see its journal entries.",
                    11.0,
                    p.muted,
                )),
        )
}

fn table_head(p: &Palette, c: Columns, currency: &str, tab: Tab) -> El {
    let heading = |name, width| right(strong(name, 10.0, p.secondary), width);
    let kind = if tab == Tab::Income {
        "PERIOD TOTAL"
    } else {
        "SUBTREE BALANCE"
    };
    row()
        .w_full()
        .h(33.0)
        .px(c.inset)
        .gap(c.gap)
        .center_y()
        .border_sides(RULE, p.hairline)
        .child(
            strong("ACCOUNT TREE", 10.0, p.secondary)
                .grow(1.0)
                .min_w(0.0),
        )
        .child(right(
            strong(format!("{kind} · {currency}"), 10.0, p.secondary).truncate(),
            c.balance,
        ))
        .child(heading(
            if c.delta >= 120.0 {
                "PRIOR PERIOD Δ"
            } else {
                "PRIOR Δ"
            },
            c.delta,
        ))
        .child(
            heading(
                if c.size >= 100.0 {
                    "RELATIVE SIZE"
                } else {
                    "SIZE"
                },
                c.size,
            )
            .help("Magnitude relative to the largest priced account balance in this statement"),
        )
}

fn account_row(visible: &Visible, i: usize, p: &Palette, c: Columns, currency: &str) -> El {
    let item = visible.rows[i];
    let n = &visible.tree.rows[item.index];
    let root = n.depth == 0;
    let fg = if n.closed { p.muted } else { p.ink };
    let segment = n.account.rsplit(':').next().unwrap_or(&n.account);
    let branch = if item.branch {
        let account = n.account.clone();
        row()
            .key("twisty")
            .size(22.0, 26.0)
            .center()
            .radius(4.0)
            .hover(p.surface2)
            .cursor(Cursor::Pointer)
            .focusable(true)
            .press_on_return()
            .focus_ring(1.0, 0.0, p.blue)
            .expanded(item.open)
            .label(format!(
                "{} {}",
                if item.open { "Collapse" } else { "Expand" },
                n.account
            ))
            .child(
                icon(
                    if item.open {
                        &CHEVRON_DOWN
                    } else {
                        &CHEVRON_RIGHT
                    },
                    12.0,
                )
                .color(if root { p.accent } else { p.secondary })
                .a11y_hidden(),
            )
            .on_press(move |s: &mut Beans| {
                s.accounts
                    .active_expansion_mut()
                    .overrides
                    .insert(account.clone(), !item.open);
                s.accounts.invalidate_rows();
            })
    } else {
        row()
            .size(22.0, 26.0)
            .center()
            .child(el().size(4.0, 4.0).radius(2.0).fill(p.edge))
    };
    let mut account = row().grow(1.0).min_w(0.0).h_full().center_y().gap(4.0);
    let indent_step = if c.size <= 21.0 { 8.0 } else { 12.0 };
    for _ in 0..n.depth.min(if c.size <= 21.0 { 3 } else { 6 }) {
        account = account.child(
            row()
                .size(indent_step - 4.0, ROW_H)
                .center()
                .child(el().w(1.0).h_full().fill(p.hairline)),
        );
    }
    let name = if root || item.branch {
        strong(segment, 13.0, fg)
    } else {
        label(segment, 13.0, fg)
    };
    account = account
        .child(branch)
        .child(name.truncate().min_w(0.0).help(n.account.clone()));
    if c.size >= 55.0 {
        let mut secondary = n
            .total
            .units
            .iter()
            .filter(|(commodity, _)| commodity.as_str() != currency);
        if let Some((commodity, units)) = secondary.next() {
            let extra = secondary.count();
            let caption = if extra == 0 {
                commodity.clone()
            } else {
                format!("{commodity} +{extra}")
            };
            let help = if extra == 0 {
                format!("{} {commodity}", units.format_display(0))
            } else {
                inventory(&n.total)
            };
            account = account.child(
                row()
                    .px(5.0)
                    .h(18.0)
                    .min_w(24.0)
                    .center()
                    .radius(4.0)
                    .fill(p.surface2)
                    .help(help)
                    .child(mono(caption, 9.0, p.secondary).truncate()),
            );
        }
    }

    let partial = n.total.unpriced_commodities > 0;
    let amount = if partial && n.total.unpriced_commodities == n.total.units.len() {
        "Unpriced".into()
    } else {
        fmt_money_value(n.total.value, currency)
    };
    let direct_known =
        n.direct.units.is_empty() || n.direct.units.len() > n.direct.unpriced_commodities;
    let direct = if partial {
        Some((
            format!("{} unpriced", count(n.total.unpriced_commodities)),
            p.amber,
        ))
    } else if n.end > item.index + 1 && !n.direct.units.is_empty() {
        Some((
            format!("Direct {}", fmt_money_value(n.direct.value, currency)),
            p.secondary,
        ))
    } else {
        None
    };
    let direct_help = if direct_known {
        fmt_money_value(n.direct.value, currency)
    } else {
        "Unpriced".into()
    };
    let mut monetary = col().w(c.balance).justify_center().items_end().gap(1.0)
        .help(format!("Subtree balance: {amount} {currency}{}\nSubtree units: {}\nDirect balance: {direct_help} {currency}{}",
            if partial { " (priced subtotal where available)" } else { "" },
            inventory(&n.total),
            if n.direct.unpriced_commodities > 0 && direct_known { " (priced subtotal)" } else { "" }))
        .child(mono(amount, if c.size <= 21.0 { 11.0 } else { 12.0 }, if partial { p.amber } else { fg }).truncate());
    if let Some((text, color)) = direct {
        monetary = monetary.child(label(text, 9.0, color).truncate());
    }
    let (delta, delta_color) = delta_display(&n.account, n.delta, currency, p);
    let bar = if visible.tree.scale > 0.0 {
        (n.total.value.to_f64().abs() / visible.tree.scale) as f32
    } else {
        0.0
    };
    let track = row().w(c.size).h(4.0).radius(2.0).fill(p.hairline);
    let track = if bar > 0.0 {
        track.child(el().w(c.size * bar).h_full().radius(2.0).fill(if root {
            p.accent
        } else {
            p.accent.alpha(0.62)
        }))
    } else {
        track
    };
    let path = n.account.clone();
    row()
        .w_full()
        .h(ROW_H)
        .px(c.inset)
        .gap(c.gap)
        .center_y()
        .border_sides(RULE, p.hairline)
        .fill(if root { p.surface2 } else { p.surface })
        .hover(if root { p.tint } else { p.surface2 })
        .cursor(Cursor::Pointer)
        .focusable(true)
        .press_on_return()
        .focus_ring(1.0, 0.0, p.blue)
        .label(format!("See journal for {}", n.account))
        .on_press(move |s: &mut Beans| s.journal_account(path.clone()))
        .child(account)
        .child(monetary)
        .child(
            right(
                mono(
                    &delta,
                    if c.size <= 21.0 { 10.0 } else { 11.0 },
                    delta_color,
                )
                .truncate(),
                c.delta,
            )
            .help(if n.delta.is_some() {
                format!("Prior period change: {delta} {currency}")
            } else {
                "Prior period change is unavailable when either period is missing prices".into()
            }),
        )
        .child(track)
}

fn delta_display(
    account: &str,
    delta: Option<Decimal>,
    currency: &str,
    p: &Palette,
) -> (String, Color) {
    use std::cmp::Ordering::{Greater, Less};

    let Some(delta) = delta else {
        return ("Unavailable".into(), p.muted);
    };
    let direction = delta.cmp(&Decimal::ZERO);
    let color = match (AccountType::from_account(account), direction) {
        (Some(AccountType::Assets | AccountType::Liabilities), Greater)
        | (Some(AccountType::Income | AccountType::Expenses), Less) => p.green,
        (Some(AccountType::Assets | AccountType::Liabilities), Less)
        | (Some(AccountType::Income | AccountType::Expenses), Greater) => p.red,
        _ => p.muted,
    };
    (fmt_money_value_signed(delta, currency), color)
}

fn inventory(balances: &Balances) -> String {
    if balances.units.is_empty() {
        "None".into()
    } else {
        balances
            .units
            .iter()
            .map(|(currency, units)| format!("{} {currency}", units.format_display(0)))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

fn right(e: El, width: f32) -> El {
    row().w(width).min_w(0.0).center_y().justify_end().child(e)
}

fn empty(p: &Palette, title: &str, message: &str) -> El {
    col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .center()
        .gap(6.0)
        .padding(20.0)
        .child(strong(title, 15.0, p.ink))
        .child(label(message, 12.0, p.secondary).wrap())
}

fn format_units_compact(inv: &Inventory) -> String {
    if inv.is_empty() {
        return "0".to_owned();
    }
    let mut iter = inv.iter().filter(|(_, amt)| !amt.is_zero());
    let Some((ccy, &num)) = iter.next() else {
        return "0".to_owned();
    };
    let rest = iter.count();
    let head = format!("{} {ccy}", fmt_money_value(num, ccy));
    if rest == 0 {
        head
    } else {
        format!("{head} +{rest}")
    }
}

fn multi_year_view(
    s: &Beans,
    p: &Palette,
    inset: f32,
    usable: f32,
    heading: El,
    tabs: El,
) -> El {
    let (report_res, version) = materialize_multi_year(s);
    let ui = &s.accounts;
    let currency = s.active_currency().to_owned();
    let units_mode = matches!(s.conversion, ConversionMode::Units);

    let controls = row()
        .w_full()
        .center_y()
        .gap(7.0)
        .flex_wrap()
        .child(
            field(p, FILTER, &ui.filter, "Filter accounts...")
                .w(if usable >= 580.0 { 220.0 } else { 176.0 })
                .label_static("Filter accounts")
                .on_edit(|s: &mut Beans| &mut s.accounts.filter)
                .on_input_change(|s: &mut Beans, tx| {
                    s.accounts.filter_changed();
                    tx.scroll_to(MULTI_SCROLL, 0.0, 0.0);
                }),
        )
        .child(spacer())
        .child(label(
            "Click any account's YoY delta to inspect Top Driver Payees.",
            11.0,
            p.muted,
        ));

    let (table_el, driver_panel, status_text) = match report_res {
        Ok(report) => {
            let query = ui.filter.text.trim().to_lowercase();
            let filtered_indices: Vec<usize> = if query.is_empty() {
                (0..report.rows.len()).collect()
            } else {
                report
                    .rows
                    .iter()
                    .enumerate()
                    .filter(|(_, r)| r.account.to_lowercase().contains(&query))
                    .map(|(i, _)| i)
                    .collect()
            };
            let year_count = report.years.len().max(1);
            let gap = if usable >= 780.0 { 10.0 } else { 6.0 };
            let pad = if usable >= 780.0 { 16.0 } else { 10.0 };
            let year_w = ((usable * 0.12).clamp(84.0, 126.0))
                .min(((usable - 240.0) / (year_count as f32 + 1.2)).max(68.0));
            let delta_w = (year_w + 18.0).clamp(98.0, 144.0);

            let mut head = row()
                .w_full()
                .h(33.0)
                .px(pad)
                .gap(gap)
                .center_y()
                .border_sides(RULE, p.hairline)
                .child(
                    strong("ACCOUNT", 10.0, p.secondary)
                        .grow(1.0)
                        .min_w(0.0),
                );
            for &y in &report.years {
                head = head.child(right(mono(y.to_string(), 10.5, p.secondary), year_w));
            }
            let yoy_label = if report.years.len() >= 2 {
                let prev = report.years[report.years.len() - 2];
                let curr = report.years[report.years.len() - 1];
                format!("YoY ({prev}->{curr})")
            } else {
                "YoY DELTA".to_owned()
            };
            head = head.child(right(strong(yoy_label, 10.0, p.accent), delta_w));

            let selected_acct = ui.selected_driver_account.clone();
            let selected_row = selected_acct
                .as_deref()
                .and_then(|acct| report.rows.iter().find(|r| r.account == acct));
            let driver_panel = selected_row.map(|row_data| {
                driver_payees_panel(p, row_data, &report.years, &currency)
            });

            let status = format!(
                "{} accounts across {} years · {:.1} ms",
                count(filtered_indices.len()),
                report.years.len(),
                report.elapsed_us as f64 / 1000.0
            );

            let table = col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .min_w(0.0)
                .radius(10.0)
                .fill(p.surface)
                .border(1.0, p.hairline)
                .child(head);

            let table = if filtered_indices.is_empty() {
                table.child(empty(
                    p,
                    "No matching accounts",
                    "Try a different filter or switch statements.",
                ))
            } else {
                let indices = Rc::new(filtered_indices);
                let indices_keys = indices.clone();
                let report_keys = report.clone();
                let report_rows = report.clone();
                let pal = *p;
                let ccy = currency.clone();
                let sel = selected_acct.clone();
                let list = col()
                    .key("accounts-multi-rows")
                    .w_full()
                    .growth(GrowthSpec::default())
                    .virtual_rows::<Beans>(
                        indices.len(),
                        ROW_H,
                        move |_, i| {
                            Cow::Owned(report_keys.rows[indices_keys[i]].account.clone())
                        },
                        move |_, i| {
                            let row_data = &report_rows.rows[indices[i]];
                            let is_sel = sel.as_deref() == Some(row_data.account.as_str());
                            multi_year_row(
                                row_data,
                                &pal,
                                pad,
                                gap,
                                year_w,
                                delta_w,
                                &ccy,
                                units_mode,
                                is_sel,
                            )
                        },
                    )
                    .virtual_rows_version((version, selected_acct.clone(), query));
                table.child(scroll(&pal, MULTI_SCROLL, list))
            };
            (table, driver_panel, status)
        }
        Err(error) => (
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .radius(10.0)
                .fill(p.surface)
                .border(1.0, p.hairline)
                .child(empty(p, "Multi-year comparison unavailable", &error)),
            None,
            "Multi-year comparison unavailable".to_owned(),
        ),
    };

    col()
        .key("accounts-workspace")
        .w_full()
        .h_full()
        .min_h(0.0)
        .min_w(0.0)
        .padding(inset)
        .gap(10.0)
        .child(heading)
        .child(tabs)
        .child(controls)
        .child(table_el)
        .children(driver_panel)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .flex_wrap()
                .child(mono(status_text, 10.0, p.muted).grow(1.0))
                .child(label(
                    "Click an account name to open its journal; click YoY delta for top driver payees.",
                    11.0,
                    p.muted,
                )),
        )
}

#[allow(clippy::too_many_arguments)]
fn multi_year_row(
    r: &MultiYearRow,
    p: &Palette,
    pad: f32,
    gap: f32,
    year_w: f32,
    delta_w: f32,
    currency: &str,
    units_mode: bool,
    selected_driver: bool,
) -> El {
    let root = r.depth == 0;
    let segment = r.account.rsplit(':').next().unwrap_or(&r.account);
    let mut name_box = row().grow(1.0).min_w(0.0).h_full().center_y().gap(4.0);
    for _ in 0..r.depth.min(5) {
        name_box = name_box.child(
            row()
                .size(10.0, ROW_H)
                .center()
                .child(el().w(1.0).h_full().fill(p.hairline)),
        );
    }
    let acct_for_drill = r.account.clone();
    let name_label = if root {
        strong(segment, 13.0, p.accent)
    } else if r.depth == 1 {
        strong(segment, 12.5, p.ink)
    } else {
        label(segment, 12.5, p.ink)
    };
    name_box = name_box
        .child(name_label.truncate().min_w(0.0).help(r.account.clone()))
        .role("button")
        .cursor(Cursor::Pointer)
        .on_press(move |s: &mut Beans| s.journal_account(acct_for_drill.clone()));

    let mut line = row()
        .w_full()
        .h(ROW_H)
        .px(pad)
        .gap(gap)
        .center_y()
        .fill(if selected_driver {
            p.tint
        } else if root {
            p.surface2.alpha(0.55)
        } else {
            p.surface
        })
        .hover_fill(if selected_driver { p.tint } else { p.surface2 })
        .border_sides(RULE, p.hairline)
        .child(name_box);

    let last_idx = r.values_by_year.len().saturating_sub(1);
    for (idx, val) in r.values_by_year.iter().enumerate() {
        let cell_text = if units_mode {
            r.units_by_year
                .get(idx)
                .map(format_units_compact)
                .unwrap_or_else(|| "0".to_owned())
        } else if val.is_zero() {
            "-".to_owned()
        } else {
            fmt_money_value(*val, currency)
        };
        let color = if val.is_zero() {
            p.muted
        } else if idx == last_idx {
            p.ink
        } else {
            p.secondary
        };
        line = line.child(right(mono(cell_text, 11.5, color).truncate(), year_w));
    }

    let (delta_text, delta_color) = if units_mode {
        ("-".to_owned(), p.muted)
    } else {
        delta_display(&r.account, Some(r.latest_delta), currency, p)
    };
    let has_drivers = !r.top_driver_payees.is_empty();
    let acct_for_driver = r.account.clone();
    let delta_btn = row()
        .key(format!("yoy-driver-{}", r.account))
        .role("button")
        .focusable(true)
        .press_on_return()
        .w(delta_w)
        .h(26.0)
        .px(7.0)
        .center_y()
        .justify_end()
        .gap(4.0)
        .radius(5.0)
        .fill(if selected_driver {
            p.accent.alpha(0.22)
        } else if has_drivers {
            delta_color.alpha(0.11)
        } else {
            Color::TRANSPARENT
        })
        .hover_fill(delta_color.alpha(0.18))
        .cursor(Cursor::Pointer)
        .help(if has_drivers {
            format!(
                "Inspect top {} driver payees for {}",
                r.top_driver_payees.len(),
                r.account
            )
        } else {
            format!("No payee variance drivers for {}", r.account)
        })
        .on_press(move |s: &mut Beans| {
            if s.accounts.selected_driver_account.as_deref() == Some(acct_for_driver.as_str()) {
                s.accounts.selected_driver_account = None;
            } else {
                s.accounts.selected_driver_account = Some(acct_for_driver.clone());
            }
        })
        .child(mono(delta_text, 11.5, delta_color).truncate());

    line.child(delta_btn)
}

fn driver_payees_panel(
    p: &Palette,
    r: &MultiYearRow,
    years: &[i32],
    currency: &str,
) -> El {
    let span_label = if years.len() >= 2 {
        format!("{} vs {}", years[years.len() - 2], years[years.len() - 1])
    } else {
        "Latest YoY".to_owned()
    };
    let acct_drill = r.account.clone();
    let header = row()
        .w_full()
        .center_y()
        .gap(8.0)
        .child(strong("Top Driver Payees", 13.0, p.ink))
        .child(mono(r.account.clone(), 11.5, p.accent).truncate())
        .child(badge(span_label, p.secondary, p.surface2))
        .child(badge(
            fmt_money_signed(r.latest_delta, currency),
            delta_display(&r.account, Some(r.latest_delta), currency, p).1,
            p.surface2,
        ))
        .child(spacer())
        .child(
            button(p, "driver-open-account", "Open Account Journal", false)
                .h(24.0)
                .px(8.0)
                .on_press(move |s: &mut Beans| s.journal_account(acct_drill.clone())),
        )
        .child(
            button(p, "driver-close", "Close", false)
                .h(24.0)
                .px(8.0)
                .on_press(|s: &mut Beans| s.accounts.selected_driver_account = None),
        );

    let body = if r.top_driver_payees.is_empty() {
        label(
            "No payee-level variance recorded for this account between the last two active years.",
            12.0,
            p.secondary,
        )
    } else {
        let mut chips = row().w_full().min_w(0.0).gap(8.0).flex_wrap();
        for (payee, delta) in &r.top_driver_payees {
            let payee_click = payee.clone();
            let (_, color) = delta_display(&r.account, Some(*delta), currency, p);
            chips = chips.child(
                row()
                    .key(format!("driver-payee-{payee}"))
                    .role("button")
                    .focusable(true)
                    .press_on_return()
                    .h(30.0)
                    .px(10.0)
                    .gap(8.0)
                    .center_y()
                    .radius(6.0)
                    .fill(p.surface2)
                    .hover_fill(p.tint)
                    .border(1.0, p.hairline)
                    .cursor(Cursor::Pointer)
                    .help(format!("Drill into Journal for payee '{payee}'"))
                    .on_press(move |s: &mut Beans| s.journal_payee(payee_click.clone()))
                    .child(strong(payee.clone(), 12.0, p.ink))
                    .child(mono(fmt_money_signed(*delta, currency), 11.5, color)),
            );
        }
        chips
    };

    card(p)
        .key("accounts-driver-payees")
        .padding(12.0)
        .gap(8.0)
        .child(header)
        .child(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prior_variance_colors_follow_the_account_without_flipping_ledger_signs() {
        let p = Palette::new(false);
        let positive = Decimal::parse_str("20.126").unwrap();
        let negative = Decimal::parse_str("-20.126").unwrap();
        for (account, up, down) in [
            ("Assets:Bank:Checking", p.green, p.red),
            ("Liabilities:Mortgage", p.green, p.red),
            ("Income:Household", p.red, p.green),
            ("Expenses:Family", p.red, p.green),
            ("Equity:Opening", p.muted, p.muted),
        ] {
            assert_eq!(
                delta_display(account, Some(positive), "USD", &p),
                ("+20.13".to_owned(), up)
            );
            assert_eq!(
                delta_display(account, Some(negative), "USD", &p),
                ("−20.13".to_owned(), down)
            );
        }
    }

    #[test]
    fn prior_variance_distinguishes_zero_unpriced_and_sub_cent_changes() {
        let p = Palette::new(false);
        let account = "Income:Household";
        assert_eq!(
            delta_display(account, Some(Decimal::ZERO), "USD", &p),
            ("0.00".to_owned(), p.muted)
        );
        assert_eq!(
            delta_display(account, None, "USD", &p),
            ("Unavailable".to_owned(), p.muted)
        );
        assert_eq!(
            delta_display(
                account,
                Some(Decimal::parse_str("-0.004").unwrap()),
                "USD",
                &p
            ),
            ("−0.00".to_owned(), p.green)
        );
        assert_eq!(
            delta_display(
                account,
                Some(Decimal::parse_str("-0.004").unwrap()),
                "VTSAX",
                &p
            ),
            ("−0.004".to_owned(), p.green)
        );
    }
}
