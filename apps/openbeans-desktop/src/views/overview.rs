use std::cell::RefCell;

use chrono::NaiveDate;
use num_bigint::BigUint;
use openbeans_core::{Amount, Decimal};
use openbeans_store::{
    BudgetReport, BudgetRow, CashflowSeries, ConversionMode, ExpenseReport, JournalFilter,
    NetWorthSeries, SankeyData, TreemapNode,
};
use rune::{Color, Cursor, El, Shape, canvas, col, el, row, spacer};

use crate::charts::{
    self, fmt_money, fmt_money_signed, fmt_money_value, fmt_pct_ratio, fmt_percent,
    fmt_signed_pct_delta,
};
use crate::state::{Beans, Workspace};
use crate::theme::Palette;
use crate::ui;

const SEP: &str = " \u{00b7} ";
const RECENT_LIMIT: usize = 8;
const BUDGET_PREVIEW_LIMIT: usize = 2;

#[derive(Clone, PartialEq, Eq)]
struct CacheKey {
    revision: u64,
    from: NaiveDate,
    to: NaiveDate,
    currency: String,
    conversion: ConversionMode,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OverviewMode {
    #[default]
    Trends,
    Sankey,
    Treemap,
}

impl OverviewMode {
    const ALL: [Self; 3] = [Self::Trends, Self::Sankey, Self::Treemap];

    const fn label(self) -> &'static str {
        match self {
            Self::Trends => "Trends",
            Self::Sankey => "Cashflow Sankey",
            Self::Treemap => "Expense Treemap",
        }
    }

    const fn key(self) -> &'static str {
        match self {
            Self::Trends => "ov-mode-trends",
            Self::Sankey => "ov-mode-sankey",
            Self::Treemap => "ov-mode-treemap",
        }
    }
}

