use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

use chrono::{Datelike, NaiveDate, Utc};
use num_bigint::BigUint;
use openbeans_core::{AccountType, Decimal, HoldingLot, PriceMap};
use openbeans_store::{
    AccountNode, ConversionMode, Inventory, JournalFilter, OverviewPoint, OverviewValues,
    TreemapNode,
};
use serde_json::{Value, json};

use super::{
    ApiError, ApiResult, MAX_MONTHS, MAX_PAGE, Params, Reply, View, balances, currency, date,
    display_rows, elapsed, internal, text, validate_order, window,
};

const PRICE_POINTS: usize = 512;
const TREE_NODES: usize = 2_000;
const CHART_GROUPS: usize = 100;

pub(super) fn overview(params: &Params, view: &View, started: Instant) -> ApiResult<Reply> {
    let (from, to) = report_window(params, view)?;
    let ccy = currency(params, view);
    let (mode, conversion) = conversion(params, ccy)?;
    let trends = internal(view.store.overview_series(from, to, &conversion))?;
    let latest = trends
        .net_worth
        .last()
        .expect("valid report includes its final month");
    let kpis = overview_kpis(&trends.opening_net_worth, latest, &trends.cashflow)?;
    let net_worth = trends
        .net_worth
        .iter()
        .map(|point| overview_point(point, false))
        .collect::<Vec<_>>();
    let cashflow = trends
        .cashflow
        .iter()
        .map(|point| overview_point(point, true))
        .collect::<Vec<_>>();
    let top_expenses = internal(
        view.store
            .overview_expense_categories(from, to, &conversion, 12),
    )?
    .into_iter()
    .map(|row| {
        json!({
            "account": row.account, "amount": row.amount, "units": row.units,
            "unpriced_commodities": row.unpriced_commodities,
        })
    })
    .collect::<Vec<_>>();
    let budgets = internal(view.store.budget_progress_through(to, &conversion))?;
    let total_budgets = budgets.rows.len();
    let budget_rows = budgets.rows.into_iter().take(CHART_GROUPS).map(|row| json!({
        "account": row.account, "target": row.target, "target_value": row.target_value,
        "actual": balances(&row.actual), "remaining": row.remaining, "unpriced_commodities": row.unpriced_commodities,
    })).collect::<Vec<_>>();
    let filter = JournalFilter {
        date_from: Some(from),
        date_to: Some(to),
        ..JournalFilter::default()
    };
    let recent = display_rows(&view.store, &filter, 8, 0)?;
    Reply::json(json!({
        "currency": ccy, "mode": mode, "date_from": from, "date_to": to, "kpis": kpis,
        "net_worth_series": net_worth, "monthly_cashflow": cashflow, "top_expenses": top_expenses,
        "budgets": budget_rows, "total_budgets": total_budgets, "recent_txns": recent,
        "elapsed_us": elapsed(started),
    }))
}

fn overview_kpis(
    opening: &OverviewPoint,
    latest: &OverviewPoint,
    points: &[OverviewPoint],
) -> ApiResult<Value> {
    match &latest.values {
        OverviewValues::Priced {
            net,
            unpriced_commodities,
            ..
        } => {
            let mut income = Decimal::ZERO;
            let mut expenses = Decimal::ZERO;
            let mut missing = *unpriced_commodities;
            let mut cashflow_missing = 0;
            for point in points {
                if let OverviewValues::Priced {
                    first,
                    second,
                    unpriced_commodities,
                    ..
                } = point.values
                {
                    income = internal(income.checked_add(first))?;
                    expenses = internal(expenses.checked_add(second))?;
                    cashflow_missing = cashflow_missing.max(unpriced_commodities);
                }
            }
            missing = missing.max(cashflow_missing);
            let net_savings = internal(income.checked_sub(expenses))?;
            let opening_net = match opening.values {
                OverviewValues::Priced {
                    net,
                    unpriced_commodities: 0,
                    ..
                } => Some(net),
                _ => None,
            };
            let delta = opening_net
                .filter(|_| *unpriced_commodities == 0)
                .map(|value| internal(net.checked_sub(value)))
                .transpose()?;
            let savings_rate = (income > Decimal::ZERO && cashflow_missing == 0)
                .then(|| rounded_savings_rate(net_savings, income));
            Ok(json!({
                "net_worth": net, "net_worth_delta": delta, "income": income, "expenses": expenses,
                "net_savings": net_savings, "savings_rate": savings_rate,
                "unpriced_commodities": missing, "units": null,
            }))
        }
        OverviewValues::Units { first, second } => {
            let net_worth = difference(first, second)?;
            let OverviewValues::Units { first, second } = &opening.values else {
                unreachable!()
            };
            let opening = difference(first, second)?;
            let delta = difference(&net_worth, &opening)?;
            let (mut income, mut expenses) = (Inventory::new(), Inventory::new());
            for point in points {
                if let OverviewValues::Units { first, second } = &point.values {
                    merge(&mut income, first, false)?;
                    merge(&mut expenses, second, false)?;
                }
            }
            let net_savings = difference(&income, &expenses)?;
            Ok(json!({
                "net_worth": null, "net_worth_delta": null, "income": null, "expenses": null,
                "net_savings": null, "savings_rate": null, "unpriced_commodities": 0,
                "units": { "net_worth": net_worth, "net_worth_delta": delta, "income": income,
                    "expenses": expenses, "net_savings": net_savings },
            }))
        }
    }
}

