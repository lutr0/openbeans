use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

use chrono::{Datelike, Days, Months, NaiveDate};
use openbeans_core::{AccountType, Amount, CostSpec, Custom, Decimal, PriceMap};
use rusqlite::{Row, params, types::Type};

use crate::{Store, StoreError, elapsed_us, posting_cost_amount};

pub type Inventory = BTreeMap<String, Decimal>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConversionMode {
    Market(String),
    AtCost(String),
    Units,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MultiYearRow {
    pub account: String,
    pub depth: usize,
    pub values_by_year: Vec<Decimal>,
    pub units_by_year: Vec<Inventory>,
    pub unpriced_by_year: Vec<usize>,
    pub latest_delta: Decimal,
    pub top_driver_payees: Vec<(String, Decimal)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MultiYearReport {
    pub years: Vec<i32>,
    pub rows: Vec<MultiYearRow>,
    pub elapsed_us: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SankeyData {
    pub income_sources: Vec<(String, Decimal)>,
    pub total_income: Decimal,
    pub expense_groups: Vec<(String, Decimal)>,
    pub total_expenses: Decimal,
    pub net_savings: Decimal,
    pub unpriced_commodities: usize,
    pub elapsed_us: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TreemapNode {
    pub account: String,
    pub label: String,
    pub value: Decimal,
    pub pct: f64,
    pub children: Vec<TreemapNode>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Balances {
    pub units: Inventory,
    /// The subtotal of positions with a dated price in the operating currency.
    pub value: Decimal,
    pub unpriced_commodities: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountNode {
    pub account: String,
    pub opened: Option<NaiveDate>,
    pub closed: Option<NaiveDate>,
    pub direct: Balances,
    pub total: Balances,
    pub prior_total: Balances,
    /// Unavailable if either period has an unpriced position.
    pub delta: Option<Decimal>,
    pub children: Vec<AccountNode>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountTreeReport {
    pub roots: Vec<AccountNode>,
    pub elapsed_us: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CashflowPoint {
    pub month: String,
    pub date: NaiveDate,
    pub income: Decimal,
    pub expenses: Decimal,
    pub net: Decimal,
    pub unpriced_commodities: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CashflowSeries {
    pub points: Vec<CashflowPoint>,
    pub elapsed_us: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetWorthPoint {
    pub month: String,
    pub date: NaiveDate,
    pub assets: Decimal,
    /// Liabilities are reported as positive debt, not credit balances.
    pub liabilities: Decimal,
    pub net_worth: Decimal,
    pub unpriced_commodities: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetWorthSeries {
    pub points: Vec<NetWorthPoint>,
    pub elapsed_us: u64,
}

/// An overview pair is either a subtotal in reporting currency or exact native units.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OverviewValues {
    Priced {
        first: Decimal,
        second: Decimal,
        net: Decimal,
        unpriced_commodities: usize,
    },
    Units {
        first: Inventory,
        second: Inventory,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OverviewPoint {
    pub month: String,
    pub date: NaiveDate,
    /// Income / expenses for cash flow; assets / debt for net worth.
    pub values: OverviewValues,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OverviewSeries {
    pub opening_net_worth: OverviewPoint,
    pub net_worth: Vec<OverviewPoint>,
    pub cashflow: Vec<OverviewPoint>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OverviewExpense {
    pub account: String,
    pub amount: Option<Decimal>,
    pub units: Option<Inventory>,
    pub unpriced_commodities: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExpenseRow {
    pub account: String,
    pub amount: Decimal,
    pub unpriced_commodities: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExpenseReport {
    pub rows: Vec<ExpenseRow>,
    /// Number of distinct unpriced commodities across all expenses in the period.
    pub unpriced_commodities: usize,
    pub elapsed_us: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BudgetRow {
    pub account: String,
    pub target: Amount,
    pub target_value: Option<Decimal>,
    pub actual: Balances,
    pub remaining: Option<Decimal>,
    pub unpriced_commodities: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BudgetReport {
    pub month: String,
    pub date: NaiveDate,
    pub rows: Vec<BudgetRow>,
    pub elapsed_us: u64,
}

#[derive(Default)]
struct AccountAccum<T> {
    opened: Option<NaiveDate>,
    closed: Option<NaiveDate>,
    current: T,
    descendants: T,
    prior: T,
    active: bool,
    children: Vec<AccountNode>,
}

#[derive(Default)]
struct Pair {
    first: Inventory,
    second: Inventory,
}

struct BudgetAccum {
    target: Amount,
    actual: Inventory,
}

impl Store {
    /// Income/Expenses-only trees value period flows at each month's last
    /// included day. Balance-sheet and trial balance trees value balances at
    /// the statement date. An empty root list means all roots.
    /// Prior periods use the preceding calendar months for whole-month
    /// windows, otherwise the preceding interval of the same day count.
    pub fn account_tree(
        &self,
        root_types: &[AccountType],
        date_from: NaiveDate,
        date_to: NaiveDate,
        operating_currency: &str,
        hide_inactive: bool,
    ) -> Result<AccountTreeReport, StoreError> {
        self.account_tree_with_mode(
            root_types,
            date_from,
            date_to,
            &ConversionMode::Market(operating_currency.to_owned()),
            hide_inactive,
        )
    }

    pub fn account_tree_with_mode(
        &self,
        root_types: &[AccountType],
        date_from: NaiveDate,
        date_to: NaiveDate,
        conversion: &ConversionMode,
        hide_inactive: bool,
    ) -> Result<AccountTreeReport, StoreError> {
        let period_only = !root_types.is_empty()
            && root_types
                .iter()
                .all(|kind| matches!(kind, AccountType::Income | AccountType::Expenses));
        if period_only {
            self.build_account_tree::<MonthlyInventory>(
                root_types,
                date_from,
                date_to,
                conversion,
                hide_inactive,
            )
        } else {
            self.build_account_tree::<Inventory>(
                root_types,
                date_from,
                date_to,
                conversion,
                hide_inactive,
            )
        }
    }

    fn build_account_tree<T: AccountInventory>(
        &self,
        root_types: &[AccountType],
        date_from: NaiveDate,
        date_to: NaiveDate,
        conversion: &ConversionMode,
        hide_inactive: bool,
    ) -> Result<AccountTreeReport, StoreError> {
        let started = Instant::now();
        validate_window(date_from, date_to)?;
        let flow_source = match conversion {
            ConversionMode::AtCost(_) => FlowSource::Cost,
            ConversionMode::Market(_) | ConversionMode::Units => FlowSource::Units,
        };
        let include = |account: &str| {
            AccountType::from_account(account)
                .is_some_and(|kind| root_types.is_empty() || root_types.contains(&kind))
        };
        let mut accounts = BTreeMap::<String, AccountAccum<T>>::new();
        {
            let mut stmt = self
                .conn
                .prepare_cached("SELECT account, open_date, close_date FROM accounts")?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let account = text(row, 0)?;
                if include(account) {
                    accounts.insert(
                        account.to_owned(),
                        AccountAccum {
                            opened: optional_date(row, 1)?,
                            closed: optional_date(row, 2)?,
                            ..AccountAccum::default()
                        },
                    );
                }
            }
        }
        let prior_end = date_from.pred_opt();
        let mut collect = |from, to, prior| {
            self.visit_valued_flows_source(
                from,
                to,
                T::MONTHLY,
                flow_source,
                |date, account, commodity, amount| {
                    if include(account) {
                        let node = get_or_default(&mut accounts, account);
                        let units = if prior {
                            &mut node.prior
                        } else {
                            node.active = true;
                            &mut node.current
                        };
                        units.record(date, commodity, Decimal::parse_str(amount)?)?;
                    }
                    Ok(())
                },
            )
        };
        if let Some(prior_end) = prior_end {
            let prior_start =
                T::MONTHLY.then(|| previous_period_start(date_from, date_to, prior_end));
            collect(prior_start, prior_end, true)?;
        }
        collect(Some(date_from), date_to, false)?;
        if !T::MONTHLY {
            for node in accounts.values_mut() {
                node.current.add_units(&node.prior)?;
            }
        }

        let (prices, quote) = match conversion {
            ConversionMode::Market(ccy) | ConversionMode::AtCost(ccy) => {
                (self.rollup_prices(ccy, date_to)?, Some(ccy.as_str()))
            }
            ConversionMode::Units => (PriceMap::default(), None),
        };
        let current_values = quote.map(|ccy| Valuation::new(&prices, ccy, date_to));
        let prior_values =
            quote.map(|ccy| Valuation::new(&prices, ccy, prior_end.unwrap_or(date_from)));
        let mut roots = Vec::new();
        // Fold descendants into parents before valuing each subtree. In an
        // income statement this nets units only within the same month.
        while let Some((account, mut node)) = accounts.pop_last() {
            if hide_inactive
                && !node.active
                && !node.current.has_units()
                && !node.prior.has_units()
                && node.children.is_empty()
            {
                continue;
            }
            let direct = node.current.balances_with_mode(current_values.as_ref())?;
            let total = if node.children.is_empty() {
                direct.clone()
            } else {
                node.descendants.absorb(node.current)?;
                node.current = node.descendants;
                node.current.balances_with_mode(current_values.as_ref())?
            };
            node.children.reverse();
            let parent_name = account.rsplit_once(':').map(|(name, _)| name.to_owned());
            let prior_total = node.prior.balances_with_mode(prior_values.as_ref())?;
            let delta = compute_balance_delta(
                &total,
                &prior_total,
                matches!(conversion, ConversionMode::Units),
            )?;
            let result = AccountNode {
                account,
                opened: node.opened,
                closed: node.closed,
                direct,
                total,
                prior_total,
                delta,
                children: node.children,
            };
            if let Some(parent_name) = parent_name {
                let parent = accounts.entry(parent_name).or_default();
                parent.descendants.absorb(node.current)?;
                parent.prior.absorb(node.prior)?;
                parent.children.push(result);
            } else {
                roots.push(result);
            }
        }
        roots.reverse();
        Ok(AccountTreeReport {
            roots,
            elapsed_us: elapsed_us(started),
        })
    }

    pub fn monthly_cashflow_series(
        &self,
        date_from: NaiveDate,
        date_to: NaiveDate,
        operating_currency: &str,
    ) -> Result<CashflowSeries, StoreError> {
        let started = Instant::now();
        let (cashflow, _, _) =
            self.overview_buckets::<true, false>(date_from, date_to, FlowSource::Units)?;
        let prices = self.rollup_prices(operating_currency, date_to)?;
        let mut points = Vec::with_capacity(cashflow.len());
        for (month, (date, pair)) in cashflow {
            let val = Valuation::new(&prices, operating_currency, date);
            let (income, expenses, net, unpriced_commodities) = priced_overview(&pair, &val, true)?;
            points.push(CashflowPoint {
                month,
                date,
                income,
                expenses,
                net,
                unpriced_commodities,
            });
        }
        Ok(CashflowSeries {
            points,
            elapsed_us: elapsed_us(started),
        })
    }

    pub fn net_worth_series(
        &self,
        date_from: NaiveDate,
        date_to: NaiveDate,
        operating_currency: &str,
    ) -> Result<NetWorthSeries, StoreError> {
        let started = Instant::now();
        let (_, wealth, mut cumulative) =
            self.overview_buckets::<false, true>(date_from, date_to, FlowSource::Units)?;
        let prices = self.rollup_prices(operating_currency, date_to)?;
        let mut points = Vec::with_capacity(wealth.len());
        for (month, (date, pair)) in wealth {
            add_pair(&mut cumulative, &pair)?;
            let val = Valuation::new(&prices, operating_currency, date);
            let (assets, liabilities, net_worth, unpriced_commodities) =
                priced_overview(&cumulative, &val, false)?;
            points.push(NetWorthPoint {
                month,
                date,
                assets,
                liabilities,
                net_worth,
                unpriced_commodities,
            });
        }
        Ok(NetWorthSeries {
            points,
            elapsed_us: elapsed_us(started),
        })
    }

    pub fn overview_series(
        &self,
        date_from: NaiveDate,
        date_to: NaiveDate,
        conversion: &ConversionMode,
    ) -> Result<OverviewSeries, StoreError> {
        let (cashflow, wealth, mut cumulative) =
            self.overview_buckets::<true, true>(date_from, date_to, flow_source(conversion))?;
        let prices = conversion_quote(conversion)
            .map(|quote| {
                self.rollup_prices(quote, date_to)
                    .map(|prices| (prices, quote))
            })
            .transpose()?;
        let point = |month, date, pair: &Pair, is_cashflow| {
            let values = match &prices {
                Some((prices, quote)) => {
                    let val = Valuation::new(prices, quote, date);
                    let (first, second, net, unpriced_commodities) =
                        priced_overview(pair, &val, is_cashflow)?;
                    OverviewValues::Priced {
                        first,
                        second,
                        net,
                        unpriced_commodities,
                    }
                }
                None => OverviewValues::Units {
                    first: signed_inventory(&pair.first, is_cashflow)?,
                    second: signed_inventory(&pair.second, !is_cashflow)?,
                },
            };
            Ok::<_, StoreError>(OverviewPoint {
                month,
                date,
                values,
            })
        };
        let opening_date = date_from.pred_opt().unwrap_or(date_from);
        let opening_net_worth = point(month_key(opening_date), opening_date, &cumulative, false)?;
        let mut net_worth = Vec::with_capacity(wealth.len());
        for (month, (date, pair)) in wealth {
            add_pair(&mut cumulative, &pair)?;
            net_worth.push(point(month, date, &cumulative, false)?);
        }
        let cashflow = cashflow
            .into_iter()
            .map(|(month, (date, pair))| point(month, date, &pair, true))
            .collect::<Result<_, _>>()?;
        Ok(OverviewSeries {
            opening_net_worth,
            net_worth,
            cashflow,
        })
    }

    fn overview_buckets<const CASH: bool, const WEALTH: bool>(
        &self,
        from: NaiveDate,
        to: NaiveDate,
        source: FlowSource,
    ) -> Result<(MonthlyPairs, MonthlyPairs, Pair), StoreError> {
        let mut cashflow = if CASH {
            month_buckets::<Pair>(from, to)?
        } else {
            BTreeMap::new()
        };
        let mut wealth = if WEALTH {
            month_buckets::<Pair>(from, to)?
        } else {
            BTreeMap::new()
        };
        let mut opening = Pair::default();
        if WEALTH && let Some(day) = from.pred_opt() {
            self.visit_flows_source(None, day, source, |_, account, commodity, amount| {
                let target = match account_root(account) {
                    "Assets" => &mut opening.first,
                    "Liabilities" => &mut opening.second,
                    _ => return Ok(()),
                };
                add_amount(target, commodity, Decimal::parse_str(amount)?)
            })?;
        }
        self.visit_flows_source(
            Some(from),
            to,
            source,
            |month, account, commodity, amount| {
                let (buckets, use_first) = match account_root(account) {
                    "Income" if CASH => (&mut cashflow, true),
                    "Expenses" if CASH => (&mut cashflow, false),
                    "Assets" if WEALTH => (&mut wealth, true),
                    "Liabilities" if WEALTH => (&mut wealth, false),
                    _ => return Ok(()),
                };
                let (_, pair) = buckets
                    .get_mut(month)
                    .expect("flow month is within the report window");
                let target = if use_first {
                    &mut pair.first
                } else {
                    &mut pair.second
                };
                add_amount(target, commodity, Decimal::parse_str(amount)?)
            },
        )?;
        Ok((cashflow, wealth, opening))
    }

    pub fn top_expenses(
        &self,
        date_from: NaiveDate,
        date_to: NaiveDate,
        operating_currency: &str,
        limit: usize,
    ) -> Result<ExpenseReport, StoreError> {
        self.expense_report(
            date_from,
            date_to,
            operating_currency,
            limit,
            FlowSource::Units,
            |account| account,
        )
    }

    /// Rank top-level expense subtrees by their dated, exact operating-currency spend.
    pub fn top_expense_categories(
        &self,
        date_from: NaiveDate,
        date_to: NaiveDate,
        operating_currency: &str,
        limit: usize,
    ) -> Result<ExpenseReport, StoreError> {
        self.expense_report(
            date_from,
            date_to,
            operating_currency,
            limit,
            FlowSource::Units,
            top_category,
        )
    }

    pub fn overview_expense_categories(
        &self,
        from: NaiveDate,
        to: NaiveDate,
        conversion: &ConversionMode,
        limit: usize,
    ) -> Result<Vec<OverviewExpense>, StoreError> {
        if let Some(quote) = conversion_quote(conversion) {
            let report = self.expense_report(
                from,
                to,
                quote,
                limit,
                flow_source(conversion),
                top_category,
            )?;
            return Ok(report
                .rows
                .into_iter()
                .map(|row| OverviewExpense {
                    account: row.account,
                    amount: Some(row.amount),
                    units: None,
                    unpriced_commodities: row.unpriced_commodities,
                })
                .collect());
        }
        let totals = self.expense_inventories(from, to, FlowSource::Units, top_category)?;
        let mut rows = Vec::new();
        for (account, monthly) in totals {
            if rows.len() == limit {
                break;
            }
            let mut units = Inventory::new();
            for inventory in monthly.0.values() {
                add_inventory(&mut units, inventory)?;
            }
            units.retain(|_, amount| !amount.is_zero());
            if !units.is_empty() {
                rows.push(OverviewExpense {
                    account,
                    amount: None,
                    units: Some(units),
                    unpriced_commodities: 0,
                });
            }
        }
        Ok(rows)
    }

    fn expense_report(
        &self,
        date_from: NaiveDate,
        date_to: NaiveDate,
        operating_currency: &str,
        limit: usize,
        source: FlowSource,
        group: fn(&str) -> &str,
    ) -> Result<ExpenseReport, StoreError> {
        let started = Instant::now();
        let totals = self.expense_inventories(date_from, date_to, source, group)?;
        let prices = self.rollup_prices(operating_currency, date_to)?;
        let valuation = Valuation::new(&prices, operating_currency, date_to);
        let mut all_unpriced = BTreeSet::new();
        let mut rows = Vec::with_capacity(totals.len());
        for (account, monthly) in &totals {
            let mut unpriced = BTreeSet::new();
            let amount = monthly.subtotal(&valuation, &mut unpriced)?;
            if !amount.is_zero() || !unpriced.is_empty() {
                let unpriced_commodities = unpriced.len();
                all_unpriced.extend(unpriced);
                rows.push(ExpenseRow {
                    account: account.to_owned(),
                    amount,
                    unpriced_commodities,
                });
            }
        }
        rows.sort_unstable_by(|a, b| {
            b.amount
                .cmp(&a.amount)
                .then_with(|| a.account.cmp(&b.account))
        });
        rows.truncate(limit);
        Ok(ExpenseReport {
            rows,
            unpriced_commodities: all_unpriced.len(),
            elapsed_us: elapsed_us(started),
        })
    }

    fn expense_inventories(
        &self,
        from: NaiveDate,
        to: NaiveDate,
        source: FlowSource,
        group: fn(&str) -> &str,
    ) -> Result<BTreeMap<String, MonthlyInventory>, StoreError> {
        let mut totals = BTreeMap::<String, MonthlyInventory>::new();
        self.visit_valued_flows_source(
            Some(from),
            to,
            true,
            source,
            |date, account, commodity, amount| {
                if account_root(account) == "Expenses" {
                    get_or_default(&mut totals, group(account)).record(
                        date,
                        commodity,
                        Decimal::parse_str(amount)?,
                    )?;
                }
                Ok(())
            },
        )?;
        Ok(totals)
    }

    /// Monthly budgets recur until replaced by a newer directive for the same account.
    pub fn budget_progress(
        &self,
        month: &str,
        operating_currency: &str,
    ) -> Result<BudgetReport, StoreError> {
        self.build_budget_progress(
            month_end(parse_month(month)?),
            FlowSource::Units,
            Some(operating_currency),
        )
    }

    pub fn budget_progress_through(
        &self,
        date: NaiveDate,
        conversion: &ConversionMode,
    ) -> Result<BudgetReport, StoreError> {
        self.build_budget_progress(date, flow_source(conversion), conversion_quote(conversion))
    }

    fn build_budget_progress(
        &self,
        date: NaiveDate,
        source: FlowSource,
        quote: Option<&str>,
    ) -> Result<BudgetReport, StoreError> {
        let started = Instant::now();
        let first = month_start(date);
        let mut budgets = BTreeMap::<String, BudgetAccum>::new();
        {
            let mut stmt = self.conn.prepare_cached(
                "SELECT data FROM customs WHERE custom_type = 'budget' AND date <= ?1
                 ORDER BY date DESC, entry_order DESC",
            )?;
            let mut rows = stmt.query([date.to_string()])?;
            while let Some(row) = rows.next()? {
                let custom: Custom = serde_json::from_str(text(row, 0)?)?;
                if let Some((account, target)) = parse_monthly_budget(&custom.values) {
                    budgets
                        .entry(account.to_owned())
                        .or_insert_with(|| BudgetAccum {
                            target,
                            actual: Inventory::new(),
                        });
                }
            }
        }
        let mut rows = Vec::with_capacity(budgets.len());
        if !budgets.is_empty() {
            self.visit_flows_source(
                Some(first),
                date,
                source,
                |_, account, commodity, amount| {
                    let mut ancestor = account;
                    let mut number = None;
                    loop {
                        if let Some(budget) = budgets.get_mut(ancestor) {
                            let amount = match number {
                                Some(number) => number,
                                None => {
                                    let parsed = Decimal::parse_str(amount)?;
                                    number = Some(parsed);
                                    parsed
                                }
                            };
                            add_amount(&mut budget.actual, commodity, amount)?;
                        }
                        let Some((parent, _)) = ancestor.rsplit_once(':') else {
                            break;
                        };
                        ancestor = parent;
                    }
                    Ok(())
                },
            )?;
            let prices = quote
                .map(|quote| {
                    self.rollup_prices(quote, date)
                        .map(|prices| (prices, quote))
                })
                .transpose()?;
            let valuation = prices
                .as_ref()
                .map(|(prices, quote)| Valuation::new(prices, quote, date));
            for (account, mut budget) in budgets {
                budget.actual.retain(|_, amount| !amount.is_zero());
                let (actual_value, actual_unpriced, target_value, unpriced_commodities) =
                    match &valuation {
                        Some(valuation) => {
                            let mut unpriced = BTreeSet::new();
                            let actual = valuation.subtotal(&budget.actual, &mut unpriced)?;
                            let actual_unpriced = unpriced.len();
                            let target = valuation
                                .convert(budget.target.number, &budget.target.commodity)?;
                            if target.is_none() {
                                unpriced.insert(&budget.target.commodity);
                            }
                            (actual, actual_unpriced, target, unpriced.len())
                        }
                        None => {
                            let actual = budget
                                .actual
                                .get(&budget.target.commodity)
                                .copied()
                                .unwrap_or_default();
                            let incomparable = budget
                                .actual
                                .keys()
                                .filter(|commodity| *commodity != &budget.target.commodity)
                                .count();
                            (
                                actual,
                                incomparable,
                                Some(budget.target.number),
                                incomparable,
                            )
                        }
                    };
                let remaining = target_value
                    .filter(|_| actual_unpriced == 0)
                    .map(|target| target.checked_sub(actual_value))
                    .transpose()?;
                rows.push(BudgetRow {
                    account,
                    target: budget.target,
                    target_value,
                    actual: Balances {
                        units: budget.actual,
                        value: actual_value,
                        unpriced_commodities: actual_unpriced,
                    },
                    remaining,
                    unpriced_commodities,
                });
            }
        }
        Ok(BudgetReport {
            month: month_key(first),
            date,
            rows,
            elapsed_us: elapsed_us(started),
        })
    }

    pub fn multi_year_comparison(
        &self,
        root_types: &[AccountType],
        years: &[i32],
        operating_currency: &str,
        conversion: &ConversionMode,
    ) -> Result<MultiYearReport, StoreError> {
        let started = Instant::now();
        let active_years = if years.is_empty() {
            self.default_comparison_years(4)?
        } else {
            years.to_vec()
        };
        if active_years.is_empty() {
            return Ok(MultiYearReport {
                years: active_years,
                rows: Vec::new(),
                elapsed_us: elapsed_us(started),
            });
        }
        let period_only = !root_types.is_empty()
            && root_types
                .iter()
                .all(|kind| matches!(kind, AccountType::Income | AccountType::Expenses));
        let quote = match conversion {
            ConversionMode::Market(ccy) | ConversionMode::AtCost(ccy) if !ccy.is_empty() => {
                ccy.as_str()
            }
            _ => operating_currency,
        };
        let flow_source = match conversion {
            ConversionMode::AtCost(_) => FlowSource::Cost,
            ConversionMode::Market(_) | ConversionMode::Units => FlowSource::Units,
        };
        let min_year = *active_years.iter().min().expect("non-empty years");
        let max_year = *active_years.iter().max().expect("non-empty years");
        let prices = match conversion {
            ConversionMode::Market(_) | ConversionMode::AtCost(_) => {
                self.rollup_prices(quote, year_end(max_year))?
            }
            ConversionMode::Units => PriceMap::default(),
        };
        let include = |account: &str| {
            AccountType::from_account(account)
                .is_some_and(|kind| root_types.is_empty() || root_types.contains(&kind))
        };

        let table = match flow_source {
            FlowSource::Units => "monthly_account_flows",
            FlowSource::Cost => "monthly_account_cost_flows",
        };
        let year_count = active_years.len();

        let mut tree_rows: Vec<MultiYearNode>;
        if period_only {
            let mut year_slots: BTreeMap<i32, Vec<usize>> = BTreeMap::new();
            for (idx, &year) in active_years.iter().enumerate() {
                year_slots.entry(year).or_default().push(idx);
            }
            let mut accounts = BTreeMap::<String, MultiYearAccum<MonthlyInventory>>::new();
            let from_month = format!("{min_year:04}-01");
            let to_month = format!("{max_year:04}-12");
            let sql = format!(
                "SELECT month, account, commodity, amount FROM {table}
                 WHERE month >= ?1 AND month <= ?2"
            );
            let mut stmt = self.conn.prepare_cached(&sql)?;
            let mut rows = stmt.query(params![from_month, to_month])?;
            while let Some(row) = rows.next()? {
                let month_str = text(row, 0)?;
                let account = text(row, 1)?;
                if !include(account) {
                    continue;
                }
                let first = parse_month(month_str)?;
                let Some(slots) = year_slots.get(&first.year()) else {
                    continue;
                };
                let date = month_end(first);
                let commodity = text(row, 2)?;
                let amount = Decimal::parse_str(text(row, 3)?)?;
                let accum = accounts
                    .entry(account.to_owned())
                    .or_insert_with(|| MultiYearAccum::new(year_count));
                for &slot in slots {
                    accum.current[slot].record(date, commodity, amount)?;
                }
            }
            tree_rows = fold_multi_year_nodes(accounts, &active_years, conversion, &prices, quote)?;
        } else {
            let mut accounts = BTreeMap::<String, MultiYearAccum<Inventory>>::new();
            let to_month = format!("{max_year:04}-12");
            let sql = format!(
                "SELECT month, account, commodity, amount FROM {table}
                 WHERE month <= ?1"
            );
            let mut stmt = self.conn.prepare_cached(&sql)?;
            let mut rows = stmt.query(params![to_month])?;
            while let Some(row) = rows.next()? {
                let month_str = text(row, 0)?;
                let account = text(row, 1)?;
                if !include(account) {
                    continue;
                }
                let first = parse_month(month_str)?;
                let flow_year = first.year();
                let commodity = text(row, 2)?;
                let amount = Decimal::parse_str(text(row, 3)?)?;
                let accum = accounts
                    .entry(account.to_owned())
                    .or_insert_with(|| MultiYearAccum::new(year_count));
                for (slot, &target_year) in active_years.iter().enumerate() {
                    if flow_year <= target_year {
                        accum.current[slot].record(year_end(target_year), commodity, amount)?;
                    }
                }
            }
            tree_rows = fold_multi_year_nodes(accounts, &active_years, conversion, &prices, quote)?;
        }

        let drivers = if active_years.len() >= 2 {
            let prev_year = active_years[active_years.len() - 2];
            let curr_year = active_years[active_years.len() - 1];
            self.compute_top_driver_payees(
                root_types,
                prev_year,
                curr_year,
                period_only,
                conversion,
                &prices,
                quote,
            )?
        } else {
            BTreeMap::new()
        };

        let mut rows = Vec::new();
        for root in tree_rows.drain(..) {
            flatten_multi_year_node(root, 0, &drivers, &mut rows);
        }

        Ok(MultiYearReport {
            years: active_years,
            rows,
            elapsed_us: elapsed_us(started),
        })
    }

    pub fn cashflow_sankey(
        &self,
        date_from: NaiveDate,
        date_to: NaiveDate,
        operating_currency: &str,
    ) -> Result<SankeyData, StoreError> {
        let started = Instant::now();
        validate_window(date_from, date_to)?;
        let mut income_groups = BTreeMap::<String, MonthlyInventory>::new();
        let mut income_subgroups = BTreeMap::<String, MonthlyInventory>::new();
        let mut expense_groups_map = BTreeMap::<String, MonthlyInventory>::new();
        let mut income_total_inv = MonthlyInventory::default();
        let mut expense_total_inv = MonthlyInventory::default();

        self.visit_valued_flows(
            Some(date_from),
            date_to,
            true,
            |date, account, commodity, amount| {
                let root = account_root(account);
                if root == "Income" {
                    let parsed = Decimal::parse_str(amount)?;
                    let category = top_category(account);
                    get_or_default(&mut income_groups, category).record(date, commodity, parsed)?;
                    let sub_category = account.split(':').take(3).collect::<Vec<_>>().join(":");
                    get_or_default(&mut income_subgroups, &sub_category)
                        .record(date, commodity, parsed)?;
                    income_total_inv.record(date, commodity, parsed)?;
                } else if root == "Expenses" {
                    let parsed = Decimal::parse_str(amount)?;
                    let category = top_category(account);
                    get_or_default(&mut expense_groups_map, category)
                        .record(date, commodity, parsed)?;
                    expense_total_inv.record(date, commodity, parsed)?;
                }
                Ok(())
            },
        )?;

        if income_groups.len() == 1 && income_subgroups.len() > 1 {
            income_groups = income_subgroups;
        }

        let prices = self.rollup_prices(operating_currency, date_to)?;
        let valuation = Valuation::new(&prices, operating_currency, date_to);
        let mut all_unpriced = BTreeSet::new();

        let total_income = income_total_inv
            .subtotal(&valuation, &mut all_unpriced)?
            .checked_neg()?;
        let total_expenses = expense_total_inv.subtotal(&valuation, &mut all_unpriced)?;
        let net_savings = total_income.checked_sub(total_expenses)?;

        let mut income_sources = Vec::with_capacity(income_groups.len());
        for (account, monthly) in &income_groups {
            let mut unpriced = BTreeSet::new();
            let amount = monthly.subtotal(&valuation, &mut unpriced)?.checked_neg()?;
            if !amount.is_zero() {
                income_sources.push((account.clone(), amount));
            }
        }
        income_sources.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

        let mut expense_groups = Vec::with_capacity(expense_groups_map.len());
        for (account, monthly) in &expense_groups_map {
            let mut unpriced = BTreeSet::new();
            let amount = monthly.subtotal(&valuation, &mut unpriced)?;
            if !amount.is_zero() {
                expense_groups.push((account.clone(), amount));
            }
        }
        expense_groups.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

        Ok(SankeyData {
            income_sources,
            total_income,
            expense_groups,
            total_expenses,
            net_savings,
            unpriced_commodities: all_unpriced.len(),
            elapsed_us: elapsed_us(started),
        })
    }

    pub fn expense_treemap(
        &self,
        date_from: NaiveDate,
        date_to: NaiveDate,
        operating_currency: &str,
        max_depth: usize,
    ) -> Result<TreemapNode, StoreError> {
        validate_window(date_from, date_to)?;
        let mut accounts = BTreeMap::<String, TreemapAccum>::new();
        self.visit_valued_flows(
            Some(date_from),
            date_to,
            true,
            |date, account, commodity, amount| {
                if account_root(account) == "Expenses" {
                    let target = truncate_account_depth(account, max_depth);
                    let parsed = Decimal::parse_str(amount)?;
                    get_or_default(&mut accounts, target)
                        .current
                        .record(date, commodity, parsed)?;
                }
                Ok(())
            },
        )?;
        let prices = self.rollup_prices(operating_currency, date_to)?;
        let valuation = Valuation::new(&prices, operating_currency, date_to);

        let mut root_opt: Option<TreemapRaw> = None;
        while let Some((account, mut node)) = accounts.pop_last() {
            node.descendants.absorb(node.current)?;
            let mut unpriced = BTreeSet::new();
            let value = node.descendants.subtotal(&valuation, &mut unpriced)?;
            node.children.sort_unstable_by(|a, b| {
                b.value
                    .cmp(&a.value)
                    .then_with(|| a.account.cmp(&b.account))
            });
            let label = account
                .rsplit(':')
                .next()
                .unwrap_or(account.as_str())
                .to_owned();
            let raw = TreemapRaw {
                account: account.clone(),
                label,
                value,
                children: node.children,
            };
            if let Some((parent_name, _)) = account.rsplit_once(':') {
                let parent = accounts.entry(parent_name.to_owned()).or_default();
                parent.descendants.absorb(node.descendants)?;
                if !raw.value.is_zero() || !raw.children.is_empty() {
                    parent.children.push(raw);
                }
            } else {
                root_opt = Some(raw);
            }
        }

        let Some(root) = root_opt else {
            return Ok(TreemapNode {
                account: "Expenses".to_owned(),
                label: "Expenses".to_owned(),
                value: Decimal::ZERO,
                pct: 0.0,
                children: Vec::new(),
            });
        };
        let total_f64 = decimal_to_f64(root.value);
        Ok(finalize_treemap_node(root, total_f64))
    }

    fn default_comparison_years(&self, limit: usize) -> Result<Vec<i32>, StoreError> {
        // An integer cast reads the year prefix of the YYYY-MM month key.
        let mut stmt = self.conn.prepare_cached(
            "SELECT DISTINCT CAST(month AS INTEGER) AS y
             FROM monthly_account_flows
             ORDER BY y DESC
             LIMIT ?1",
        )?;
        let mut years: Vec<i32> = stmt
            .query_map([limit as i64], |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        years.reverse();
        Ok(years)
    }

    #[allow(clippy::too_many_arguments)]
    fn compute_top_driver_payees(
        &self,
        root_types: &[AccountType],
        prev_year: i32,
        curr_year: i32,
        period_only: bool,
        conversion: &ConversionMode,
        prices: &PriceMap,
        quote: &str,
    ) -> Result<BTreeMap<String, Vec<(String, Decimal)>>, StoreError> {
        let include = |account: &str| {
            AccountType::from_account(account)
                .is_some_and(|kind| root_types.is_empty() || root_types.contains(&kind))
        };
        let (query_from, query_to) = if period_only {
            let low = prev_year.min(curr_year);
            let high = prev_year.max(curr_year);
            (year_start(low), year_end(high))
        } else {
            (year_start(curr_year), year_end(curr_year))
        };
        let mut deltas = BTreeMap::<String, BTreeMap<String, Decimal>>::new();
        let mut stmt = self.conn.prepare_cached(
            "SELECT t.date, t.payee, t.narration, p.account, p.commodity, p.amount, p.cost_json
             FROM txns t JOIN postings p ON p.txn_id = t.id
             WHERE t.date >= ?1 AND t.date <= ?2
               AND p.commodity IS NOT NULL AND p.amount IS NOT NULL",
        )?;
        let mut rows = stmt.query(params![query_from.to_string(), query_to.to_string()])?;
        while let Some(row) = rows.next()? {
            let account = text(row, 3)?;
            if !include(account) {
                continue;
            }
            let date = parse_date(text(row, 0)?)?;
            let year = date.year();
            if period_only && year != prev_year && year != curr_year {
                continue;
            }
            let sign_is_neg = period_only && year == prev_year && prev_year != curr_year;
            if period_only && prev_year == curr_year {
                continue;
            }
            let commodity = text(row, 4)?;
            let amount_num = Decimal::parse_str(text(row, 5)?)?;
            let cost_json: Option<String> = row.get(6)?;

            let converted = match conversion {
                ConversionMode::Market(_) => {
                    let pricing_date = if period_only {
                        month_end(date)
                    } else {
                        year_end(curr_year)
                    };
                    let val = Valuation::new(prices, quote, pricing_date);
                    val.convert(amount_num, commodity)?
                }
                ConversionMode::AtCost(_) => {
                    let units = Amount {
                        number: amount_num,
                        commodity: commodity.to_owned(),
                    };
                    let cost: Option<CostSpec> =
                        cost_json.as_deref().map(serde_json::from_str).transpose()?;
                    let (cost_num, cost_ccy) = posting_cost_amount(&units, cost.as_ref())?;
                    let pricing_date = if period_only {
                        month_end(date)
                    } else {
                        year_end(curr_year)
                    };
                    let val = Valuation::new(prices, quote, pricing_date);
                    val.convert(cost_num, cost_ccy)?
                }
                ConversionMode::Units => Some(amount_num),
            };
            let Some(mut delta) = converted else {
                continue;
            };
            if delta.is_zero() {
                continue;
            }
            if sign_is_neg {
                delta = delta.checked_neg()?;
            }
            let payee_opt: Option<String> = row.get(1)?;
            let narration = text(row, 2)?;
            let label = payee_opt
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| {
                    let trimmed = narration.trim();
                    if trimmed.is_empty() {
                        "(Unnamed)"
                    } else {
                        trimmed
                    }
                });

            let mut ancestor = account;
            loop {
                let by_payee = get_or_default(&mut deltas, ancestor);
                if let Some(existing) = by_payee.get_mut(label) {
                    *existing = existing.checked_add(delta)?;
                } else {
                    by_payee.insert(label.to_owned(), delta);
                }
                let Some((parent, _)) = ancestor.rsplit_once(':') else {
                    break;
                };
                ancestor = parent;
            }
        }

        let mut result = BTreeMap::new();
        for (account, by_payee) in deltas {
            let mut list: Vec<(String, Decimal)> = by_payee
                .into_iter()
                .filter(|(_, delta)| !delta.is_zero())
                .collect();
            list.sort_unstable_by(|a, b| {
                let abs_a = a.1.checked_abs().unwrap_or(a.1);
                let abs_b = b.1.checked_abs().unwrap_or(b.1);
                abs_b.cmp(&abs_a).then_with(|| a.0.cmp(&b.0))
            });
            list.truncate(5);
            result.insert(account, list);
        }
        Ok(result)
    }

    pub(crate) fn rollup_prices(&self, quote: &str, to: NaiveDate) -> Result<PriceMap, StoreError> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT date, commodity, amount FROM prices WHERE quote = ?1 AND date <= ?2
             ORDER BY date, entry_order",
        )?;
        let mut rows = stmt.query(params![quote, to.to_string()])?;
        let mut prices = PriceMap::default();
        while let Some(row) = rows.next()? {
            prices.insert(
                parse_date(text(row, 0)?)?,
                text(row, 1)?.to_owned(),
                Amount {
                    number: Decimal::parse_str(text(row, 2)?)?,
                    commodity: quote.to_owned(),
                },
            );
        }
        Ok(prices)
    }

    fn visit_valued_flows(
        &self,
        from: Option<NaiveDate>,
        to: NaiveDate,
        monthly: bool,
        visit: impl FnMut(NaiveDate, &str, &str, &str) -> Result<(), StoreError>,
    ) -> Result<(), StoreError> {
        self.visit_valued_flows_source(from, to, monthly, FlowSource::Units, visit)
    }

    fn visit_valued_flows_source(
        &self,
        from: Option<NaiveDate>,
        to: NaiveDate,
        monthly: bool,
        source: FlowSource,
        mut visit: impl FnMut(NaiveDate, &str, &str, &str) -> Result<(), StoreError>,
    ) -> Result<(), StoreError> {
        let buckets = from
            .filter(|_| monthly)
            .map(|from| month_buckets::<()>(from, to))
            .transpose()?;
        self.visit_flows_source(from, to, source, |month, account, commodity, amount| {
            let date = buckets.as_ref().map_or(to, |buckets| buckets[month].0);
            visit(date, account, commodity, amount)
        })
    }

    fn visit_flows_source(
        &self,
        from: Option<NaiveDate>,
        to: NaiveDate,
        source: FlowSource,
        mut visit: impl FnMut(&str, &str, &str, &str) -> Result<(), StoreError>,
    ) -> Result<(), StoreError> {
        // Only partial boundary months read raw postings. Complete months use
        // the exact decimal sums computed during index ingestion.
        let mut full_start = from;
        if let Some(from) = from.filter(|date| date.day() != 1) {
            let edge_end = to.min(month_end(from));
            self.visit_partial_month_source(from, edge_end, source, &mut visit)?;
            if edge_end == to {
                return Ok(());
            }
            full_start = edge_end.succ_opt();
        }
        let full_end = to == month_end(to);
        let from_month = full_start.map(month_key).unwrap_or_default();
        let to_month = month_key(to);
        if from_month < to_month || (full_end && from_month == to_month) {
            let sql = match (source, full_end) {
                (FlowSource::Units, true) => {
                    "SELECT month, account, commodity, amount FROM monthly_account_flows
                     WHERE month >= ?1 AND month <= ?2"
                }
                (FlowSource::Units, false) => {
                    "SELECT month, account, commodity, amount FROM monthly_account_flows
                     WHERE month >= ?1 AND month < ?2"
                }
                (FlowSource::Cost, true) => {
                    "SELECT month, account, commodity, amount FROM monthly_account_cost_flows
                     WHERE month >= ?1 AND month <= ?2"
                }
                (FlowSource::Cost, false) => {
                    "SELECT month, account, commodity, amount FROM monthly_account_cost_flows
                     WHERE month >= ?1 AND month < ?2"
                }
            };
            let mut stmt = self.conn.prepare_cached(sql)?;
            let mut rows = stmt.query(params![from_month, to_month])?;
            while let Some(row) = rows.next()? {
                visit(text(row, 0)?, text(row, 1)?, text(row, 2)?, text(row, 3)?)?;
            }
        }
        if !full_end {
            self.visit_partial_month_source(month_start(to), to, source, &mut visit)?;
        }
        Ok(())
    }

    fn visit_partial_month_source(
        &self,
        from: NaiveDate,
        to: NaiveDate,
        source: FlowSource,
        visit: &mut impl FnMut(&str, &str, &str, &str) -> Result<(), StoreError>,
    ) -> Result<(), StoreError> {
        let month = month_key(from);
        match source {
            FlowSource::Units => {
                let mut stmt = self.conn.prepare_cached(
                    "SELECT p.account, p.commodity, p.amount FROM txns t JOIN postings p ON p.txn_id = t.id
                     WHERE t.date >= ?1 AND t.date <= ?2 AND p.commodity IS NOT NULL AND p.amount IS NOT NULL",
                )?;
                let mut rows = stmt.query(params![from.to_string(), to.to_string()])?;
                while let Some(row) = rows.next()? {
                    visit(&month, text(row, 0)?, text(row, 1)?, text(row, 2)?)?;
                }
            }
            FlowSource::Cost => {
                let mut stmt = self.conn.prepare_cached(
                    "SELECT p.account, p.commodity, p.amount, p.cost_json
                     FROM txns t JOIN postings p ON p.txn_id = t.id
                     WHERE t.date >= ?1 AND t.date <= ?2 AND p.commodity IS NOT NULL AND p.amount IS NOT NULL",
                )?;
                let mut rows = stmt.query(params![from.to_string(), to.to_string()])?;
                while let Some(row) = rows.next()? {
                    let account = text(row, 0)?;
                    let commodity = text(row, 1)?;
                    let amount_str = text(row, 2)?;
                    let cost_json: Option<String> = row.get(3)?;
                    if let Some(cost_json) = cost_json {
                        let units = Amount {
                            number: Decimal::parse_str(amount_str)?,
                            commodity: commodity.to_owned(),
                        };
                        let cost: CostSpec = serde_json::from_str(&cost_json)?;
                        let (cost_num, cost_ccy) = posting_cost_amount(&units, Some(&cost))?;
                        let cost_str = cost_num.to_string();
                        visit(&month, account, cost_ccy, &cost_str)?;
                    } else {
                        visit(&month, account, commodity, amount_str)?;
                    }
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum FlowSource {
    Units,
    Cost,
}

type MonthlyPairs = BTreeMap<String, (NaiveDate, Pair)>;

fn flow_source(conversion: &ConversionMode) -> FlowSource {
    match conversion {
        ConversionMode::AtCost(_) => FlowSource::Cost,
        ConversionMode::Market(_) | ConversionMode::Units => FlowSource::Units,
    }
}

fn conversion_quote(conversion: &ConversionMode) -> Option<&str> {
    match conversion {
        ConversionMode::Market(quote) | ConversionMode::AtCost(quote) => Some(quote),
        ConversionMode::Units => None,
    }
}

fn add_pair(target: &mut Pair, source: &Pair) -> Result<(), StoreError> {
    add_inventory(&mut target.first, &source.first)?;
    add_inventory(&mut target.second, &source.second)
}

fn priced_overview(
    pair: &Pair,
    valuation: &Valuation<'_>,
    cashflow: bool,
) -> Result<(Decimal, Decimal, Decimal, usize), StoreError> {
    let mut missing = BTreeSet::new();
    let mut first = valuation.subtotal(&pair.first, &mut missing)?;
    let mut second = valuation.subtotal(&pair.second, &mut missing)?;
    if cashflow {
        first = first.checked_neg()?;
    } else {
        second = second.checked_neg()?;
    }
    Ok((first, second, first.checked_sub(second)?, missing.len()))
}

fn signed_inventory(inventory: &Inventory, negate: bool) -> Result<Inventory, StoreError> {
    inventory
        .iter()
        .filter(|(_, amount)| !amount.is_zero())
        .map(|(commodity, &amount)| {
            Ok((
                commodity.clone(),
                if negate {
                    amount.checked_neg()?
                } else {
                    amount
                },
            ))
        })
        .collect()
}

pub(crate) struct Valuation<'a> {
    prices: &'a PriceMap,
    quote: &'a str,
    date: NaiveDate,
}

impl<'a> Valuation<'a> {
    pub(crate) fn new(prices: &'a PriceMap, quote: &'a str, date: NaiveDate) -> Self {
        Self {
            prices,
            quote,
            date,
        }
    }

    pub(crate) fn convert(
        &self,
        amount: Decimal,
        commodity: &str,
    ) -> Result<Option<Decimal>, StoreError> {
        if amount.is_zero() || commodity == self.quote {
            return Ok(Some(amount));
        }
        Ok(self
            .prices
            .get(commodity, self.quote, self.date)
            .map(|rate| amount.mul_rounded_to_max_scale(rate))
            .transpose()?)
    }

    pub(crate) fn subtotal<'b>(
        &self,
        units: &'b Inventory,
        unpriced: &mut BTreeSet<&'b str>,
    ) -> Result<Decimal, StoreError> {
        let mut value = Decimal::ZERO;
        for (commodity, &amount) in units {
            if let Some(converted) = self.convert(amount, commodity)? {
                value = value.checked_add(converted)?;
            } else {
                unpriced.insert(commodity);
            }
        }
        Ok(value)
    }

    pub(crate) fn balances(&self, mut units: Inventory) -> Result<Balances, StoreError> {
        units.retain(|_, amount| !amount.is_zero());
        let mut unpriced = BTreeSet::new();
        let value = self.subtotal(&units, &mut unpriced)?;
        let unpriced_commodities = unpriced.len();
        Ok(Balances {
            units,
            value,
            unpriced_commodities,
        })
    }
}

fn native_units_balances(mut units: Inventory) -> Balances {
    units.retain(|_, amount| !amount.is_zero());
    let (value, unpriced_commodities) = match units.len() {
        0 => (Decimal::ZERO, 0),
        1 => (*units.values().next().expect("single commodity"), 0),
        count => (Decimal::ZERO, count),
    };
    Balances {
        units,
        value,
        unpriced_commodities,
    }
}

fn compute_balance_delta(
    total: &Balances,
    prior_total: &Balances,
    units_mode: bool,
) -> Result<Option<Decimal>, StoreError> {
    if total.unpriced_commodities != 0 || prior_total.unpriced_commodities != 0 {
        return Ok(None);
    }
    if units_mode
        && let (Some(curr_ccy), Some(prev_ccy)) =
            (total.units.keys().next(), prior_total.units.keys().next())
        && curr_ccy != prev_ccy
    {
        return Ok(None);
    }
    Ok(Some(total.value.checked_sub(prior_total.value)?))
}

trait AccountInventory: Default {
    const MONTHLY: bool;

    fn record(
        &mut self,
        date: NaiveDate,
        commodity: &str,
        units: Decimal,
    ) -> Result<(), StoreError>;
    fn add_units(&mut self, other: &Self) -> Result<(), StoreError>;
    fn has_units(&self) -> bool;
    fn balances(&self, valuation: &Valuation<'_>) -> Result<Balances, StoreError>;
    fn balances_with_mode(&self, valuation: Option<&Valuation<'_>>)
    -> Result<Balances, StoreError>;

    fn absorb(&mut self, other: Self) -> Result<(), StoreError> {
        if self.has_units() {
            self.add_units(&other)?;
        } else {
            *self = other;
        }
        Ok(())
    }
}

impl AccountInventory for Inventory {
    const MONTHLY: bool = false;

    fn record(&mut self, _: NaiveDate, commodity: &str, units: Decimal) -> Result<(), StoreError> {
        add_amount(self, commodity, units)
    }

    fn add_units(&mut self, other: &Self) -> Result<(), StoreError> {
        add_inventory(self, other)
    }

    fn has_units(&self) -> bool {
        self.values().any(|units| !units.is_zero())
    }

    fn balances(&self, valuation: &Valuation<'_>) -> Result<Balances, StoreError> {
        valuation.balances(self.clone())
    }

    fn balances_with_mode(
        &self,
        valuation: Option<&Valuation<'_>>,
    ) -> Result<Balances, StoreError> {
        match valuation {
            Some(valuation) => self.balances(valuation),
            None => Ok(native_units_balances(self.clone())),
        }
    }
}

#[derive(Default)]
struct MonthlyInventory(BTreeMap<NaiveDate, Inventory>);

impl MonthlyInventory {
    fn subtotal<'a>(
        &'a self,
        valuation: &Valuation<'_>,
        unpriced: &mut BTreeSet<&'a str>,
    ) -> Result<Decimal, StoreError> {
        let mut value = Decimal::ZERO;
        for (&date, units) in &self.0 {
            let month = Valuation::new(valuation.prices, valuation.quote, date);
            value = value.checked_add(month.subtotal(units, unpriced)?)?;
        }
        Ok(value)
    }
}

impl AccountInventory for MonthlyInventory {
    const MONTHLY: bool = true;

    fn record(
        &mut self,
        date: NaiveDate,
        commodity: &str,
        units: Decimal,
    ) -> Result<(), StoreError> {
        if !units.is_zero() {
            add_amount(self.0.entry(date).or_default(), commodity, units)?;
        }
        Ok(())
    }

    fn add_units(&mut self, other: &Self) -> Result<(), StoreError> {
        for (&date, units) in &other.0 {
            add_inventory(self.0.entry(date).or_default(), units)?;
        }
        Ok(())
    }

    fn has_units(&self) -> bool {
        self.0.values().any(AccountInventory::has_units)
    }

    fn balances(&self, valuation: &Valuation<'_>) -> Result<Balances, StoreError> {
        let mut units = Inventory::new();
        for inventory in self.0.values() {
            add_inventory(&mut units, inventory)?;
        }
        units.retain(|_, amount| !amount.is_zero());
        let mut unpriced = BTreeSet::new();
        let value = self.subtotal(valuation, &mut unpriced)?;
        Ok(Balances {
            units,
            value,
            unpriced_commodities: unpriced.len(),
        })
    }

    fn balances_with_mode(
        &self,
        valuation: Option<&Valuation<'_>>,
    ) -> Result<Balances, StoreError> {
        match valuation {
            Some(valuation) => self.balances(valuation),
            None => {
                let mut units = Inventory::new();
                for inventory in self.0.values() {
                    add_inventory(&mut units, inventory)?;
                }
                Ok(native_units_balances(units))
            }
        }
    }
}

struct MultiYearAccum<T> {
    current: Vec<T>,
    descendants: Vec<T>,
    children: Vec<MultiYearNode>,
}

impl<T: Default> MultiYearAccum<T> {
    fn new(years: usize) -> Self {
        Self {
            current: (0..years).map(|_| T::default()).collect(),
            descendants: (0..years).map(|_| T::default()).collect(),
            children: Vec::new(),
        }
    }
}

struct MultiYearNode {
    account: String,
    values_by_year: Vec<Decimal>,
    units_by_year: Vec<Inventory>,
    unpriced_by_year: Vec<usize>,
    latest_delta: Decimal,
    children: Vec<MultiYearNode>,
}

fn fold_multi_year_nodes<T: AccountInventory>(
    mut accounts: BTreeMap<String, MultiYearAccum<T>>,
    years: &[i32],
    conversion: &ConversionMode,
    prices: &PriceMap,
    quote: &str,
) -> Result<Vec<MultiYearNode>, StoreError> {
    let year_count = years.len();
    let mut roots = Vec::new();
    while let Some((account, mut node)) = accounts.pop_last() {
        let mut values_by_year = Vec::with_capacity(year_count);
        let mut units_by_year = Vec::with_capacity(year_count);
        let mut unpriced_by_year = Vec::with_capacity(year_count);
        let mut any_nonzero = !node.children.is_empty();

        for (i, &year) in years.iter().enumerate() {
            let mut slot = std::mem::take(&mut node.current[i]);
            let desc = std::mem::take(&mut node.descendants[i]);
            slot.absorb(desc)?;
            let valuation = match conversion {
                ConversionMode::Market(_) | ConversionMode::AtCost(_) => {
                    Some(Valuation::new(prices, quote, year_end(year)))
                }
                ConversionMode::Units => None,
            };
            let bal = slot.balances_with_mode(valuation.as_ref())?;
            if !bal.value.is_zero() || !bal.units.is_empty() {
                any_nonzero = true;
            }
            values_by_year.push(bal.value);
            units_by_year.push(bal.units);
            unpriced_by_year.push(bal.unpriced_commodities);
            node.current[i] = slot;
        }
        if !any_nonzero {
            continue;
        }
        node.children.reverse();
        let latest_delta = if year_count >= 2 {
            values_by_year[year_count - 1].checked_sub(values_by_year[year_count - 2])?
        } else {
            Decimal::ZERO
        };
        let parent_name = account.rsplit_once(':').map(|(name, _)| name.to_owned());
        let result = MultiYearNode {
            account,
            values_by_year,
            units_by_year,
            unpriced_by_year,
            latest_delta,
            children: node.children,
        };
        if let Some(parent_name) = parent_name {
            let parent = accounts
                .entry(parent_name)
                .or_insert_with(|| MultiYearAccum::new(year_count));
            for (dst, src) in parent.descendants.iter_mut().zip(node.current) {
                dst.absorb(src)?;
            }
            parent.children.push(result);
        } else {
            roots.push(result);
        }
    }
    roots.reverse();
    Ok(roots)
}

fn flatten_multi_year_node(
    node: MultiYearNode,
    depth: usize,
    drivers: &BTreeMap<String, Vec<(String, Decimal)>>,
    out: &mut Vec<MultiYearRow>,
) {
    let top_driver_payees = drivers.get(&node.account).cloned().unwrap_or_default();
    out.push(MultiYearRow {
        account: node.account,
        depth,
        values_by_year: node.values_by_year,
        units_by_year: node.units_by_year,
        unpriced_by_year: node.unpriced_by_year,
        latest_delta: node.latest_delta,
        top_driver_payees,
    });
    for child in node.children {
        flatten_multi_year_node(child, depth + 1, drivers, out);
    }
}

#[derive(Default)]
struct TreemapAccum {
    current: MonthlyInventory,
    descendants: MonthlyInventory,
    children: Vec<TreemapRaw>,
}

struct TreemapRaw {
    account: String,
    label: String,
    value: Decimal,
    children: Vec<TreemapRaw>,
}

fn finalize_treemap_node(raw: TreemapRaw, total_f64: f64) -> TreemapNode {
    let pct = if total_f64 == 0.0 {
        0.0
    } else {
        (decimal_to_f64(raw.value) / total_f64) * 100.0
    };
    let children = raw
        .children
        .into_iter()
        .map(|child| finalize_treemap_node(child, total_f64))
        .collect();
    TreemapNode {
        account: raw.account,
        label: raw.label,
        value: raw.value,
        pct,
        children,
    }
}

fn top_category(account: &str) -> &str {
    account
        .match_indices(':')
        .nth(1)
        .map_or(account, |(end, _)| &account[..end])
}

fn truncate_account_depth(account: &str, max_depth: usize) -> &str {
    account
        .match_indices(':')
        .nth(max_depth)
        .map_or(account, |(end, _)| &account[..end])
}

fn decimal_to_f64(value: Decimal) -> f64 {
    let scale = 10_f64.powi(i32::from(value.scale()));
    (value.mantissa() as f64) / scale
}

fn year_start(year: i32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, 1, 1).expect("valid calendar year")
}

fn year_end(year: i32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, 12, 31).expect("valid calendar year")
}

fn get_or_default<'a, T: Default>(map: &'a mut BTreeMap<String, T>, key: &str) -> &'a mut T {
    if map.contains_key(key) {
        map.get_mut(key).expect("key was present")
    } else {
        map.entry(key.to_owned()).or_default()
    }
}

pub(crate) fn add_amount(
    units: &mut Inventory,
    commodity: &str,
    amount: Decimal,
) -> Result<(), StoreError> {
    if !amount.is_zero() {
        if let Some(previous) = units.get_mut(commodity) {
            *previous = previous.checked_add(amount)?;
        } else {
            units.insert(commodity.to_owned(), amount);
        }
    }
    Ok(())
}

pub(crate) fn add_inventory(units: &mut Inventory, extra: &Inventory) -> Result<(), StoreError> {
    for (commodity, &amount) in extra {
        add_amount(units, commodity, amount)?;
    }
    Ok(())
}

fn account_root(account: &str) -> &str {
    account.split_once(':').map_or(account, |(root, _)| root)
}

fn text<'a>(row: &'a Row<'_>, column: usize) -> Result<&'a str, rusqlite::Error> {
    row.get_ref(column)?.as_str().map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(column, Type::Text, Box::new(error))
    })
}

fn parse_date(value: &str) -> Result<NaiveDate, StoreError> {
    value
        .parse()
        .map_err(|_| StoreError::InvalidData(format!("invalid date: {value}")))
}

fn optional_date(row: &Row<'_>, column: usize) -> Result<Option<NaiveDate>, StoreError> {
    row.get::<_, Option<String>>(column)?
        .as_deref()
        .map(parse_date)
        .transpose()
}

fn parse_month(month: &str) -> Result<NaiveDate, StoreError> {
    if month.len() == 7 && month.as_bytes()[4] == b'-' {
        let first = parse_date(&format!("{month}-01"))?;
        if month_key(first) == month {
            return Ok(first);
        }
    }
    Err(StoreError::InvalidData(format!(
        "invalid budget month (expected YYYY-MM): {month}"
    )))
}

pub(crate) fn month_start(date: NaiveDate) -> NaiveDate {
    date.with_day(1).expect("every month has a first day")
}

pub(crate) fn month_end(date: NaiveDate) -> NaiveDate {
    month_start(date)
        .checked_add_months(Months::new(1))
        .and_then(|next| next.pred_opt())
        .unwrap_or(NaiveDate::MAX)
}

pub(crate) fn month_key(date: NaiveDate) -> String {
    date.format("%Y-%m").to_string()
}

fn previous_period_start(from: NaiveDate, to: NaiveDate, prior_end: NaiveDate) -> NaiveDate {
    if from.day() == 1 && to == month_end(to) {
        let months =
            ((to.year() - from.year()) * 12 + to.month() as i32 - from.month() as i32 + 1) as u32;
        from.checked_sub_months(Months::new(months))
            .unwrap_or(NaiveDate::MIN)
    } else {
        let days = to.signed_duration_since(from).num_days() as u64;
        prior_end
            .checked_sub_days(Days::new(days))
            .unwrap_or(NaiveDate::MIN)
    }
}

pub(crate) fn validate_window(from: NaiveDate, to: NaiveDate) -> Result<(), StoreError> {
    if from > to {
        return Err(StoreError::InvalidData(format!(
            "report start {from} is after end {to}"
        )));
    }
    Ok(())
}

pub(crate) fn month_buckets<T: Default>(
    from: NaiveDate,
    to: NaiveDate,
) -> Result<BTreeMap<String, (NaiveDate, T)>, StoreError> {
    validate_window(from, to)?;
    let mut buckets = BTreeMap::new();
    let mut current = from;
    loop {
        let end = to.min(month_end(current));
        buckets.insert(month_key(current), (end, T::default()));
        if end == to {
            return Ok(buckets);
        }
        current = end.succ_opt().expect("bucket end is before report end");
    }
}

fn parse_monthly_budget(values: &[String]) -> Option<(&str, Amount)> {
    let (account, period, number, commodity) = match values {
        [account, period, amount] => {
            let mut parts = amount.split_whitespace();
            let number = parts.next()?;
            let commodity = parts.next()?;
            if parts.next().is_some() {
                return None;
            }
            (account, period, number, commodity)
        }
        [account, period, number, commodity] => {
            (account, period, number.as_str(), commodity.as_str())
        }
        _ => return None,
    };
    if period != "monthly" || AccountType::from_account(account).is_none() || commodity.is_empty() {
        return None;
    }
    let number = Decimal::parse_str(number).ok()?;
    Some((
        account,
        Amount {
            number,
            commodity: commodity.to_owned(),
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use openbeans_core::{book, parse_text};

    fn store() -> Store {
        let mut ledger = parse_text(
            "rollups.beancount",
            r#"
option "operating_currency" "USD"
2023-12-01 open Assets:Cash
2023-12-01 open Liabilities:Loan USD
2023-12-01 open Income:Salary USD
2023-12-01 open Expenses:Food:Groceries EUR
2023-12-01 open Expenses:Foodish GBP
2023-12-01 open Expenses:Dormant USD
2024-01-01 custom "budget" Expenses:Food "monthly" 12 EUR
2024-01-01 * "January pay"
  Assets:Cash 100 USD
  Income:Salary -100 USD
2024-01-01 * "Loan"
  Assets:Cash 20 USD
  Liabilities:Loan -20 USD
2024-01-01 * "Before the selected window"
  Expenses:Food:Groceries 10 EUR
  Assets:Cash -10 EUR
2024-01-20 custom "budget" Expenses:Food "monthly" 20 EUR
2024-01-20 * "January groceries"
  Expenses:Food:Groceries 10 EUR
  Assets:Cash -10 EUR
2024-01-25 * "January unpriced expense"
  Expenses:Foodish 1 GBP
  Assets:Cash -1 GBP
2024-01-31 price EUR 1.20 USD
2024-01-31 price EUR 1.25 USD
2024-02-05 price EUR 1.50 USD
2024-02-10 * "February pay"
  Assets:Cash 30 USD
  Income:Salary -30 USD
2024-02-20 * "February groceries and unrelated expense"
  Expenses:Food:Groceries 10 EUR
  Assets:Cash -10 EUR
  Expenses:Foodish 1 GBP
  Assets:Cash -1 GBP
2024-03-01 custom "budget" Expenses:Food "monthly" 999 USD
2024-03-01 price EUR 2 USD
2024-03-10 * "Last day of the selected window"
  Expenses:Food:Groceries 10 EUR
  Assets:Cash -10 EUR
2024-03-15 price EUR 3 USD
2024-03-15 * "After the selected window"
  Expenses:Food:Groceries 10 EUR
  Assets:Cash -10 EUR
"#,
        );
        book(&mut ledger);
        let mut store = Store::open_in_memory().unwrap();
        store.ingest(&ledger).unwrap();
        store
    }

    fn date(value: &str) -> NaiveDate {
        value.parse().unwrap()
    }

    fn decimal(value: &str) -> Decimal {
        Decimal::parse_str(value).unwrap()
    }

    #[test]
    fn partial_months_and_full_month_rollups_use_their_own_price_dates() {
        let store = store();
        let from = date("2024-01-15");
        let to = date("2024-03-10");
        let cashflow = store.monthly_cashflow_series(from, to, "USD").unwrap();
        let flows: Vec<_> = cashflow
            .points
            .iter()
            .map(|point| {
                (
                    point.date,
                    point.expenses,
                    point.net,
                    point.unpriced_commodities,
                )
            })
            .collect();
        assert_eq!(
            flows,
            [
                (date("2024-01-31"), decimal("12.5"), decimal("-12.5"), 1),
                (date("2024-02-29"), decimal("15"), decimal("15"), 1),
                (to, decimal("20"), decimal("-20"), 0),
            ]
        );

        let net_worth = store.net_worth_series(from, to, "USD").unwrap();
        let snapshots: Vec<_> = net_worth
            .points
            .iter()
            .map(|point| {
                (
                    point.assets,
                    point.liabilities,
                    point.net_worth,
                    point.unpriced_commodities,
                )
            })
            .collect();
        assert_eq!(
            snapshots,
            [
                (decimal("95"), decimal("20"), decimal("75"), 1),
                (decimal("105"), decimal("20"), decimal("85"), 1),
                (decimal("70"), decimal("20"), decimal("50"), 1),
            ]
        );

        let expenses = store.top_expenses(from, to, "USD", 1).unwrap();
        assert_eq!(expenses.rows[0].account, "Expenses:Food:Groceries");
        assert_eq!(expenses.rows[0].amount, decimal("47.5"));
        assert_eq!(expenses.unpriced_commodities, 1);

        let statement = store
            .account_tree(&[AccountType::Expenses], from, to, "USD", true)
            .unwrap();
        let root = &statement.roots[0];
        let food = &root.children[0];
        assert_eq!(food.total.value, decimal("47.5"));
        assert_eq!(food.prior_total.units["EUR"], decimal("10"));
        assert_eq!(food.prior_total.value, Decimal::ZERO);
        assert_eq!(food.prior_total.unpriced_commodities, 1);
        assert_eq!(food.delta, None);
        assert_eq!(root.total.unpriced_commodities, 1);
    }

    #[test]
    fn expense_categories_match_their_exact_journal_subtrees() {
        let mut ledger = parse_text(
            "categories.bean",
            concat!(
                "2025-01-01 open Assets:Cash\n",
                "2025-01-01 open Expenses:Food\n",
                "2025-01-01 open Expenses:Food:Pantry\n",
                "2025-01-01 open Expenses:Food:Dining\n",
                "2025-01-01 open Expenses:Foodish\n",
                "2025-01-02 price EUR 1.25 USD\n",
                "2025-02-02 price EUR 1.50 USD\n",
                "2025-01-03 * \"Groceries\"\n  Expenses:Food:Pantry 10 EUR\n  Expenses:Food 5 EUR\n  Assets:Cash\n",
                "2025-02-03 * \"Dining\"\n  Expenses:Food:Dining 3 EUR\n  Expenses:Foodish 2 EUR\n  Assets:Cash\n",
            ),
        );
        book(&mut ledger);
        let mut store = Store::open_in_memory().unwrap();
        store.ingest(&ledger).unwrap();
        let groups = store
            .top_expense_categories(date("2025-01-01"), date("2025-02-20"), "USD", 10)
            .unwrap();
        assert_eq!(
            groups
                .rows
                .iter()
                .map(|row| (row.account.as_str(), row.amount))
                .collect::<Vec<_>>(),
            [
                ("Expenses:Food", decimal("23.25")),
                ("Expenses:Foodish", decimal("3"))
            ],
        );
    }

    #[test]
    fn two_month_statements_and_overview_value_flows_at_the_same_monthly_rates() {
        let mut ledger = parse_text(
            "flows.bean",
            r#"
2024-01-01 open Assets:Cash
2024-01-01 open Expenses:Food
2024-01-01 open Expenses:Food:Home:Groceries
2024-01-01 open Expenses:Food:Pantry
2024-01-01 open Expenses:Other:Gift
2024-01-01 open Income:Pay
2024-01-10 * "January"
  Expenses:Food:Home:Groceries 10 EUR
  Income:Pay -2 EUR
  Assets:Cash -8 EUR
2024-01-31 price EUR 1.25 USD
2024-02-10 * "February"
  Expenses:Food:Home:Groceries 10 EUR
  Income:Pay -2 EUR
  Assets:Cash -8 EUR
2024-02-29 price EUR 1.50 USD
2024-03-10 * "March"
  Expenses:Food:Home:Groceries 10 EUR
  Expenses:Food 2 EUR
  Income:Pay -2 EUR
  Assets:Cash -10 EUR
2024-03-11 * "Gift"
  Expenses:Other:Gift 1 GBP
  Assets:Cash -1 GBP
2024-03-12 * "Reclassify an unpriced expense"
  Expenses:Food:Pantry 1 JPY
  Expenses:Food:Home:Groceries -1 JPY
2024-03-31 price EUR 1.75 USD
2024-04-10 * "April"
  Expenses:Food:Home:Groceries 10 EUR
  Expenses:Food -2 EUR
  Income:Pay -2 EUR
  Assets:Cash -6 EUR
2024-04-11 * "Gift refund"
  Expenses:Other:Gift -1 GBP
  Assets:Cash 1 GBP
2024-04-30 price EUR 2.125 USD
2024-04-30 price GBP 4 USD
"#,
        );
        book(&mut ledger);
        let mut store = Store::open_in_memory().unwrap();
        store.ingest(&ledger).unwrap();
        let from = date("2024-03-01");
        let to = date("2024-04-30");

        let cashflow = store.monthly_cashflow_series(from, to, "USD").unwrap();
        assert_eq!(
            cashflow
                .points
                .iter()
                .map(|p| (p.income, p.expenses, p.unpriced_commodities))
                .collect::<Vec<_>>(),
            [
                (decimal("3.5"), decimal("21"), 1),
                (decimal("4.25"), decimal("13"), 0),
            ]
        );
        let expenses_by_account = store.top_expenses(from, to, "USD", 10).unwrap();
        assert_eq!(
            expenses_by_account
                .rows
                .iter()
                .map(|row| (row.account.as_str(), row.amount, row.unpriced_commodities))
                .collect::<Vec<_>>(),
            [
                ("Expenses:Food:Home:Groceries", decimal("38.75"), 1),
                ("Expenses:Food:Pantry", Decimal::ZERO, 1),
                ("Expenses:Food", decimal("-0.75"), 0),
                ("Expenses:Other:Gift", decimal("-4"), 1),
            ]
        );
        assert_eq!(expenses_by_account.unpriced_commodities, 2);
        let categories = store.top_expense_categories(from, to, "USD", 10).unwrap();
        assert_eq!(
            categories
                .rows
                .iter()
                .map(|r| (r.account.as_str(), r.amount, r.unpriced_commodities))
                .collect::<Vec<_>>(),
            [
                ("Expenses:Food", decimal("38"), 0),
                ("Expenses:Other", decimal("-4"), 1),
            ]
        );

        let statement = store
            .account_tree(
                &[AccountType::Income, AccountType::Expenses],
                from,
                to,
                "USD",
                true,
            )
            .unwrap();
        let expenses = &statement.roots[0];
        let food = &expenses.children[0];
        let income = &statement.roots[1];
        assert_eq!(
            expenses.total.units,
            Inventory::from([("EUR".into(), decimal("20"))])
        );
        assert_eq!(expenses.total.value, decimal("34"));
        assert_eq!(expenses.total.unpriced_commodities, 1);
        assert_eq!(expenses.prior_total.value, decimal("27.5"));
        assert_eq!(expenses.delta, None);
        assert!(food.direct.units.is_empty());
        assert_eq!(food.direct.value, decimal("-0.75"));
        assert_eq!(food.children[0].total.value, decimal("38.75"));
        assert_eq!(food.total.value, decimal("38"));
        assert_eq!(food.total.unpriced_commodities, 0);
        assert_eq!(food.prior_total.value, decimal("27.5"));
        assert_eq!(food.delta, Some(decimal("10.5")));
        assert_eq!(income.total.value, decimal("-7.75"));
        assert_eq!(income.prior_total.value, decimal("-5.5"));
        assert_eq!(income.delta, Some(decimal("-2.25")));

        let balance_sheet = store
            .account_tree(
                &[AccountType::Assets, AccountType::Liabilities],
                from,
                to,
                "USD",
                true,
            )
            .unwrap();
        let cash = &balance_sheet.roots[0].children[0];
        assert_eq!(
            cash.total.units,
            Inventory::from([("EUR".into(), decimal("-32"))])
        );
        assert_eq!(cash.total.value, decimal("-68"));
        assert_eq!(cash.total.unpriced_commodities, 0);
        assert_eq!(cash.prior_total.value, decimal("-24"));

        let trial_balance = store.account_tree(&[], from, to, "USD", true).unwrap();
        let expenses = trial_balance
            .roots
            .iter()
            .find(|r| r.account == "Expenses")
            .unwrap();
        assert_eq!(expenses.total.value, decimal("85"));
        assert_eq!(expenses.prior_total.value, decimal("30"));
    }

    #[test]
    fn monthly_budget_rolls_up_only_descendants_and_statement_compares_calendar_months() {
        let store = store();
        let report = store.budget_progress("2024-02", "USD").unwrap();
        let budget = &report.rows[0];
        assert_eq!(budget.account, "Expenses:Food");
        assert_eq!(budget.target_value, Some(decimal("30")));
        assert_eq!(budget.actual.units["EUR"], decimal("10"));
        assert_eq!(budget.actual.value, decimal("15"));
        assert_eq!(budget.remaining, Some(decimal("15")));

        let statement = store
            .account_tree(
                &[AccountType::Expenses],
                date("2024-02-01"),
                date("2024-02-29"),
                "USD",
                true,
            )
            .unwrap();
        let expenses = &statement.roots[0];
        let food = expenses
            .children
            .iter()
            .find(|account| account.account == "Expenses:Food")
            .unwrap();
        assert!(food.direct.units.is_empty());
        assert_eq!(food.total.value, decimal("15"));
        assert_eq!(food.prior_total.value, decimal("25"));
        assert_eq!(food.delta, Some(decimal("-10")));
        assert_eq!(expenses.delta, None);
        assert!(
            expenses
                .children
                .iter()
                .all(|account| account.account != "Expenses:Dormant")
        );
    }
}