#[derive(Clone)]
struct RecentTxn {
    id: i64,
    date: NaiveDate,
    entry_order: i64,
    flag: char,
    title: String,
    subtitle: String,
    amount: Option<Amount>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NwDelta {
    Exact {
        delta: Decimal,
        base: Decimal,
        prior_date: NaiveDate,
    },
    Unpriced {
        prior_unpriced: usize,
        latest_unpriced: usize,
    },
    Unavailable,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BudgetStatus {
    Over {
        target: Decimal,
    },
    NearLimit {
        target: Decimal,
    },
    OnTrack {
        target: Decimal,
    },
    MissingTargetPrice,
    PartialActual {
        target: Option<Decimal>,
        unpriced: usize,
    },
    InvalidTarget,
}

struct OverviewCache {
    net_worth: NetWorthSeries,
    cashflow: CashflowSeries,
    expenses: ExpenseReport,
    sankey: SankeyData,
    treemap: TreemapNode,
    budgets: BudgetReport,
    recent: Vec<RecentTxn>,
    nw_latest: Option<Decimal>,
    nw_latest_unpriced: usize,
    nw_delta: NwDelta,
    assets_latest: Option<Decimal>,
    liabilities_latest: Option<Decimal>,
    period_income: Decimal,
    period_expenses: Decimal,
    period_net: Decimal,
    avg_income: Option<Decimal>,
    avg_expenses: Option<Decimal>,
    avg_net: Option<Decimal>,
    cf_unpriced: usize,
    months_count: usize,
    unpriced_count: usize,
    query_us: u64,
}

struct CachedOverview {
    key: CacheKey,
    result: Result<OverviewCache, String>,
}

/// UI state and revision-keyed rollup cache for the Overview workspace.
#[derive(Default)]
pub struct OverviewUi {
    pub mode: OverviewMode,
    pub nw_hover: Option<usize>,
    pub cf_hover: Option<usize>,
    pub cf_page: usize,
    pub exp_hover: Option<usize>,
    cache: RefCell<Option<CachedOverview>>,
}

impl OverviewUi {
    /// Sets the active Overview visualization mode (`Trends`, `Sankey`, `Treemap`).
    pub fn set_mode(&mut self, mode: OverviewMode) {
        self.mode = mode;
    }

    /// Clears all chart hover selections (useful for clean scene captures).
    pub fn clear_hover(&mut self) {
        self.nw_hover = None;
        self.cf_hover = None;
        self.cf_page = 0;
        self.exp_hover = None;
    }

    fn ensure_cache(&self, s: &Beans, from: NaiveDate, to: NaiveDate) {
        let key = CacheKey {
            revision: s.data.revision,
            from,
            to,
            currency: s.active_currency().to_owned(),
            conversion: s.conversion.clone(),
        };
        let needs_rebuild = self
            .cache
            .borrow()
            .as_ref()
            .is_none_or(|cached| cached.key != key);
        if needs_rebuild {
            let result = build_cache(s, &key);
            *self.cache.borrow_mut() = Some(CachedOverview { key, result });
        }
    }
}

fn build_cache(s: &Beans, key: &CacheKey) -> Result<OverviewCache, String> {
    let store = &s.data.store;
    let currency = key.currency.as_str();

    let net_worth = store
        .net_worth_series(key.from, key.to, currency)
        .map_err(|e| format!("Net worth rollup failed: {e}"))?;

    let nw_prior = match key.from.pred_opt() {
        Some(prior_date) => Some((
            prior_date,
            store
                .net_worth_series(prior_date, prior_date, currency)
                .map_err(|e| format!("Opening net worth rollup failed: {e}"))?,
        )),
        None => None,
    };

    let cashflow = store
        .monthly_cashflow_series(key.from, key.to, currency)
        .map_err(|e| format!("Cashflow rollup failed: {e}"))?;

    let expenses = store
        .top_expense_categories(key.from, key.to, currency, usize::MAX)
        .map_err(|e| format!("Top expense categories rollup failed: {e}"))?;

    let sankey = store
        .cashflow_sankey(key.from, key.to, currency)
        .map_err(|e| format!("Cashflow Sankey rollup failed: {e}"))?;

    let treemap = store
        .expense_treemap(key.from, key.to, currency, 3)
        .map_err(|e| format!("Expense treemap rollup failed: {e}"))?;

    let budget_month = key.to.format("%Y-%m").to_string();
    let budgets = store
        .budget_progress(&budget_month, currency)
        .map_err(|e| format!("Budget progress rollup failed: {e}"))?;

    let filter = JournalFilter {
        date_from: Some(key.from),
        date_to: Some(key.to),
        ..JournalFilter::default()
    };
    let page = store
        .query_journal_page(&filter, RECENT_LIMIT, 0)
        .map_err(|e| format!("Recent transactions query failed: {e}"))?;
    let ids: Vec<_> = page.rows.iter().map(|row| row.id).collect();
    let display = store
        .journal_display_rows(&ids, &filter)
        .map_err(|e| format!("Recent posting projection failed: {e}"))?;

    let mut query_us = net_worth
        .elapsed_us
        .saturating_add(cashflow.elapsed_us)
        .saturating_add(expenses.elapsed_us)
        .saturating_add(sankey.elapsed_us)
        .saturating_add(budgets.elapsed_us)
        .saturating_add(page.elapsed_us)
        .saturating_add(display.elapsed_us);
    if let Some((_, prior_series)) = &nw_prior {
        query_us = query_us.saturating_add(prior_series.elapsed_us);
    }

    let mut recent = Vec::with_capacity(display.value.len());
    for row in display.value {
        let r = row.transaction;
        let (account, amount) = match row.posting {
            Some((account, amount)) => (Some(account), Some(amount)),
            None => (r.accounts.into_iter().next(), None),
        };
        let title = r
            .payee
            .as_deref()
            .filter(|p| !p.trim().is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| {
                if r.narration.trim().is_empty() {
                    "(Untitled transaction)".to_owned()
                } else {
                    r.narration.clone()
                }
            });
        let category = account.as_deref().map(compact_account);
        let subtitle = match (
            r.payee.as_deref().filter(|p| !p.trim().is_empty()),
            category,
        ) {
            (Some(_), Some(cat)) if !r.narration.trim().is_empty() => {
                format!("{}{SEP}{cat}", r.narration)
            }
            (Some(_), None) => r.narration.clone(),
            (_, Some(cat)) => cat,
            (None, None) => String::new(),
        };
        recent.push(RecentTxn {
            id: r.id,
            date: r.date,
            entry_order: r.entry_order,
            flag: r.flag,
            title,
            subtitle,
            amount,
        });
    }

    let latest_pt = net_worth.points.last();
    let nw_latest = latest_pt.map(|pt| pt.net_worth);
    let nw_latest_unpriced = latest_pt.map_or(0, |pt| pt.unpriced_commodities);
    let assets_latest = latest_pt.map(|pt| pt.assets);
    let liabilities_latest = latest_pt.map(|pt| pt.liabilities);

    let nw_delta = match (
        nw_prior
            .as_ref()
            .and_then(|(d, series)| series.points.last().map(|pt| (*d, pt))),
        latest_pt,
    ) {
        (Some((prior_date, prior)), Some(latest))
            if prior.unpriced_commodities == 0 && latest.unpriced_commodities == 0 =>
        {
            let delta = latest
                .net_worth
                .checked_sub(prior.net_worth)
                .map_err(|e| format!("Net worth delta overflow: {e}"))?;
            NwDelta::Exact {
                delta,
                base: prior.net_worth,
                prior_date,
            }
        }
        (Some((_, prior)), Some(latest)) => NwDelta::Unpriced {
            prior_unpriced: prior.unpriced_commodities,
            latest_unpriced: latest.unpriced_commodities,
        },
        _ => NwDelta::Unavailable,
    };

    let mut period_income = Decimal::ZERO;
    let mut period_expenses = Decimal::ZERO;
    let mut cf_unpriced = 0usize;
    for pt in &cashflow.points {
        period_income = period_income
            .checked_add(pt.income)
            .map_err(|e| format!("Period income sum overflow: {e}"))?;
        period_expenses = period_expenses
            .checked_add(pt.expenses)
            .map_err(|e| format!("Period expenses sum overflow: {e}"))?;
        cf_unpriced = cf_unpriced.max(pt.unpriced_commodities);
    }
    let period_net = period_income
        .checked_sub(period_expenses)
        .map_err(|e| format!("Period net savings overflow: {e}"))?;

    let months_count = cashflow.points.len().max(net_worth.points.len());
    let avg_income = monthly_avg(period_income, months_count)?;
    let avg_expenses = monthly_avg(period_expenses, months_count)?;
    let avg_net = monthly_avg(period_net, months_count)?;

    let budget_unpriced = budgets
        .rows
        .iter()
        .map(|b| b.unpriced_commodities)
        .max()
        .unwrap_or(0);
    let unpriced_count = nw_latest_unpriced
        .max(cf_unpriced)
        .max(expenses.unpriced_commodities)
        .max(budget_unpriced);

    Ok(OverviewCache {
        net_worth,
        cashflow,
        expenses,
        sankey,
        treemap,
        budgets,
        recent,
        nw_latest,
        nw_latest_unpriced,
        nw_delta,
        assets_latest,
        liabilities_latest,
        period_income,
        period_expenses,
        period_net,
        avg_income,
        avg_expenses,
        avg_net,
        cf_unpriced,
        months_count,
        unpriced_count,
        query_us,
    })
}

/// Renders Workspace 1: Overview.
pub fn view(s: &Beans, p: &Palette, width: f32) -> El {
    let (from, to) = s.window();
    s.overview.ensure_cache(s, from, to);

    let cache_ref = s.overview.cache.borrow();
    let Some(cached) = cache_ref.as_ref() else {
        return col().w_full().h_full().center().child(ui::label(
            "Loading overview...",
            13.0,
            p.muted,
        ));
    };

    let safe_w = if width.is_finite() {
        width.clamp(320.0, 2600.0)
    } else {
        1120.0
    };
    let pad_x = if safe_w < 720.0 { 16.0 } else { 20.0 };

    let cache = match &cached.result {
        Ok(data) => data,
        Err(err) => {
            return render_error_state(p, pad_x, from, to, err);
        }
    };

    let currency = s.active_currency();
    let content_w = (safe_w - pad_x * 2.0).max(280.0);
    let two_col = content_w >= 860.0;
    let col_gap = 14.0f32;
    let half_w = if two_col {
        (content_w - col_gap) * 0.5
    } else {
        content_w
    };
    let chart_inner_w = (half_w - 36.0).max(220.0);

    // 1. Compact window telemetry strip + Overview mode switcher
    let mut mode_bar = row()
        .key("ov-mode-toggle")
        .role("radiogroup")
        .gap(4.0)
        .center_y();
    for mode in OverviewMode::ALL {
        let active = s.overview.mode == mode;
        mode_bar = mode_bar.child(
            ui::button(p, mode.key(), mode.label(), active)
                .h(26.0)
                .px(10.0)
                .on_press(move |st: &mut Beans| st.overview.set_mode(mode)),
        );
    }

    let mut meta_strip = row()
        .w_full()
        .gap(10.0)
        .center_y()
        .flex_wrap()
        .child(mode_bar)
        .child(
            ui::mono(
                format!(
                    "{} to {}{SEP}{} months{SEP}{currency}",
                    from.format("%Y-%m-%d"),
                    to.format("%Y-%m-%d"),
                    cache.months_count.max(1),
                ),
                11.0,
                p.secondary,
            )
            .nowrap(),
        );
    match &s.conversion {
        ConversionMode::AtCost(ccy) => {
            meta_strip = meta_strip.child(ui::badge(
                format!("At Cost ({ccy}) · Rollups in {ccy}"),
                p.amber,
                p.amber.alpha(0.16),
            ));
        }
        ConversionMode::Units => {
            meta_strip = meta_strip.child(ui::badge(
                format!("Units Mode · Aggregates valued in {currency}"),
                p.blue,
                p.blue.alpha(0.16),
            ));
        }
        ConversionMode::Market(_) => {}
    }
    if cache.unpriced_count > 0 {
        meta_strip = meta_strip.child(
            el().px(7.0)
                .py(2.0)
                .radius(4.0)
                .fill(p.amber.alpha(0.16))
                .child(
                    ui::mono(
                        format!("Priced subtotals ({} unpriced)", cache.unpriced_count),
                        10.5,
                        p.amber,
                    )
                    .nowrap(),
                ),
        );
    }
    let query_ms = cache.query_us as f64 / 1000.0;
    meta_strip = meta_strip
        .child(spacer())
        .child(ui::mono(format!("Rollups {query_ms:.1} ms"), 10.5, p.muted).nowrap());

    // 2. Four Hero KPI Cards (exact values sized to fit without truncation)
    let kpi_section = build_kpi_grid(s, cache, p, content_w);

    // 3. Mode-specific visualization body
    let body = match s.overview.mode {
        OverviewMode::Trends => {
            let nw_card = build_net_worth_card(s, cache, p, chart_inner_w, two_col);
            let cf_card = build_cashflow_card(s, cache, p, chart_inner_w, two_col);
            let charts_row = if two_col {
                row()
                    .key("ov-charts-row")
                    .w_full()
                    .gap(col_gap)
                    .items_stretch()
                    .child(nw_card)
                    .child(cf_card)
            } else {
                col()
                    .key("ov-charts-col")
                    .w_full()
                    .gap(12.0)
                    .child(nw_card)
                    .child(cf_card)
            };

            let exp_card = build_top_expenses_card(s, cache, p, chart_inner_w, two_col);
            let right_ops = col()
                .key("ov-right-ops")
                .gap(10.0)
                .min_w(0.0)
                .child(build_budget_card(cache, currency, p, chart_inner_w))
                .child(build_recent_card(s, cache, p));
            let right_ops = if two_col {
                right_ops.grow(1.0)
            } else {
                right_ops.w_full()
            };

            let bottom_row = if two_col {
                row()
                    .key("ov-bottom-row")
                    .w_full()
                    .gap(col_gap)
                    .items_start()
                    .child(exp_card)
                    .child(right_ops)
            } else {
                col()
                    .key("ov-bottom-col")
                    .w_full()
                    .gap(12.0)
                    .child(exp_card)
                    .child(right_ops)
            };

            col()
                .key("overview-body")
                .w_full()
                .px(pad_x)
                .py(14.0)
                .gap(12.0)
                .child(meta_strip)
                .child(kpi_section)
                .child(charts_row)
                .child(bottom_row)
        }
        OverviewMode::Sankey => {
            let sankey_card = build_sankey_card(cache, currency, p, content_w);
            col()
                .key("overview-body")
                .w_full()
                .px(pad_x)
                .py(14.0)
                .gap(12.0)
                .child(meta_strip)
                .child(kpi_section)
                .child(sankey_card)
                .child(build_recent_card(s, cache, p))
        }
        OverviewMode::Treemap => {
            let treemap_card = build_treemap_card(cache, currency, p, content_w);
            let lower = if two_col {
                row()
                    .w_full()
                    .gap(col_gap)
                    .items_start()
                    .child(col().grow(1.0).min_w(0.0).child(build_budget_card(
                        cache,
                        currency,
                        p,
                        chart_inner_w,
                    )))
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .child(build_recent_card(s, cache, p)),
                    )
            } else {
                col()
                    .w_full()
                    .gap(12.0)
                    .child(build_budget_card(cache, currency, p, chart_inner_w))
                    .child(build_recent_card(s, cache, p))
            };
            col()
                .key("overview-body")
                .w_full()
                .px(pad_x)
                .py(14.0)
                .gap(12.0)
                .child(meta_strip)
                .child(kpi_section)
                .child(treemap_card)
                .child(lower)
        }
    };

    ui::scroll(p, "overview-scroll", body)
}

fn build_sankey_card(cache: &OverviewCache, currency: &str, p: &Palette, content_w: f32) -> El {
    let inner_w = (content_w - 32.0).max(460.0);
    let savings_rate = fmt_pct_ratio(cache.sankey.net_savings, cache.sankey.total_income)
        .unwrap_or_else(|| "0%".to_owned());
    let net_color = if cache.sankey.net_savings >= Decimal::ZERO {
        p.green
    } else {
        p.red
    };
    let header = row()
        .w_full()
        .min_w(0.0)
        .gap(10.0)
        .center_y()
        .flex_wrap()
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(ui::strong("Cashflow Sankey", 15.0, p.ink))
                .child(ui::label(
                    "Income sources flowing into expense categories and net savings. Click any node to open its journal.",
                    11.5,
                    p.secondary,
                )),
        )
        .child(ui::badge(
            format!("Income {}", fmt_money(cache.sankey.total_income, currency)),
            p.green,
            p.green.alpha(0.14),
        ))
        .child(ui::badge(
            format!("Expenses {}", fmt_money(cache.sankey.total_expenses, currency)),
            p.accent,
            p.tint,
        ))
        .child(ui::badge(
            format!(
                "Net {} ({savings_rate})",
                fmt_money_signed(cache.sankey.net_savings, currency)
            ),
            net_color,
            net_color.alpha(0.14),
        ));