// The cash amounts remain exact. A recurring ratio is rounded to eight decimal
// places without converting either amount to a binary float.
fn rounded_savings_rate(savings: Decimal, income: Decimal) -> String {
    const PLACES: usize = 8;
    let ten = BigUint::from(10u8);
    let numerator = BigUint::from(savings.mantissa().unsigned_abs())
        * ten.pow(u32::from(income.scale()) + PLACES as u32);
    let denominator =
        BigUint::from(income.mantissa().unsigned_abs()) * ten.pow(u32::from(savings.scale()));
    let rounded = (numerator + &denominator / 2u8) / denominator;
    let sign = if savings < Decimal::ZERO && rounded.bits() != 0 {
        "-"
    } else {
        ""
    };
    let digits = rounded.to_string();
    let (whole, fraction) = digits.split_at(digits.len().saturating_sub(PLACES));
    let whole = if whole.is_empty() { "0" } else { whole };
    let output = format!("{sign}{whole}.{fraction:0>PLACES$}");
    output
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_owned()
}

fn overview_point(point: &OverviewPoint, cashflow: bool) -> Value {
    let [first_key, second_key, net_key] = if cashflow {
        ["income", "expenses", "net"]
    } else {
        ["assets", "liabilities", "net_worth"]
    };
    let (first, second, net, missing, units) = match &point.values {
        OverviewValues::Priced {
            first,
            second,
            net,
            unpriced_commodities,
        } => (
            Some(*first),
            Some(*second),
            Some(*net),
            *unpriced_commodities,
            Value::Null,
        ),
        OverviewValues::Units { first, second } => (
            None,
            None,
            None,
            0,
            json!({ (first_key): first, (second_key): second }),
        ),
    };
    json!({
        "date": point.date, "month": point.month, (first_key): first, (second_key): second,
        (net_key): net, "unpriced_commodities": missing, "units": units,
    })
}

pub(super) fn sankey(params: &Params, view: &View) -> ApiResult<Reply> {
    let (from, to) = report_window(params, view)?;
    let ccy = currency(params, view);
    let mut data = internal(view.store.cashflow_sankey(from, to, ccy))?;
    let income_sources = bound_groups(&mut data.income_sources)?;
    let expense_groups = bound_groups(&mut data.expense_groups)?;
    Reply::json(json!({
        "income_sources": income_sources, "total_income": data.total_income,
        "expense_groups": expense_groups, "total_expenses": data.total_expenses,
        "net_savings": data.net_savings, "unpriced_commodities": data.unpriced_commodities,
        "elapsed_us": data.elapsed_us,
    }))
}

fn bound_groups(groups: &mut Vec<(String, Decimal)>) -> ApiResult<&[(String, Decimal)]> {
    if groups.len() > CHART_GROUPS {
        let remainder = groups
            .drain((CHART_GROUPS - 1)..)
            .try_fold(Decimal::ZERO, |total, (_, value)| {
                internal(total.checked_add(value))
            })?;
        groups.push(("Other".to_owned(), remainder));
    }
    Ok(groups)
}

pub(super) fn treemap(params: &Params, view: &View) -> ApiResult<Reply> {
    let (from, to) = report_window(params, view)?;
    let ccy = currency(params, view);
    let tree = internal(view.store.expense_treemap(from, to, ccy, 3))?;
    let mut remaining = TREE_NODES;
    Reply::json(treemap_node(&tree, &mut remaining))
}

fn treemap_node(node: &TreemapNode, remaining: &mut usize) -> Value {
    *remaining -= 1;
    let mut children = Vec::new();
    for child in &node.children {
        if *remaining == 0 {
            break;
        }
        children.push(treemap_node(child, remaining));
    }
    json!({ "account": node.account, "label": node.label, "value": node.value, "pct": node.pct, "children": children })
}

pub(super) fn accounts(params: &Params, view: &View) -> ApiResult<Reply> {
    let (limit, offset) = params.page(MAX_PAGE, MAX_PAGE)?;
    let (from, to) = report_window(params, view)?;
    let ccy = currency(params, view);
    let (mode, conversion) = conversion(params, ccy)?;
    let kinds = account_types(params, false)?;
    let hide_inactive = match text(params, "hide_inactive") {
        None | Some("true") => true,
        Some("false") => false,
        _ => return Err(ApiError::bad("hide_inactive must be true or false")),
    };
    let report =
        internal(
            view.store
                .account_tree_with_mode(kinds, from, to, &conversion, hide_inactive),
        )?;
    let total_roots = report.roots.len();
    // Page the tree in preorder while retaining ancestors as context. A large
    // subtree can therefore be traversed instead of hiding its tail.
    let mut cursor = 0;
    let roots = report
        .roots
        .iter()
        .filter_map(|node| account_node(node, &mut cursor, offset, offset.saturating_add(limit)))
        .collect::<Vec<_>>();
    Reply::json(json!({
        "roots": roots, "total_roots": total_roots, "total_nodes": cursor, "limit": limit, "offset": offset,
        "currency": ccy, "mode": mode, "elapsed_us": report.elapsed_us,
    }))
}

fn account_node(node: &AccountNode, cursor: &mut usize, start: usize, end: usize) -> Option<Value> {
    let position = *cursor;
    *cursor += 1;
    let children = node
        .children
        .iter()
        .filter_map(|child| account_node(child, cursor, start, end))
        .collect::<Vec<_>>();
    ((start..end).contains(&position) || !children.is_empty()).then(|| json!({
        "account": node.account, "opened": node.opened, "closed": node.closed,
        "direct": balances(&node.direct), "total": balances(&node.total), "prior_total": balances(&node.prior_total),
        "delta": node.delta, "children": children,
    }))
}

pub(super) fn multi_year(params: &Params, view: &View) -> ApiResult<Reply> {
    let (limit, offset) = params.page(MAX_PAGE, MAX_PAGE)?;
    let ccy = currency(params, view);
    let (mode, conversion) = conversion(params, ccy)?;
    let kinds = account_types(params, true)?;
    let year = view
        .meta
        .date_to
        .map_or_else(|| Utc::now().year(), |date| date.year());
    let years = [year - 3, year - 2, year - 1, year];
    let report = internal(
        view.store
            .multi_year_comparison(kinds, &years, ccy, &conversion),
    )?;
    let total_rows = report.rows.len();
    let rows = report
        .rows
        .into_iter()
        .skip(offset)
        .take(limit)
        .map(|row| {
            json!({
                "account": row.account, "depth": row.depth, "values_by_year": row.values_by_year,
                "units_by_year": row.units_by_year, "unpriced_by_year": row.unpriced_by_year,
                "latest_delta": row.latest_delta, "top_driver_payees": row.top_driver_payees,
            })
        })
        .collect::<Vec<_>>();
    Reply::json(json!({
        "years": report.years, "rows": rows, "total_rows": total_rows, "limit": limit, "offset": offset,
        "currency": ccy, "mode": mode, "elapsed_us": report.elapsed_us,
    }))
}

fn account_types(params: &Params, multi_year: bool) -> ApiResult<&'static [AccountType]> {
    match text(params, "tab") {
        None | Some("bs") => Ok(&[
            AccountType::Assets,
            AccountType::Liabilities,
            AccountType::Equity,
        ]),
        Some("is") => Ok(&[AccountType::Income, AccountType::Expenses]),
        Some("tb") if !multi_year => Ok(&[]),
        _ => Err(ApiError::bad(if multi_year {
            "Tab must be bs or is"
        } else {
            "Tab must be bs, is or tb"
        })),
    }
}