    ui::card(p)
        .key("ov-sankey-card")
        .gap(12.0)
        .child(header)
        .child(charts::cashflow_sankey(
            &cache.sankey,
            currency,
            p,
            inner_w,
            390.0,
        ))
}

fn build_treemap_card(cache: &OverviewCache, currency: &str, p: &Palette, content_w: f32) -> El {
    let inner_w = (content_w - 32.0).max(360.0);
    let cat_count = cache
        .treemap
        .children
        .iter()
        .filter(|c| c.value > Decimal::ZERO)
        .count();
    let header = row()
        .w_full()
        .min_w(0.0)
        .gap(10.0)
        .center_y()
        .flex_wrap()
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(ui::strong("Hierarchical Expense Treemap", 15.0, p.ink))
                .child(ui::label(
                    "Proportional spending breakdown by top-level expense category. Click any tile to drill into Journal.",
                    11.5,
                    p.secondary,
                )),
        )
        .child(ui::badge(
            format!("{} categories", ui::count(cat_count)),
            p.secondary,
            p.surface2,
        ))
        .child(ui::badge(
            format!("Total {}", fmt_money(cache.treemap.value, currency)),
            p.accent,
            p.tint,
        ));

    ui::card(p)
        .key("ov-treemap-card")
        .gap(12.0)
        .child(header)
        .child(charts::expense_treemap(
            &cache.treemap,
            currency,
            p,
            inner_w,
            380.0,
        ))
}