pub(super) fn holdings(params: &Params, view: &View, started: Instant) -> ApiResult<Reply> {
    let (limit, offset) = params.page(100, MAX_PAGE)?;
    let ccy = currency(params, view);
    let (mode, conversion) = conversion(params, ccy)?;
    let as_of = date(params, "as_of")?
        .or(date(params, "to")?)
        .or(view.meta.date_to)
        .unwrap_or_else(|| chrono::Utc::now().date_naive());
    let from =
        date(params, "from")?.unwrap_or_else(|| view.meta.date_from.unwrap_or(as_of).min(as_of));
    validate_order(from, as_of)?;
    let selected = text(params, "commodity");
    let historical;
    let holdings = if view.meta.date_to.is_some_and(|end| as_of < end) {
        historical = openbeans_core::holdings_at(&view.ledger, as_of);
        &historical
    } else {
        &view.meta.holdings
    };
    let prices = &view.ledger.prices;
    let mut commodities = BTreeSet::new();
    let mut units = Inventory::new();
    let mut lots = Vec::new();
    let mut market_total = Covered::default();
    let mut cost_total = Covered::default();
    let mut gain_total = Covered::default();
    let mut marks = BTreeMap::new();
    let mut total_lots = 0;
    for lot in holdings {
        commodities.insert(lot.commodity.as_str());
        if selected.is_some_and(|commodity| commodity != lot.commodity) {
            continue;
        }
        let mark = *marks
            .entry(lot.commodity.as_str())
            .or_insert_with(|| mark_at(prices, &lot.commodity, ccy, as_of));
        let valuation = lot_values(lot, prices, ccy, mark)?;
        add(&mut units, &lot.commodity, lot.units)?;
        market_total.add(valuation.market)?;
        cost_total.add(valuation.cost)?;
        gain_total.add(valuation.gain)?;
        if total_lots >= offset && lots.len() < limit {
            let value = match conversion {
                ConversionMode::Market(_) => valuation.market,
                ConversionMode::AtCost(_) => valuation.cost,
                ConversionMode::Units => Some(lot.units),
            };
            lots.push(json!({
                "account": lot.account, "commodity": lot.commodity, "units": lot.units,
                "cost_per_unit": lot.cost_unit, "cost_currency": lot.cost_currency, "cost_total": lot.cost_total,
                "acq_date": lot.acq_date, "label": lot.label, "price": mark.map(|(value, _)| value),
                "price_date": mark.and_then(|(_, date)| date), "market_value": valuation.market,
                "cost_value": valuation.cost, "value": value, "unrealized_gain": valuation.gain,
            }));
        }
        total_lots += 1;
    }
    let commodity = selected
        .or_else(|| {
            commodities.iter().copied().find(|commodity| {
                prices
                    .series(commodity, ccy)
                    .is_some_and(|series| series.range(..=as_of).next_back().is_some())
            })
        })
        .or_else(|| commodities.first().copied());
    let price_history = commodity
        .and_then(|commodity| prices.series(commodity, ccy))
        .map(|series| {
            let points = series.range(from..=as_of);
            let count = points.clone().count();
            let mut history = Vec::with_capacity(count.min(PRICE_POINTS));
            if count < PRICE_POINTS
                && let Some((date, price)) = series.range(..from).next_back()
            {
                history.push(json!({ "date": date, "price": price }));
            }
            if count <= PRICE_POINTS {
                history.extend(points.map(|(date, price)| json!({ "date": date, "price": price })));
            } else {
                for (idx, (date, price)) in points.enumerate() {
                    let last = count - 1;
                    if idx == 0
                        || idx * (PRICE_POINTS - 1) / last > (idx - 1) * (PRICE_POINTS - 1) / last
                    {
                        history.push(json!({ "date": date, "price": price }));
                    }
                }
            }
            history
        })
        .unwrap_or_default();
    let value = match conversion {
        ConversionMode::Market(_) => market_total.value,
        ConversionMode::AtCost(_) => cost_total.value,
        ConversionMode::Units if units.len() == 1 => units.values().next().copied(),
        ConversionMode::Units => None,
    };
    Reply::json(json!({
        "as_of": as_of, "date_from": from, "currency": ccy, "mode": mode, "commodity": commodity,
        "commodities": commodities.into_iter().take(MAX_PAGE).collect::<Vec<_>>(), "lots": lots,
        "total_lots": total_lots, "limit": limit, "offset": offset,
        "totals": { "units": units, "market_value": market_total.value, "cost_value": cost_total.value,
            "value": value, "unrealized_gain": gain_total.value },
        "coverage": { "priced_lots": market_total.count, "costed_lots": cost_total.count,
            "unpriced_lots": total_lots - market_total.count },
        "price_history": price_history, "elapsed_us": elapsed(started),
    }))
}