fn render_error_state(
    p: &Palette,
    pad_x: f32,
    from: NaiveDate,
    to: NaiveDate,
    message: &str,
) -> El {
    let card = ui::card(p)
        .key("overview-error-card")
        .w_full()
        .border(1.0, p.red.alpha(0.45))
        .gap(10.0)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(el().size(8.0, 8.0).radius(4.0).fill(p.red).a11y_hidden())
                .child(ui::strong("Overview Rollups Unavailable", 14.0, p.ink))
                .child(spacer())
                .child(
                    ui::mono(
                        format!("{} to {}", from.format("%Y-%m-%d"), to.format("%Y-%m-%d")),
                        11.0,
                        p.muted,
                    )
                    .nowrap(),
                ),
        )
        .child(ui::mono(message, 12.0, p.red).wrap())
        .child(
            row()
                .w_full()
                .gap(8.0)
                .child(action_link(p, "ov-err-ledger", "Open Diagnostics", |s| {
                    s.go(Workspace::Ledger)
                }))
                .child(action_link(p, "ov-err-journal", "Open Journal", |s| {
                    s.go(Workspace::Journal)
                })),
        );

    ui::scroll(
        p,
        "overview-scroll",
        col()
            .key("overview-error-body")
            .w_full()
            .px(pad_x)
            .py(20.0)
            .child(card),
    )
}

// -----------------------------------------------------------------------------
// Hero KPI Cards
// -----------------------------------------------------------------------------

fn fit_kpi_font_size(text: &str, card_inner_w: f32, max_size: f32) -> f32 {
    let chars = text.chars().count().max(1) as f32;
    let fitted = (card_inner_w * 0.94) / (chars * 0.64);
    fitted.clamp(13.5, max_size)
}

fn build_kpi_grid(s: &Beans, cache: &OverviewCache, p: &Palette, content_w: f32) -> El {
    let currency = s.active_currency();
    let (cols, grid_gap) = if content_w >= 880.0 {
        (4usize, 12.0f32)
    } else if content_w >= 480.0 {
        (2usize, 10.0f32)
    } else {
        (1usize, 10.0f32)
    };
    let card_outer_w = (content_w - grid_gap * (cols.saturating_sub(1) as f32)) / (cols as f32);
    let card_inner_w = (card_outer_w - 38.0).max(150.0);

    // Prepare exact display strings first so all 4 KPIs share a harmonious, non-truncating size.
    let nw_val = cache
        .nw_latest
        .map(|v| fmt_money(v, currency))
        .unwrap_or_else(|| "Unavailable".to_owned());
    let inc_val = fmt_money(cache.period_income, currency);
    let exp_val = fmt_money(cache.period_expenses, currency);
    let net_val = fmt_money_signed(cache.period_net, currency);

    let max_size = if cols == 4 { 20.0 } else { 21.0 };
    let value_size = [&nw_val, &inc_val, &exp_val, &net_val]
        .iter()
        .map(|text| fit_kpi_font_size(text, card_inner_w, max_size))
        .fold(max_size, f32::min);

    // Card 1: Net Worth
    let (nw_badge, nw_badge_col, nw_badge_bg) = match cache.nw_delta {
        NwDelta::Exact {
            delta,
            base,
            prior_date: _,
        } => {
            let pct = fmt_signed_pct_delta(delta, base)
                .map(|pct| format!("{SEP}{pct}"))
                .unwrap_or_default();
            let text = format!("{}{pct}", fmt_money_signed(delta, currency));
            if delta > Decimal::ZERO {
                (text, p.green, p.green.alpha(0.14))
            } else if delta < Decimal::ZERO {
                (text, p.red, p.red.alpha(0.14))
            } else {
                (text, p.secondary, p.surface2)
            }
        }
        NwDelta::Unpriced {
            prior_unpriced,
            latest_unpriced,
        } => {
            let n = prior_unpriced.max(latest_unpriced);
            (
                format!("Delta N/A ({n} unpriced)"),
                p.amber,
                p.amber.alpha(0.15),
            )
        }
        NwDelta::Unavailable => ("No prior baseline".to_owned(), p.muted, p.surface2),
    };

    let nw_footer = match (cache.assets_latest, cache.liabilities_latest) {
        (Some(assets), Some(liab)) => {
            let mut items = row()
                .w_full()
                .flex_wrap()
                .gaps(2.0, 8.0)
                .child(
                    ui::mono(
                        format!("Assets {}", fmt_money(assets, currency)),
                        10.5,
                        p.muted,
                    )
                    .wrap(),
                )
                .child(
                    ui::mono(format!("Debt {}", fmt_money(liab, currency)), 10.5, p.muted).wrap(),
                );
            if cache.nw_latest_unpriced > 0 {
                items = items.child(
                    ui::mono(
                        format!("Priced subtotal ({} unpriced)", cache.nw_latest_unpriced),
                        10.5,
                        p.amber,
                    )
                    .wrap(),
                );
            }
            items
        }
        _ => ui::label("No balance history in window", 10.5, p.muted).wrap(),
    };

    let nw_title = if cache.nw_latest_unpriced > 0 {
        "NET WORTH (PRICED)"
    } else {
        "NET WORTH"
    };
    let card_nw = kpi_card(
        p,
        "kpi-net-worth",
        nw_title,
        if cache.nw_latest_unpriced > 0 {
            p.amber
        } else {
            p.accent
        },
        s.period.label(),
        &nw_val,
        value_size,
        p.ink,
        pill(&nw_badge, nw_badge_col, nw_badge_bg),
        nw_footer,
    );

    // Card 2: Period Income
    let (inc_badge, inc_badge_col, inc_badge_bg) = if cache.cf_unpriced > 0 {
        (
            format!("Priced subtotal ({} unpriced)", cache.cf_unpriced),
            p.amber,
            p.amber.alpha(0.15),
        )
    } else {
        let label = cache
            .avg_income
            .map(|avg| format!("Avg {} / mo", fmt_money(avg, currency)))
            .unwrap_or_else(|| "Period inflow".to_owned());
        (label, p.green, p.green.alpha(0.13))
    };
    let inc_footer = ui::label(
        format!("Across {} months", cache.months_count.max(1)),
        10.5,
        p.muted,
    )
    .wrap();
    let card_inc = kpi_card(
        p,
        "kpi-income",
        if cache.cf_unpriced > 0 {
            "PERIOD INCOME (PRICED)"
        } else {
            "PERIOD INCOME"
        },
        p.green,
        s.period.label(),
        &inc_val,
        value_size,
        p.ink,
        pill(&inc_badge, inc_badge_col, inc_badge_bg),
        inc_footer,
    );

    // Card 3: Period Expenses
    let (exp_badge, exp_badge_col, exp_badge_bg) =
        if cache.cf_unpriced > 0 || cache.expenses.unpriced_commodities > 0 {
            let n = cache.cf_unpriced.max(cache.expenses.unpriced_commodities);
            (
                format!("Priced subtotal ({n} unpriced)"),
                p.amber,
                p.amber.alpha(0.15),
            )
        } else {
            let label = cache
                .avg_expenses
                .map(|avg| format!("Avg {} / mo", fmt_money(avg, currency)))
                .unwrap_or_else(|| "Period outflow".to_owned());
            (label, p.red, p.red.alpha(0.13))
        };
    let exp_footer = ui::label(
        format!(
            "{} expense categories",
            ui::count(cache.expenses.rows.len())
        ),
        10.5,
        p.muted,
    )
    .wrap();
    let card_exp = kpi_card(
        p,
        "kpi-expenses",
        if cache.cf_unpriced > 0 || cache.expenses.unpriced_commodities > 0 {
            "PERIOD EXPENSES (PRICED)"
        } else {
            "PERIOD EXPENSES"
        },
        p.red,
        s.period.label(),
        &exp_val,
        value_size,
        p.ink,
        pill(&exp_badge, exp_badge_col, exp_badge_bg),
        exp_footer,
    );

    // Card 4: Net Savings & Savings Rate
    let net_val_col = if cache.period_net > Decimal::ZERO {
        p.green
    } else if cache.period_net < Decimal::ZERO {
        p.red
    } else {
        p.ink
    };
    let (rate_label, rate_col, rate_bg) = if cache.cf_unpriced > 0 {
        (
            format!("Rate N/A ({} unpriced)", cache.cf_unpriced),
            p.amber,
            p.amber.alpha(0.15),
        )
    } else if cache.period_income <= Decimal::ZERO {
        ("No positive income".to_owned(), p.muted, p.surface2)
    } else {
        match fmt_pct_ratio(cache.period_net, cache.period_income) {
            Some(pct) => {
                let (col, bg) = if cache.period_net < Decimal::ZERO {
                    (p.red, p.red.alpha(0.14))
                } else if cache
                    .period_net
                    .checked_mul(Decimal::from(5))
                    .is_ok_and(|x| x >= cache.period_income)
                {
                    (p.green, p.green.alpha(0.14))
                } else {
                    (p.amber, p.amber.alpha(0.15))
                };
                (format!("{pct} savings rate"), col, bg)
            }
            None => ("Savings rate N/A".to_owned(), p.muted, p.surface2),
        }
    };
    let net_footer_text = if cache.cf_unpriced > 0 {
        "Priced cashflow subtotal".to_owned()
    } else {
        cache
            .avg_net
            .map(|avg| format!("Avg {} / mo", fmt_money_signed(avg, currency)))
            .unwrap_or_else(|| "Income minus expenses".to_owned())
    };
    let card_net = kpi_card(
        p,
        "kpi-net-savings",
        if cache.cf_unpriced > 0 {
            "NET SAVINGS (PRICED)"
        } else {
            "NET SAVINGS"
        },
        net_val_col,
        s.period.label(),
        &net_val,
        value_size,
        net_val_col,
        pill(&rate_label, rate_col, rate_bg),
        ui::label(net_footer_text, 10.5, p.muted).wrap(),
    );

    if cols == 4 {
        el().key("kpi-grid-4")
            .w_full()
            .equal_columns(4)
            .gap(grid_gap)
            .child(card_nw)
            .child(card_inc)
            .child(card_exp)
            .child(card_net)
    } else if cols == 2 {
        el().key("kpi-grid-2")
            .w_full()
            .equal_columns(2)
            .gap(grid_gap)
            .child(card_nw)
            .child(card_inc)
            .child(card_exp)
            .child(card_net)
    } else {
        col()
            .key("kpi-grid-1")
            .w_full()
            .gap(grid_gap)
            .child(card_nw)
            .child(card_inc)
            .child(card_exp)
            .child(card_net)
    }
}