#[derive(Default)]
struct Covered {
    value: Option<Decimal>,
    count: usize,
}

impl Covered {
    fn add(&mut self, value: Option<Decimal>) -> ApiResult<()> {
        if let Some(value) = value {
            self.value = Some(internal(self.value.unwrap_or_default().checked_add(value))?);
            self.count += 1;
        }
        Ok(())
    }
}

struct LotValues {
    market: Option<Decimal>,
    cost: Option<Decimal>,
    gain: Option<Decimal>,
}

fn lot_values(
    lot: &HoldingLot,
    prices: &PriceMap,
    currency: &str,
    mark: Option<(Decimal, Option<NaiveDate>)>,
) -> ApiResult<LotValues> {
    let market = mark
        .map(|(price, _)| internal(lot.units.mul_rounded_to_max_scale(price)))
        .transpose()?;
    let native_cost = internal(lot.cost_basis())?;
    let cost = match (native_cost, lot.cost_currency.as_deref()) {
        (Some(value), Some(cost_currency)) => prices
            .get(cost_currency, currency, lot.acq_date)
            .map(|rate| internal(value.mul_rounded_to_max_scale(rate)))
            .transpose()?,
        _ if lot.commodity == currency => Some(lot.units),
        _ => None,
    };
    let gain = market
        .zip(cost)
        .map(|(market, cost)| internal(market.checked_sub(cost)))
        .transpose()?;
    Ok(LotValues { market, cost, gain })
}

fn mark_at(
    prices: &PriceMap,
    commodity: &str,
    ccy: &str,
    date: NaiveDate,
) -> Option<(Decimal, Option<NaiveDate>)> {
    if commodity == ccy {
        return Some((Decimal::ONE, None));
    }
    prices
        .series(commodity, ccy)?
        .range(..=date)
        .next_back()
        .map(|(&date, &price)| (price, Some(date)))
}

fn conversion<'a>(params: &'a Params, ccy: &str) -> ApiResult<(&'a str, ConversionMode)> {
    let mode = text(params, "mode").unwrap_or("market");
    let conversion = match mode {
        "market" => ConversionMode::Market(ccy.to_owned()),
        "cost" => ConversionMode::AtCost(ccy.to_owned()),
        "units" => ConversionMode::Units,
        _ => return Err(ApiError::bad("Mode must be market, cost or units")),
    };
    Ok((mode, conversion))
}

pub(super) fn report_window(params: &Params, view: &View) -> ApiResult<(NaiveDate, NaiveDate)> {
    let (from, to) = window(params, view)?;
    if (to.year() - from.year()) * 12 + to.month() as i32 - from.month() as i32 >= MAX_MONTHS {
        return Err(ApiError::bad("Report date range must not exceed 100 years"));
    }
    Ok((from, to))
}

fn add(target: &mut Inventory, commodity: &str, amount: Decimal) -> ApiResult<()> {
    if let Some(existing) = target.get_mut(commodity) {
        *existing = internal(existing.checked_add(amount))?;
        if existing.is_zero() {
            target.remove(commodity);
        }
    } else if !amount.is_zero() {
        target.insert(commodity.to_owned(), amount);
    }
    Ok(())
}

fn merge(target: &mut Inventory, source: &Inventory, negate: bool) -> ApiResult<()> {
    for (commodity, &amount) in source {
        let amount = if negate {
            internal(amount.checked_neg())?
        } else {
            amount
        };
        add(target, commodity, amount)?;
    }
    Ok(())
}

fn difference(first: &Inventory, second: &Inventory) -> ApiResult<Inventory> {
    let mut result = first.clone();
    merge(&mut result, second, true)?;
    Ok(result)
}