#[allow(clippy::too_many_arguments)]
fn kpi_card(
    p: &Palette,
    key: &'static str,
    title: &str,
    accent: Color,
    period_label: &str,
    value: &str,
    value_size: f32,
    value_color: Color,
    badge: El,
    footer: El,
) -> El {
    ui::card(p)
        .key(key)
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .child(
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .child(el().size(6.0, 6.0).radius(3.0).fill(accent).a11y_hidden())
                .child(
                    ui::strong(title, 10.5, p.secondary)
                        .truncate()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(ui::mono(period_label, 10.0, p.muted).nowrap()),
        )
        .child(ui::mono(value, value_size, value_color).wrap().min_w(0.0))
        .child(row().w_full().min_w(0.0).child(badge))
        .child(footer)
}

fn pill(text_str: &str, fg: Color, bg: Color) -> El {
    el().px(7.0)
        .py(2.0)
        .radius(5.0)
        .fill(bg)
        .min_w(0.0)
        .child(ui::mono(text_str, 10.5, fg).wrap().min_w(0.0))
}

// -----------------------------------------------------------------------------
// Chart Cards
// -----------------------------------------------------------------------------

fn build_net_worth_card(
    s: &Beans,
    cache: &OverviewCache,
    p: &Palette,
    chart_w: f32,
    two_col: bool,
) -> El {
    let subtitle = if let NwDelta::Exact { prior_date, .. } = cache.nw_delta {
        format!(
            "Month-end balances · opening reference {}",
            prior_date.format("%Y-%m-%d")
        )
    } else if cache.nw_latest_unpriced > 0 {
        format!(
            "Priced subtotal ({} unpriced commodities)",
            cache.nw_latest_unpriced
        )
    } else {
        "Assets minus liabilities across selected window".to_owned()
    };

    let header = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            col()
                .gap(2.0)
                .grow(1.0)
                .min_w(0.0)
                .child(ui::strong("Net Worth Trajectory", 13.5, p.ink).nowrap())
                .child(ui::label(subtitle, 11.0, p.muted).truncate().min_w(0.0)),
        )
        .child(action_link(p, "ov-go-accounts", "Balance Sheet", |s| {
            s.go(Workspace::Accounts)
        }));

    let card = ui::card(p)
        .key("ov-nw-card")
        .min_w(0.0)
        .gap(10.0)
        .child(header)
        .child(charts::net_worth_chart(
            &cache.net_worth.points,
            s.active_currency(),
            p,
            chart_w,
            s.overview.nw_hover,
            |s, idx| s.overview.nw_hover = idx,
        ));
    if two_col {
        card.grow(1.0)
    } else {
        card.w_full()
    }
}

fn build_cashflow_card(
    s: &Beans,
    cache: &OverviewCache,
    p: &Palette,
    chart_w: f32,
    two_col: bool,
) -> El {
    let header = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            col()
                .gap(2.0)
                .grow(1.0)
                .min_w(0.0)
                .child(ui::strong("Monthly Income vs. Expenses", 13.5, p.ink).nowrap())
                .child(
                    ui::label(
                        "Click any month column to filter the Journal",
                        11.0,
                        p.muted,
                    )
                    .truncate()
                    .min_w(0.0),
                ),
        )
        .child(action_link(p, "ov-go-journal", "Journal", |s| {
            s.go(Workspace::Journal)
        }));

    let card = ui::card(p)
        .key("ov-cf-card")
        .min_w(0.0)
        .gap(10.0)
        .child(header)
        .child(charts::cashflow_chart(
            &cache.cashflow.points,
            s.active_currency(),
            p,
            chart_w,
            s.overview.cf_page,
            s.overview.cf_hover,
            |s, idx| s.overview.cf_hover = idx,
        ));
    if two_col {
        card.grow(1.0)
    } else {
        card.w_full()
    }
}

fn build_top_expenses_card(
    s: &Beans,
    cache: &OverviewCache,
    p: &Palette,
    chart_w: f32,
    two_col: bool,
) -> El {
    let header = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            col()
                .gap(2.0)
                .grow(1.0)
                .min_w(0.0)
                .child(ui::strong("Top Expense Categories", 13.5, p.ink).nowrap())
                .child(
                    ui::label(
                        "Click a category subtree to inspect in Journal",
                        11.0,
                        p.muted,
                    )
                    .truncate()
                    .min_w(0.0),
                ),
        )
        .child(
            ui::mono(
                fmt_money(cache.period_expenses, s.active_currency()),
                11.5,
                p.secondary,
            )
            .nowrap(),
        );

    let card = ui::card(p)
        .key("ov-exp-card")
        .min_w(0.0)
        .gap(8.0)
        .child(header)
        .child(charts::top_expenses_chart(
            &cache.expenses.rows,
            cache.period_expenses,
            s.active_currency(),
            p,
            chart_w,
            s.overview.exp_hover,
            |s, idx| s.overview.exp_hover = idx,
        ));
    if two_col {
        card.grow(1.0)
    } else {
        card.w_full()
    }
}

// -----------------------------------------------------------------------------
// Budget Health & Recent Transactions Cards
// -----------------------------------------------------------------------------

fn classify_budget(item: &BudgetRow) -> BudgetStatus {
    if item.actual.unpriced_commodities > 0 {
        return BudgetStatus::PartialActual {
            target: item.target_value.filter(|t| *t > Decimal::ZERO),
            unpriced: item.actual.unpriced_commodities,
        };
    }
    let Some(target) = item.target_value else {
        return BudgetStatus::MissingTargetPrice;
    };
    if target <= Decimal::ZERO {
        return BudgetStatus::InvalidTarget;
    }
    if item.actual.value > target {
        BudgetStatus::Over { target }
    } else if item.actual.value <= Decimal::ZERO {
        BudgetStatus::OnTrack { target }
    } else {
        let near = match (
            item.actual.value.checked_mul(Decimal::from(5)),
            target.checked_mul(Decimal::from(4)),
        ) {
            (Ok(lhs), Ok(rhs)) => lhs >= rhs,
            _ => {
                let a = item.actual.value;
                let ten = BigUint::from(10u8);
                BigUint::from(a.mantissa().unsigned_abs())
                    * 5u8
                    * ten.pow(u32::from(target.scale()))
                    >= BigUint::from(target.mantissa().unsigned_abs())
                        * 4u8
                        * ten.pow(u32::from(a.scale()))
            }
        };
        if near {
            BudgetStatus::NearLimit { target }
        } else {
            BudgetStatus::OnTrack { target }
        }
    }
}

fn budget_sort_key(status: BudgetStatus, item: &BudgetRow) -> (u8, Option<Decimal>) {
    let tier = match status {
        BudgetStatus::Over { .. } => 0,
        BudgetStatus::MissingTargetPrice
        | BudgetStatus::PartialActual { .. }
        | BudgetStatus::InvalidTarget => 1,
        BudgetStatus::NearLimit { .. } => 2,
        BudgetStatus::OnTrack { .. } => 3,
    };
    (tier, item.remaining)
}

fn build_budget_card(cache: &OverviewCache, currency: &str, p: &Palette, inner_w: f32) -> El {
    let mut classified: Vec<_> = cache
        .budgets
        .rows
        .iter()
        .map(|item| {
            let status = classify_budget(item);
            let sort_key = budget_sort_key(status, item);
            (item, status, sort_key)
        })
        .collect();

    classified.sort_by(|a, b| a.2.cmp(&b.2).then_with(|| a.0.account.cmp(&b.0.account)));

    let total_budgets = classified.len();
    let over_count = classified
        .iter()
        .filter(|(_, st, _)| matches!(st, BudgetStatus::Over { .. }))
        .count();
    let on_track_count = classified
        .iter()
        .filter(|(_, st, _)| {
            matches!(
                st,
                BudgetStatus::OnTrack { .. } | BudgetStatus::NearLimit { .. }
            )
        })
        .count();
    let unknown_count = total_budgets.saturating_sub(over_count + on_track_count);

    let status_pill = if total_budgets == 0 {
        pill("None active", p.muted, p.surface2)
    } else if over_count > 0 && unknown_count > 0 {
        pill(
            &format!("{over_count} over{SEP}{unknown_count} unpriced"),
            p.red,
            p.red.alpha(0.14),
        )
    } else if over_count > 0 {
        pill(
            &format!("{over_count} over budget"),
            p.red,
            p.red.alpha(0.14),
        )
    } else if unknown_count > 0 {
        pill(
            &format!("{on_track_count} on track{SEP}{unknown_count} unknown"),
            p.amber,
            p.amber.alpha(0.15),
        )
    } else {
        pill(
            &format!("{on_track_count} of {total_budgets} on track"),
            p.green,
            p.green.alpha(0.14),
        )
    };

    let header =
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(
                row()
                    .gap(8.0)
                    .center_y()
                    .child(ui::strong("Budget Health", 13.5, p.ink).nowrap())
                    .child(
                        el().px(6.0).py(2.0).radius(4.0).fill(p.surface2).child(
                            ui::mono(cache.budgets.month.clone(), 10.5, p.secondary).nowrap(),
                        ),
                    ),
            )
            .child(spacer())
            .child(status_pill)
            .child(action_link(
                p,
                "ov-go-budgets",
                if total_budgets > BUDGET_PREVIEW_LIMIT {
                    "All"
                } else {
                    "Ledger"
                },
                |s| s.go(Workspace::Ledger),
            ));

    let mut body = col().w_full().gap(4.0);
    if classified.is_empty() {
        body = body.child(el().w_full().py(8.0).child(ui::label(
            "No monthly budget custom directives active for this month.",
            11.5,
            p.muted,
        )));
    } else {
        let track_w = (inner_w - 16.0).max(120.0);
        for (idx, (item, status, _)) in classified
            .into_iter()
            .take(BUDGET_PREVIEW_LIMIT)
            .enumerate()
        {
            let short_name = item
                .account
                .strip_prefix("Expenses:")
                .unwrap_or(&item.account);
            let bar_fraction = item
                .target_value
                .filter(|&value| value > Decimal::ZERO)
                .map_or(0.0, |value| {
                    (item.actual.value.to_f64() / value.to_f64()).clamp(0.0, 1.0) as f32
                });

            let (bar_col, pct_str, fill_frac, detail_str) = match status {
                BudgetStatus::Over { target } => (
                    p.red,
                    fmt_percent(item.actual.value, target, 0).unwrap_or_else(|| "N/A".to_owned()),
                    bar_fraction,
                    format!(
                        "{} / {}",
                        fmt_money(item.actual.value, currency),
                        fmt_money(target, currency)
                    ),
                ),
                BudgetStatus::NearLimit { target } => (
                    p.amber,
                    fmt_percent(item.actual.value, target, 0).unwrap_or_else(|| "N/A".to_owned()),
                    bar_fraction,
                    format!(
                        "{} / {}",
                        fmt_money(item.actual.value, currency),
                        fmt_money(target, currency)
                    ),
                ),
                BudgetStatus::OnTrack { target } => (
                    p.green,
                    fmt_percent(item.actual.value, target, 0).unwrap_or_else(|| "N/A".to_owned()),
                    bar_fraction,
                    format!(
                        "{} / {}",
                        fmt_money(item.actual.value, currency),
                        fmt_money(target, currency)
                    ),
                ),
                BudgetStatus::MissingTargetPrice => (
                    p.amber,
                    "No price".to_owned(),
                    0.0,
                    format!(
                        "{} / {} {} (unpriced)",
                        fmt_money(item.actual.value, currency),
                        fmt_money_value(item.target.number, &item.target.commodity),
                        item.target.commodity
                    ),
                ),
                BudgetStatus::PartialActual { target, unpriced } => {
                    let tgt = match target {
                        Some(t) => fmt_money(t, currency),
                        None => format!(
                            "{} {}",
                            fmt_money_value(item.target.number, &item.target.commodity),
                            item.target.commodity
                        ),
                    };
                    (
                        p.amber,
                        format!("+{unpriced} unpr."),
                        bar_fraction,
                        format!("Priced {} / {tgt}", fmt_money(item.actual.value, currency)),
                    )
                }
                BudgetStatus::InvalidTarget => (
                    p.muted,
                    "N/A".to_owned(),
                    0.0,
                    format!(
                        "{} / {} {}",
                        fmt_money(item.actual.value, currency),
                        fmt_money_value(item.target.number, &item.target.commodity),
                        item.target.commodity
                    ),
                ),
            };

            let fill_w = if fill_frac > 0.0 {
                (track_w * fill_frac).max(4.0)
            } else {
                0.0
            };
            let mut bar = Shape::new().rounded_rect([0.0, 0.0, track_w, 5.0], 2.5, p.surface2);
            if fill_w > 0.0 {
                bar = bar.rounded_rect([0.0, 0.0, fill_w, 5.0], 2.5, bar_col);
            }
            bar = bar.view_box(track_w, 5.0);

            let account = item.account.clone();
            let row_el = col()
                .key(format!("ov-budget-{idx}"))
                .w_full()
                .px(8.0)
                .py(4.5)
                .gap(4.0)
                .radius(6.0)
                .cursor(Cursor::Pointer)
                .focusable(true)
                .press_on_return()
                .hover_fill(p.surface2)
                .on_press(move |s: &mut Beans| s.journal_account(account.clone()))
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .center_y()
                        .child(
                            ui::strong(short_name, 11.5, p.ink)
                                .truncate()
                                .grow(1.0)
                                .min_w(0.0),
                        )
                        .child(ui::mono(detail_str, 10.5, p.secondary).nowrap())
                        .child(ui::mono(pct_str, 10.5, bar_col).nowrap()),
                )
                .child(canvas(bar).w_full().h(5.0));
            body = body.child(row_el);
        }
    }

    ui::card(p)
        .key("ov-budget-card")
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .child(header)
        .child(body)
}

fn build_recent_card(s: &Beans, cache: &OverviewCache, p: &Palette) -> El {
    let header = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            col()
                .gap(2.0)
                .grow(1.0)
                .min_w(0.0)
                .child(ui::strong("Recent Transactions", 13.5, p.ink).nowrap())
                .child(
                    ui::label("Click any entry to open in the Inspector", 11.0, p.muted)
                        .truncate()
                        .min_w(0.0),
                ),
        )
        .child(action_link(p, "ov-recent-all", "View all", |s| {
            s.go(Workspace::Journal)
        }));

    let inspected = if s.inspector_open {
        s.inspector.as_ref().map(|t| (t.date, t.entry_order))
    } else {
        None
    };

    let mut list = col().w_full().gap(2.0);
    if cache.recent.is_empty() {
        list = list.child(el().w_full().py(10.0).child(ui::label(
            "No transactions in this window.",
            11.5,
            p.muted,
        )));
    } else {
        for txn in &cache.recent {
            let selected = inspected == Some((txn.date, txn.entry_order));
            let flag_col = if txn.flag == '!' { p.amber } else { p.green };
            let (amt_str, amt_col) = match &txn.amount {
                Some(amount) => {
                    let color = if amount.number < Decimal::ZERO {
                        p.red
                    } else if amount.number > Decimal::ZERO {
                        p.green
                    } else {
                        p.secondary
                    };
                    (fmt_money_signed(amount.number, &amount.commodity), color)
                }
                None => (String::new(), p.muted),
            };

            let txn_id = txn.id;
            let mut item = row()
                .key(format!("ov-txn-{txn_id}"))
                .w_full()
                .px(8.0)
                .py(5.5)
                .gap(8.0)
                .center_y()
                .radius(6.0)
                .cursor(Cursor::Pointer)
                .focusable(true)
                .press_on_return()
                .hover_fill(p.surface2)
                .on_press(move |s: &mut Beans| s.inspect(txn_id))
                .child(ui::mono(txn.date.format("%Y-%m-%d").to_string(), 10.5, p.muted).nowrap())
                .child(el().size(6.0, 6.0).radius(3.0).fill(flag_col).a11y_hidden())
                .child(
                    col()
                        .gap(1.0)
                        .grow(1.0)
                        .min_w(0.0)
                        .child(
                            ui::strong(txn.title.clone(), 11.5, p.ink)
                                .truncate()
                                .min_w(0.0),
                        )
                        .children((!txn.subtitle.is_empty()).then(|| {
                            ui::label(txn.subtitle.clone(), 10.5, p.muted)
                                .truncate()
                                .min_w(0.0)
                        })),
                )
                .children((!amt_str.is_empty()).then(|| ui::mono(amt_str, 11.5, amt_col).nowrap()));

            if selected {
                item = item.fill(p.tint).border(1.0, p.accent.alpha(0.45));
            }
            list = list.child(item);
        }
    }

    ui::card(p)
        .key("ov-recent-card")
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .child(header)
        .child(list)
}

fn action_link(
    p: &Palette,
    key: &'static str,
    label: &str,
    on_press: impl Fn(&mut Beans) + 'static,
) -> El {
    el().key(key)
        .px(8.0)
        .py(4.0)
        .radius(6.0)
        .border(1.0, p.hairline)
        .hover_fill(p.surface2)
        .cursor(Cursor::Pointer)
        .focusable(true)
        .press_on_return()
        .on_press(on_press)
        .child(ui::label(label, 11.0, p.secondary).nowrap())
}

// -----------------------------------------------------------------------------
// Domain Calculation Helpers
// -----------------------------------------------------------------------------

fn monthly_avg(total: Decimal, months: usize) -> Result<Option<Decimal>, String> {
    if months == 0 {
        return Ok(None);
    }
    let m = i128::try_from(months).map_err(|_| "Month count overflow".to_owned())?;
    let scale = u32::from(total.scale());
    let (num, den) = if scale <= 2 {
        let factor = 10i128.pow(2 - scale);
        (
            total
                .mantissa()
                .checked_mul(factor)
                .ok_or_else(|| "Monthly average overflow".to_owned())?,
            m,
        )
    } else {
        let factor = 10i128.pow(scale - 2);
        (
            total.mantissa(),
            m.checked_mul(factor)
                .ok_or_else(|| "Monthly average denominator overflow".to_owned())?,
        )
    };
    let half = den / 2;
    let rounded = if num >= 0 {
        num.checked_add(half)
            .ok_or_else(|| "Monthly average rounding overflow".to_owned())?
            / den
    } else {
        num.checked_sub(half)
            .ok_or_else(|| "Monthly average rounding overflow".to_owned())?
            / den
    };
    Decimal::new(rounded, 2)
        .map(Some)
        .map_err(|e| format!("Monthly average decimal error: {e}"))
}

fn compact_account(account: &str) -> String {
    account
        .strip_prefix("Expenses:")
        .or_else(|| account.strip_prefix("Income:"))
        .or_else(|| account.strip_prefix("Assets:"))
        .or_else(|| account.strip_prefix("Liabilities:"))
        .unwrap_or(account)
        .to_owned()
}
