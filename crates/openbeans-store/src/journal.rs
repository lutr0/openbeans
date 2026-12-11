use std::collections::{BTreeSet, VecDeque};
use std::ops::Range;
use std::path::PathBuf;
use std::time::Instant;

use chrono::NaiveDate;
use openbeans_core::{Amount, Balance, Decimal, Posting, SourceSpan, Transaction};
use rusqlite::types::{Type, Value, ValueRef};
use rusqlite::{Row, params, params_from_iter};
use serde::de::DeserializeOwned;

use crate::{
    Balances, Inventory, Store, StoreError, Timed, elapsed_us,
    rollups::{
        Valuation, add_amount, add_inventory, month_buckets, month_end, month_key, month_start,
        validate_window,
    },
};

const JOURNAL_COLUMNS: &str = "t.id, t.date, t.entry_order, t.flag, t.payee, t.narration, t.accounts_json, t.tags_json, t.links_json";
const JOURNAL_ORDER: &str = " ORDER BY t.date DESC, t.entry_order DESC, t.id DESC";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct JournalFilter {
    pub date_from: Option<NaiveDate>,
    pub date_to: Option<NaiveDate>,
    pub account_prefix: Option<String>,
    pub commodity: Option<String>,
    pub flag: Option<char>,
    pub tag: Option<String>,
    pub link: Option<String>,
    pub payee: Option<String>,
    pub amount_min: Option<Decimal>,
    pub amount_max: Option<Decimal>,
    /// Exclude an exact lower-bound match. Bounds are inclusive by default.
    pub amount_min_exclusive: bool,
    /// Exclude an exact upper-bound match. Bounds are inclusive by default.
    pub amount_max_exclusive: bool,
    pub search_text: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JournalRow {
    pub id: i64,
    pub date: NaiveDate,
    pub entry_order: i64,
    pub flag: char,
    pub payee: Option<String>,
    pub narration: String,
    pub accounts: Vec<String>,
    pub tags: Vec<String>,
    pub links: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JournalDisplayRow {
    pub transaction: JournalRow,
    /// An exact signed leg, not a sum of balancing or unlike commodities.
    pub posting: Option<(String, Amount)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JournalPage {
    pub rows: Vec<JournalRow>,
    pub elapsed_us: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OmniboxHit {
    Transaction(JournalRow),
    Account(String),
    Payee(String),
    Tag(String),
    SavedQuery { name: String, query_string: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OmniboxResult {
    pub hits: Vec<OmniboxHit>,
    pub elapsed_us: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountTimelineTxn {
    pub transaction: JournalRow,
    /// Postings in this transaction matching the queried account prefix.
    pub postings: Vec<(String, Amount)>,
    /// Net change to matching account(s) from this transaction, valued at txn date.
    pub delta: Balances,
    /// Cumulative running balance across matching account(s) after this transaction.
    pub running_balance: Balances,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BalanceCheckpoint {
    pub date: NaiveDate,
    pub account: String,
    pub expected: Amount,
    pub actual: Option<Decimal>,
    pub delta: Option<Decimal>,
    pub passed: Option<bool>,
    pub entry_order: i64,
    pub source_span: SourceSpan,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AccountTimelineItem {
    Balance(BalanceCheckpoint),
    Transaction(AccountTimelineTxn),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountMonthlyBucket {
    pub month: String,
    pub date: NaiveDate,
    pub inflow: Decimal,
    pub outflow: Decimal,
    pub net: Decimal,
    pub closing_balance: Decimal,
    pub unpriced_commodities: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BalanceSparklinePoint {
    pub date: NaiveDate,
    pub balance: Decimal,
    pub unpriced_commodities: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountMiniSummary {
    pub opening_balance: Balances,
    pub closing_balance: Balances,
    pub net_change: Balances,
    /// Exact operating-currency value change (`closing - opening`), when both endpoints are priced.
    pub value_delta: Option<Decimal>,
    pub monthly_buckets: Vec<AccountMonthlyBucket>,
    pub sparkline: Vec<BalanceSparklinePoint>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountJournalTimeline {
    pub account_prefix: String,
    pub date_from: NaiveDate,
    pub date_to: NaiveDate,
    pub operating_currency: String,
    pub items: Vec<AccountTimelineItem>,
    pub summary: AccountMiniSummary,
    pub elapsed_us: u64,
}

/// Bounded LRU pages for a fixed journal filter. IDs are loaded once so a jump to
/// any virtual row only fetches that page, not all earlier rows.
pub struct JournalCache<'store> {
    pub elapsed_us: u64,
    store: &'store Store,
    ids: Vec<i64>,
    pages: VecDeque<CachedPage>,
    page_size: usize,
    max_pages: usize,
}

struct CachedPage {
    index: usize,
    rows: Vec<JournalRow>,
}

impl Store {
    pub fn query_journal_page(
        &self,
        filter: &JournalFilter,
        limit: usize,
        offset: usize,
    ) -> Result<JournalPage, StoreError> {
        let started = Instant::now();
        let rows = if limit == 0 {
            Vec::new()
        } else {
            let mut query = JournalSql::new(JOURNAL_COLUMNS, filter);
            query.sql.push_str(JOURNAL_ORDER);
            query.sql.push_str(" LIMIT ? OFFSET ?");
            query
                .args
                .extend([sql_size(limit).into(), sql_size(offset).into()]);
            self.journal_rows(query)?
        };
        Ok(JournalPage {
            rows,
            elapsed_us: elapsed_us(started),
        })
    }

    pub fn count_journal(&self, filter: &JournalFilter) -> Result<Timed<usize>, StoreError> {
        let started = Instant::now();
        let query = JournalSql::new("count(*)", filter);
        let count = self
            .conn
            .prepare_cached(&query.sql)?
            .query_row(params_from_iter(&query.args), |row| row.get(0))?;
        Ok(Timed::new(count, started))
    }

    pub fn fetch_txn_ids(&self, filter: &JournalFilter) -> Result<Timed<Vec<i64>>, StoreError> {
        let started = Instant::now();
        let mut query = JournalSql::new("t.id", filter);
        query.sql.push_str(JOURNAL_ORDER);
        let mut stmt = self.conn.prepare_cached(&query.sql)?;
        let ids = stmt
            .query_map(params_from_iter(&query.args), |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        Ok(Timed::new(ids, started))
    }

    /// Materializes only these journal IDs, in caller order. Choose a leg that
    /// satisfies the posting filters; without them, prefer a funding/payment leg.
    pub fn journal_display_rows(
        &self,
        ids: &[i64],
        filter: &JournalFilter,
    ) -> Result<Timed<Vec<JournalDisplayRow>>, StoreError> {
        let started = Instant::now();
        if ids.is_empty() {
            return Ok(Timed::new(Vec::new(), started));
        }
        let sql = format!(
            "SELECT {JOURNAL_COLUMNS}, leg.account, leg.amount, leg.commodity
                          FROM json_each(?) j CROSS JOIN txns t ON t.id = j.value"
        );
        let query = JournalSql {
            sql,
            args: vec![serde_json::to_string(ids)?.into()],
        };
        let rows = self.display_rows(query, filter, " ORDER BY j.key")?;
        Ok(Timed::new(rows, started))
    }

    /// Paginates in SQLite before loading the display projection.
    pub fn query_journal_display_page(
        &self,
        filter: &JournalFilter,
        limit: usize,
        offset: usize,
    ) -> Result<Timed<Vec<JournalDisplayRow>>, StoreError> {
        let started = Instant::now();
        let mut ids = JournalSql::new("t.id", filter);
        ids.sql.push_str(JOURNAL_ORDER);
        let sql = format!(
            "WITH page AS ({} LIMIT ? OFFSET ?)
             SELECT {JOURNAL_COLUMNS}, leg.account, leg.amount, leg.commodity
             FROM page CROSS JOIN txns t ON t.id = page.id",
            ids.sql,
        );
        ids.args
            .extend([sql_size(limit).into(), sql_size(offset).into()]);
        let query = JournalSql {
            sql,
            args: ids.args,
        };
        let rows = self.display_rows(query, filter, JOURNAL_ORDER)?;
        Ok(Timed::new(rows, started))
    }

    fn display_rows(
        &self,
        mut query: JournalSql,
        filter: &JournalFilter,
        order: &str,
    ) -> Result<Vec<JournalDisplayRow>, StoreError> {
        query.sql.push_str(
            " LEFT JOIN postings leg ON leg.txn_id = t.id AND leg.posting_order = (
                SELECT p.posting_order FROM postings p
                WHERE p.txn_id = t.id AND p.amount IS NOT NULL",
        );
        query.bind_posting_filter(filter);
        query.sql.push_str(
            " ORDER BY CASE WHEN p.account >= 'Assets:' AND p.account < 'Assets;'
                                  OR p.account >= 'Liabilities:' AND p.account < 'Liabilities;'
                             THEN 0 ELSE 1 END, p.posting_order LIMIT 1)",
        );
        query.sql.push_str(order);
        let mut stmt = self.conn.prepare_cached(&query.sql)?;
        let rows = stmt
            .query_map(params_from_iter(&query.args), |row| {
                Ok(JournalDisplayRow {
                    transaction: read_journal_row(row)?,
                    posting: read_optional(row, 9, |row, index| {
                        Ok((
                            row.get(index)?,
                            Amount {
                                number: read_text(row, 10, Decimal::parse_str)?,
                                commodity: row.get(11)?,
                            },
                        ))
                    })?,
                })
            })?
            .collect::<Result<_, _>>()?;
        Ok(rows)
    }

    pub fn journal_cache(
        &self,
        filter: &JournalFilter,
        page_size: usize,
        max_pages: usize,
    ) -> Result<JournalCache<'_>, StoreError> {
        if page_size == 0 || max_pages == 0 {
            return Err(StoreError::InvalidData(
                "journal cache sizes must be nonzero".into(),
            ));
        }
        let ids = self.fetch_txn_ids(filter)?;
        Ok(JournalCache {
            elapsed_us: ids.elapsed_us,
            store: self,
            ids: ids.value,
            pages: VecDeque::new(),
            page_size,
            max_pages,
        })
    }

    pub fn get_transaction_detail(
        &self,
        txn_id: i64,
    ) -> Result<Timed<Option<Transaction>>, StoreError> {
        let started = Instant::now();
        let mut stmt = self.conn.prepare_cached(
            "SELECT t.date, t.flag, t.payee, t.narration, t.tags_json, t.links_json, t.metadata_json,
                    t.source_file, t.source_line, t.source_end_line, t.raw_text, t.entry_order,
                    p.account, p.commodity, p.amount, p.cost_json, p.price_json, p.flag,
                    p.metadata_json, p.inferred, p.running_balance, p.units_precision
             FROM txns t LEFT JOIN postings p ON p.txn_id = t.id
             WHERE t.id = ?1 ORDER BY p.posting_order",
        )?;
        let mut rows = stmt.query([txn_id])?;
        let result = if let Some(row) = rows.next()? {
            let mut txn = Transaction {
                date: row.get(0)?,
                flag: read_text(row, 1, str::parse)?,
                payee: row.get(2)?,
                narration: row.get(3)?,
                tags: read_json(row, 4)?,
                links: read_json(row, 5)?,
                metadata: read_json(row, 6)?,
                postings: Vec::new(),
                span: SourceSpan {
                    file: read_source_path(row, 7)?,
                    line: row.get(8)?,
                    end_line: row.get(9)?,
                    raw_text: row.get(10)?,
                },
                entry_order: row.get(11)?,
            };
            if !matches!(row.get_ref(12)?, ValueRef::Null) {
                txn.postings.push(read_posting(row)?);
                while let Some(row) = rows.next()? {
                    txn.postings.push(read_posting(row)?);
                }
            }
            Some(txn)
        } else {
            None
        };
        Ok(Timed::new(result, started))
    }

    /// Searches all indexed dates. Bare decimals search for both exact signed posting amounts
    /// and text. A leading comparison operator searches posting amounts only.
    pub fn omnibox_search(&self, query: &str, limit: usize) -> Result<OmniboxResult, StoreError> {
        let started = Instant::now();
        let query = query.trim();
        let hits = match (limit, AmountComparison::split(query)) {
            (0, _) => Vec::new(),
            (_, Some((comparison, number))) => match Decimal::parse_str(number) {
                Ok(amount) => self.omnibox_amount(comparison, amount, limit)?,
                Err(_) => Vec::new(),
            },
            (_, None) => {
                let exact = Decimal::parse_str(query).ok();
                let mut hits = if let Some(amount) = exact {
                    self.omnibox_amount(AmountComparison::Equal, amount, limit)?
                } else {
                    Vec::new()
                };
                if hits.len() < limit {
                    let exclude_amount = exact.filter(|_| !hits.is_empty());
                    self.omnibox_text(query, limit, exclude_amount, &mut hits)?;
                }
                hits
            }
        };
        Ok(OmniboxResult {
            hits,
            elapsed_us: elapsed_us(started),
        })
    }

    /// Account-filtered chronological timeline with exact per-transaction running balances,
    /// inline `Balance` assertion checkpoints, and an `AccountMiniSummary`.
    pub fn account_journal_timeline(
        &self,
        account_prefix: &str,
        date_from: NaiveDate,
        date_to: NaiveDate,
        operating_currency: &str,
    ) -> Result<AccountJournalTimeline, StoreError> {
        self.account_journal_timeline_slice(
            account_prefix,
            date_from,
            date_to,
            operating_currency,
            0..usize::MAX,
        )
        .map(|(timeline, _)| timeline)
    }

    /// Computes the complete account summary and running balance while
    /// materializing transaction and assertion details only for the requested page.
    pub fn account_journal_timeline_page(
        &self,
        account_prefix: &str,
        date_from: NaiveDate,
        date_to: NaiveDate,
        operating_currency: &str,
        limit: usize,
        offset: usize,
    ) -> Result<(AccountJournalTimeline, usize), StoreError> {
        self.account_journal_timeline_slice(
            account_prefix,
            date_from,
            date_to,
            operating_currency,
            offset..offset.saturating_add(limit),
        )
    }

    fn account_journal_timeline_slice(
        &self,
        account_prefix: &str,
        date_from: NaiveDate,
        date_to: NaiveDate,
        operating_currency: &str,
        selected: Range<usize>,
    ) -> Result<(AccountJournalTimeline, usize), StoreError> {
        let started = Instant::now();
        validate_window(date_from, date_to)?;

        let prefix_lo = format!("{account_prefix}:");
        let prefix_hi = format!("{account_prefix};");
        let prices = self.rollup_prices(operating_currency, date_to)?;

        // 1. Opening inventory strictly prior to `date_from`.
        let mut opening_units = Inventory::new();
        if let Some(prior_end) = date_from.pred_opt() {
            let full_end = prior_end == month_end(prior_end);
            let to_month = month_key(prior_end);
            let sql = if full_end {
                "SELECT commodity, amount FROM monthly_account_flows
                 WHERE (account = ?1 OR (account >= ?2 AND account < ?3)) AND month <= ?4"
            } else {
                "SELECT commodity, amount FROM monthly_account_flows
                 WHERE (account = ?1 OR (account >= ?2 AND account < ?3)) AND month < ?4"
            };
            let mut stmt = self.conn.prepare_cached(sql)?;
            let mut rows = stmt.query(params![account_prefix, prefix_lo, prefix_hi, to_month])?;
            while let Some(row) = rows.next()? {
                let commodity = row
                    .get_ref(0)?
                    .as_str()
                    .map_err(|e| conversion_error(0, Type::Text, e))?;
                let amount = read_text(row, 1, Decimal::parse_str)?;
                add_amount(&mut opening_units, commodity, amount)?;
            }
            if !full_end {
                let mut stmt = self.conn.prepare_cached(
                    "SELECT p.commodity, p.amount
                     FROM postings p JOIN txns t ON t.id = p.txn_id
                     WHERE (p.account = ?1 OR (p.account >= ?2 AND p.account < ?3))
                       AND t.date >= ?4 AND t.date <= ?5
                       AND p.commodity IS NOT NULL AND p.amount IS NOT NULL",
                )?;
                let mut rows = stmt.query(params![
                    account_prefix,
                    prefix_lo,
                    prefix_hi,
                    month_start(prior_end).to_string(),
                    prior_end.to_string(),
                ])?;
                while let Some(row) = rows.next()? {
                    let commodity = row
                        .get_ref(0)?
                        .as_str()
                        .map_err(|e| conversion_error(0, Type::Text, e))?;
                    let amount = read_text(row, 1, Decimal::parse_str)?;
                    add_amount(&mut opening_units, commodity, amount)?;
                }
            }
        }
        opening_units.retain(|_, amount| !amount.is_zero());
        let opening_date = date_from.pred_opt().unwrap_or(date_from);
        let opening_balance = Valuation::new(&prices, operating_currency, opening_date)
            .balances(opening_units.clone())?;

        // Balance assertions are ordered before any transactions on the same day.
        // Read their keys separately so only checkpoints on this page are decoded.
        let from_key = date_from.to_string();
        let to_key = date_to.to_string();
        let mut checkpoint_index = self.conn.prepare_cached(
            "SELECT date, rowid FROM balances
             WHERE (account = ?1 OR (account >= ?2 AND account < ?3))
               AND date >= ?4 AND date <= ?5
             ORDER BY date, entry_order, rowid",
        )?;
        let mut checkpoint_rows = checkpoint_index.query_map(
            params![account_prefix, prefix_lo, prefix_hi, from_key, to_key],
            |row| Ok((row.get::<_, NaiveDate>(0)?, row.get::<_, i64>(1)?)),
        )?;
        let mut next_checkpoint = checkpoint_rows.next().transpose()?;
        let mut checkpoint_detail = self.conn.prepare_cached(
            "SELECT date, account, commodity, expected, actual, delta, passed, entry_order, data
             FROM balances WHERE rowid = ?1",
        )?;
        let mut items = Vec::new();
        let mut total_items = 0;
        let mut append_checkpoints =
            |through: NaiveDate, items: &mut Vec<AccountTimelineItem>, total: &mut usize| {
                while let Some((date, id)) = next_checkpoint.filter(|(date, _)| *date <= through) {
                    if selected.contains(total) {
                        let checkpoint = checkpoint_detail.query_row([id], |row| {
                            let balance: Balance = read_json(row, 8)?;
                            Ok(BalanceCheckpoint {
                                date,
                                account: row.get(1)?,
                                expected: Amount {
                                    number: read_text(row, 3, Decimal::parse_str)?,
                                    commodity: row.get(2)?,
                                },
                                actual: read_optional(row, 4, |r, idx| {
                                    read_text(r, idx, Decimal::parse_str)
                                })?,
                                delta: read_optional(row, 5, |r, idx| {
                                    read_text(r, idx, Decimal::parse_str)
                                })?,
                                passed: row.get(6)?,
                                entry_order: row.get(7)?,
                                source_span: balance.span,
                            })
                        })?;
                        items.push(AccountTimelineItem::Balance(checkpoint));
                    }
                    *total += 1;
                    next_checkpoint = checkpoint_rows.next().transpose()?;
                }
                Ok::<_, StoreError>(())
            };

        #[derive(Default)]
        struct MonthAccum {
            inflow: Decimal,
            outflow: Decimal,
            units_delta: Inventory,
        }
        let mut buckets = month_buckets::<MonthAccum>(date_from, date_to)?;
        let single_month = buckets.len() == 1;
        let mut daily: Vec<BalanceSparklinePoint> = Vec::new();
        let mut running_units = opening_units.clone();
        let mut txn_stmt = self.conn.prepare_cached(
            "SELECT t.id, t.date, p.account, p.commodity, p.amount
             FROM postings p
             JOIN txns t ON t.id = p.txn_id
             WHERE (p.account = ?1 OR (p.account >= ?2 AND p.account < ?3))
               AND t.date >= ?4 AND t.date <= ?5
             ORDER BY t.date ASC, t.entry_order ASC, t.id ASC, p.posting_order ASC",
        )?;
        let mut txn_detail = self.conn.prepare_cached(&format!(
            "SELECT {JOURNAL_COLUMNS} FROM txns t WHERE t.id = ?1"
        ))?;
        let mut txn_rows = txn_stmt.query(params![
            account_prefix,
            prefix_lo,
            prefix_hi,
            from_key,
            to_key
        ])?;
        let mut next = txn_rows.next()?;
        while let Some(first) = next.take() {
            let id: i64 = first.get(0)?;
            let date: NaiveDate = first.get(1)?;
            append_checkpoints(date, &mut items, &mut total_items)?;
            let detail = selected
                .contains(&total_items)
                .then(|| txn_detail.query_row([id], read_journal_row))
                .transpose()?;
            total_items += 1;
            let mut postings = Vec::new();
            let mut delta_units = Inventory::new();
            let mut row = first;
            loop {
                if !matches!(row.get_ref(3)?, ValueRef::Null) {
                    let commodity = row
                        .get_ref(3)?
                        .as_str()
                        .map_err(|err| conversion_error(3, Type::Text, err))?;
                    let number = read_text(row, 4, Decimal::parse_str)?;
                    add_amount(&mut delta_units, commodity, number)?;
                    if detail.is_some() {
                        postings.push((
                            row.get(2)?,
                            Amount {
                                number,
                                commodity: commodity.to_owned(),
                            },
                        ));
                    }
                }
                next = txn_rows.next()?;
                if next.as_ref().map(|row| row.get::<_, i64>(0)).transpose()? != Some(id) {
                    break;
                }
                row = next.take().expect("matching transaction row");
            }

            add_inventory(&mut running_units, &delta_units)?;
            let val = Valuation::new(&prices, operating_currency, date);
            let mut missing = BTreeSet::new();
            let delta_value = val.subtotal(&delta_units, &mut missing)?;
            let delta_unpriced = missing.len();
            let month = month_key(date);
            let (_, accum) = buckets
                .get_mut(&month)
                .expect("transaction month is within window");
            add_inventory(&mut accum.units_delta, &delta_units)?;
            if delta_value > Decimal::ZERO {
                accum.inflow = accum.inflow.checked_add(delta_value)?;
            } else if delta_value < Decimal::ZERO {
                accum.outflow = accum.outflow.checked_add(delta_value.checked_neg()?)?;
            }

            let mut missing = BTreeSet::new();
            if single_month || detail.is_some() {
                let balance = val.subtotal(&running_units, &mut missing)?;
                if single_month {
                    let point = BalanceSparklinePoint {
                        date,
                        balance,
                        unpriced_commodities: missing.len(),
                    };
                    if let Some(last) = daily.last_mut()
                        && last.date == date
                    {
                        *last = point;
                    } else {
                        daily.push(point);
                    }
                }
                if let Some(transaction) = detail {
                    delta_units.retain(|_, amount| !amount.is_zero());
                    let units = running_units
                        .iter()
                        .filter(|(_, amount)| !amount.is_zero())
                        .map(|(commodity, &amount)| (commodity.clone(), amount))
                        .collect();
                    items.push(AccountTimelineItem::Transaction(AccountTimelineTxn {
                        transaction,
                        postings,
                        delta: Balances {
                            units: delta_units,
                            value: delta_value,
                            unpriced_commodities: delta_unpriced,
                        },
                        running_balance: Balances {
                            units,
                            value: balance,
                            unpriced_commodities: missing.len(),
                        },
                    }));
                }
            }
        }
        append_checkpoints(date_to, &mut items, &mut total_items)?;

        // The summary always covers the entire requested date range, not the page.
        let closing_balance =
            Valuation::new(&prices, operating_currency, date_to).balances(running_units.clone())?;
        let mut net_units = running_units.clone();
        for (commodity, &open_amt) in &opening_units {
            add_amount(&mut net_units, commodity, open_amt.checked_neg()?)?;
        }
        let net_change =
            Valuation::new(&prices, operating_currency, date_to).balances(net_units)?;
        let value_delta = (opening_balance.unpriced_commodities == 0
            && closing_balance.unpriced_commodities == 0)
            .then(|| closing_balance.value.checked_sub(opening_balance.value))
            .transpose()?;

        let mut monthly_buckets = Vec::with_capacity(buckets.len());
        let mut cumulative_units = opening_units;
        for (month, (end_date, accum)) in buckets {
            add_inventory(&mut cumulative_units, &accum.units_delta)?;
            let valuation = Valuation::new(&prices, operating_currency, end_date);
            let mut unpriced = BTreeSet::new();
            let closing_val = valuation.subtotal(&cumulative_units, &mut unpriced)?;
            let net = accum.inflow.checked_sub(accum.outflow)?;
            monthly_buckets.push(AccountMonthlyBucket {
                month,
                date: end_date,
                inflow: accum.inflow,
                outflow: accum.outflow,
                net,
                closing_balance: closing_val,
                unpriced_commodities: unpriced.len(),
            });
        }

        let sparkline = if monthly_buckets.len() > 1 {
            monthly_buckets
                .iter()
                .map(|bucket| BalanceSparklinePoint {
                    date: bucket.date,
                    balance: bucket.closing_balance,
                    unpriced_commodities: bucket.unpriced_commodities,
                })
                .collect()
        } else {
            // Single-month window: daily closing points plus the report endpoint.
            if daily.last().is_none_or(|last| last.date != date_to) {
                daily.push(BalanceSparklinePoint {
                    date: date_to,
                    balance: closing_balance.value,
                    unpriced_commodities: closing_balance.unpriced_commodities,
                });
            }
            daily
        };

        Ok((
            AccountJournalTimeline {
                account_prefix: account_prefix.to_owned(),
                date_from,
                date_to,
                operating_currency: operating_currency.to_owned(),
                items,
                summary: AccountMiniSummary {
                    opening_balance,
                    closing_balance,
                    net_change,
                    value_delta,
                    monthly_buckets,
                    sparkline,
                },
                elapsed_us: elapsed_us(started),
            },
            total_items,
        ))
    }

    fn journal_rows(&self, query: JournalSql) -> Result<Vec<JournalRow>, StoreError> {
        let mut stmt = self.conn.prepare_cached(&query.sql)?;
        Ok(stmt
            .query_map(params_from_iter(&query.args), read_journal_row)?
            .collect::<Result<_, _>>()?)
    }

    fn rows_by_ids(&self, ids: &[i64]) -> Result<Vec<JournalRow>, StoreError> {
        // One binding works even when a configured cache page exceeds SQLite's parameter limit.
        let query = JournalSql {
            sql: format!(
                "SELECT {JOURNAL_COLUMNS} FROM json_each(?1) j JOIN txns t ON t.id = j.value ORDER BY j.key"
            ),
            args: vec![serde_json::to_string(ids)?.into()],
        };
        self.journal_rows(query)
    }

    fn omnibox_amount(
        &self,
        comparison: AmountComparison,
        amount: Decimal,
        limit: usize,
    ) -> Result<Vec<OmniboxHit>, StoreError> {
        let predicate = match comparison {
            AmountComparison::Equal => {
                "t.id IN (SELECT txn_id FROM postings WHERE amount_key = ?1)"
            }
            AmountComparison::Less => {
                "EXISTS (SELECT 1 FROM postings p WHERE p.txn_id = t.id AND p.amount_key < ?1)"
            }
            AmountComparison::LessEqual => {
                "EXISTS (SELECT 1 FROM postings p WHERE p.txn_id = t.id AND p.amount_key <= ?1)"
            }
            AmountComparison::Greater => {
                "EXISTS (SELECT 1 FROM postings p WHERE p.txn_id = t.id AND p.amount_key > ?1)"
            }
            AmountComparison::GreaterEqual => {
                "EXISTS (SELECT 1 FROM postings p WHERE p.txn_id = t.id AND p.amount_key >= ?1)"
            }
        };
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT {JOURNAL_COLUMNS} FROM txns t WHERE {predicate}{JOURNAL_ORDER} LIMIT ?2"
        ))?;
        let key = amount_key(amount);
        Ok(stmt
            .query_map(params![key.as_slice(), sql_size(limit)], |row| {
                read_journal_row(row).map(OmniboxHit::Transaction)
            })?
            .collect::<Result<_, _>>()?)
    }

    fn omnibox_text(
        &self,
        query: &str,
        limit: usize,
        exclude_amount: Option<Decimal>,
        hits: &mut Vec<OmniboxHit>,
    ) -> Result<(), StoreError> {
        let Some(search) = fts_query(query) else {
            return Ok(());
        };
        let remaining = limit - hits.len();
        let mut stmt = self.conn.prepare_cached(
            "SELECT n.kind, n.name, n.detail FROM name_fts JOIN search_names n ON n.id = name_fts.rowid
             WHERE name_fts MATCH ?1 ORDER BY name_fts.rank LIMIT ?2",
        )?;
        let names = stmt
            .query_map(params![search, sql_size(remaining)], read_search_name)?
            .collect::<Result<Vec<_>, _>>()?;
        // Reserve room for both kinds of result if both indices return hits.
        let txn_limit = remaining - names.len().min(remaining.div_ceil(2));
        let exclude = if exclude_amount.is_some() {
            " AND t.id NOT IN (SELECT txn_id FROM postings WHERE amount_key = ?4)"
        } else {
            ""
        };
        // Exact and prefix payees outrank text matches. Within each payee tier, use recency.
        // The FTS expression still limits candidates to matching indexed tokens.
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT {JOURNAL_COLUMNS} FROM txn_fts JOIN txns t ON t.id = txn_fts.rowid
             WHERE txn_fts MATCH ?1{exclude}
             ORDER BY CASE WHEN instr(lower(t.payee), lower(?3)) = 1
                           THEN NULL ELSE txn_fts.rank END NULLS FIRST,
                      CASE WHEN t.payee = ?3 COLLATE NOCASE THEN 0 ELSE 1 END,
                      t.date DESC, t.entry_order DESC, t.id DESC LIMIT ?2"
        ))?;
        let key = exclude_amount.map(amount_key);
        let mut txns = if let Some(key) = &key {
            stmt.query_map(
                params![search, sql_size(txn_limit), query, key.as_slice()],
                read_journal_row,
            )?
        } else {
            stmt.query_map(
                params![search, sql_size(txn_limit), query],
                read_journal_row,
            )?
        };
        let mut names = names.into_iter();
        while hits.len() < limit {
            if let Some(name) = names.next() {
                hits.push(name);
                if hits.len() == limit {
                    break;
                }
            }
            if let Some(txn) = txns.next().transpose()? {
                hits.push(OmniboxHit::Transaction(txn));
            } else {
                hits.extend(names.take(limit - hits.len()));
                break;
            }
        }
        Ok(())
    }
}

impl JournalCache<'_> {
    pub fn ids(&self) -> &[i64] {
        &self.ids
    }

    pub fn len(&self) -> usize {
        self.ids.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    pub fn id_at(&self, row: usize) -> Option<i64> {
        self.ids.get(row).copied()
    }

    pub fn row(&mut self, row: usize) -> Result<Timed<Option<&JournalRow>>, StoreError> {
        let started = Instant::now();
        if row >= self.ids.len() {
            return Ok(Timed::new(None, started));
        }
        let index = row / self.page_size;
        match self.pages.iter().position(|page| page.index == index) {
            Some(0) => {}
            Some(position) => {
                let page = self
                    .pages
                    .remove(position)
                    .expect("page position was found");
                self.pages.push_front(page);
            }
            None => {
                let start = index * self.page_size;
                let end = start + self.page_size.min(self.ids.len() - start);
                let rows = self.store.rows_by_ids(&self.ids[start..end])?;
                if self.pages.len() == self.max_pages {
                    self.pages.pop_back();
                }
                self.pages.push_front(CachedPage { index, rows });
            }
        }
        let id = self.ids[row];
        let page = self.pages.front().expect("requested page is at the front");
        // Files can be reindexed by another connection. Never show a shifted row if an ID vanished.
        let match_row = page
            .rows
            .get(row % self.page_size)
            .filter(|entry| entry.id == id);
        Ok(Timed::new(match_row, started))
    }
}

struct JournalSql {
    sql: String,
    args: Vec<Value>,
}

impl JournalSql {
    fn new(columns: &str, filter: &JournalFilter) -> Self {
        let mut query = Self {
            sql: format!("SELECT {columns} FROM txns t"),
            args: Vec::new(),
        };
        let base_len = query.sql.len();
        query.sql.push_str(" WHERE 1");
        if let Some(date) = filter.date_from {
            query.bind(" AND t.date >= ?", date.to_string());
        }
        if let Some(date) = filter.date_to {
            query.bind(" AND t.date <= ?", date.to_string());
        }
        if let Some(flag) = filter.flag {
            query.bind(" AND t.flag = ?", flag.to_string());
        }
        if let Some(payee) = &filter.payee {
            query.bind(" AND t.payee = ?", payee.clone());
        }
        if let Some(tag) = &filter.tag {
            query.bind(
                " AND EXISTS (SELECT 1 FROM txn_tags k WHERE k.txn_id = t.id AND k.tag = ?)",
                tag.clone(),
            );
        }
        if let Some(link) = &filter.link {
            query.bind(
                " AND EXISTS (SELECT 1 FROM txn_links k WHERE k.txn_id = t.id AND k.link = ?)",
                link.clone(),
            );
        }
        if let Some(search) = filter
            .search_text
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
        {
            if let Some(search) = fts_query(search) {
                query.bind(
                    " AND t.id IN (SELECT rowid FROM txn_fts WHERE txn_fts MATCH ?)",
                    search,
                );
            } else {
                query.sql.push_str(" AND 0");
            }
        }
        if filter.account_prefix.is_some()
            || filter.commodity.is_some()
            || filter.amount_min.is_some()
            || filter.amount_max.is_some()
        {
            query
                .sql
                .push_str(" AND EXISTS (SELECT 1 FROM postings p WHERE p.txn_id = t.id");
            query.bind_posting_filter(filter);
            query.sql.push(')');
        }
        if query.sql.len() == base_len + " WHERE 1".len() {
            query.sql.truncate(base_len);
        }
        query
    }

    fn bind_posting_filter(&mut self, filter: &JournalFilter) {
        if let Some(prefix) = &filter.account_prefix {
            // In BINARY collation ["prefix:", "prefix;") is exactly the descendant range.
            self.bind(" AND (p.account = ?", prefix.clone());
            self.bind(" OR (p.account >= ?", format!("{prefix}:"));
            self.bind(" AND p.account < ?))", format!("{prefix};"));
        }
        if let Some(commodity) = &filter.commodity {
            self.bind(" AND p.commodity = ?", commodity.clone());
        }
        if let Some(amount) = filter.amount_min {
            let predicate = if filter.amount_min_exclusive {
                " AND p.amount_key > ?"
            } else {
                " AND p.amount_key >= ?"
            };
            self.bind(predicate, amount_key(amount).to_vec());
        }
        if let Some(amount) = filter.amount_max {
            let predicate = if filter.amount_max_exclusive {
                " AND p.amount_key < ?"
            } else {
                " AND p.amount_key <= ?"
            };
            self.bind(predicate, amount_key(amount).to_vec());
        }
    }

    fn bind(&mut self, condition: &str, argument: impl Into<Value>) {
        self.sql.push_str(condition);
        self.args.push(argument.into());
    }
}

enum AmountComparison {
    Equal,
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
}

impl AmountComparison {
    fn split(query: &str) -> Option<(Self, &str)> {
        for (prefix, comparison) in [
            (">=", Self::GreaterEqual),
            ("<=", Self::LessEqual),
            (">", Self::Greater),
            ("<", Self::Less),
            ("=", Self::Equal),
        ] {
            if let Some(number) = query.strip_prefix(prefix) {
                return Some((comparison, number));
            }
        }
        None
    }
}

/// Fixed-width, lexicographically ordered decimal key. The exponent sorts magnitudes
/// first, then up to 39 coefficient digits; negative magnitudes reverse both fields.
pub(super) fn amount_key(number: Decimal) -> [u8; 42] {
    let mut key = [0_u8; 42];
    let mantissa = number.mantissa();
    if mantissa == 0 {
        key[0] = 1;
        return key;
    }
    let mut magnitude = mantissa.unsigned_abs();
    let digits = magnitude.ilog10() as usize + 1;
    let exponent = (digits as u16 - 1) + u16::from(u8::MAX - number.scale());
    key[0] = 2;
    key[1..3].copy_from_slice(&exponent.to_be_bytes());
    for digit in key[3..3 + digits].iter_mut().rev() {
        *digit = (magnitude % 10) as u8;
        magnitude /= 10;
    }
    if mantissa < 0 {
        key[0] = 0;
        for byte in &mut key[1..] {
            *byte = !*byte;
        }
    }
    key
}

fn fts_query(text: &str) -> Option<String> {
    let mut query = String::new();
    for token in text
        .split(|ch: char| ch.is_whitespace() || ch == '\0')
        .filter(|token| token.chars().any(fts_token_char))
    {
        if !query.is_empty() {
            query.push(' ');
        }
        query.push('"');
        for ch in token.chars() {
            if ch == '"' {
                query.push('"');
            }
            query.push(ch);
        }
        query.push_str("\"*");
    }
    (!query.is_empty()).then_some(query)
}

fn fts_token_char(ch: char) -> bool {
    // unicode61 also indexes private-use characters (Co).
    ch.is_alphanumeric()
        || matches!(ch, '\u{e000}'..='\u{f8ff}' | '\u{f0000}'..='\u{ffffd}' | '\u{100000}'..='\u{10fffd}')
}

fn sql_size(size: usize) -> i64 {
    i64::try_from(size).unwrap_or(i64::MAX)
}

fn read_journal_row(row: &Row<'_>) -> rusqlite::Result<JournalRow> {
    Ok(JournalRow {
        id: row.get(0)?,
        date: row.get(1)?,
        entry_order: row.get(2)?,
        flag: read_text(row, 3, str::parse)?,
        payee: row.get(4)?,
        narration: row.get(5)?,
        accounts: read_json(row, 6)?,
        tags: read_json(row, 7)?,
        links: read_json(row, 8)?,
    })
}

fn read_posting(row: &Row<'_>) -> rusqlite::Result<Posting> {
    let units = row
        .get::<_, Option<String>>(13)?
        .map(|commodity| {
            Ok::<_, rusqlite::Error>(Amount {
                number: read_text(row, 14, Decimal::parse_str)?,
                commodity,
            })
        })
        .transpose()?;
    Ok(Posting {
        account: row.get(12)?,
        units,
        cost: read_optional(row, 15, read_json)?,
        price: read_optional(row, 16, read_json)?,
        flag: read_optional(row, 17, |row, index| read_text(row, index, str::parse))?,
        metadata: read_json(row, 18)?,
        inferred: row.get(19)?,
        running_balance: read_optional(row, 20, |row, index| {
            read_text(row, index, Decimal::parse_str)
        })?,
        units_precision: row.get(21)?,
    })
}

fn read_search_name(row: &Row<'_>) -> rusqlite::Result<OmniboxHit> {
    let kind = row.get_ref(0)?;
    let kind = kind
        .as_str()
        .map_err(|error| conversion_error(0, kind.data_type(), error))?;
    let name = row.get(1)?;
    match kind {
        "account" => Ok(OmniboxHit::Account(name)),
        "payee" => Ok(OmniboxHit::Payee(name)),
        "tag" => Ok(OmniboxHit::Tag(name)),
        "query" => Ok(OmniboxHit::SavedQuery {
            name,
            query_string: row.get(2)?,
        }),
        _ => Err(conversion_error(
            0,
            Type::Text,
            StoreError::InvalidData(format!("unknown search result kind {kind}")),
        )),
    }
}

fn read_optional<T>(
    row: &Row<'_>,
    index: usize,
    decode: impl FnOnce(&Row<'_>, usize) -> rusqlite::Result<T>,
) -> rusqlite::Result<Option<T>> {
    if matches!(row.get_ref(index)?, ValueRef::Null) {
        Ok(None)
    } else {
        decode(row, index).map(Some)
    }
}

fn read_json<T: DeserializeOwned>(row: &Row<'_>, index: usize) -> rusqlite::Result<T> {
    read_text(row, index, |text| serde_json::from_str(text))
}

fn read_text<T, E: std::error::Error + Send + Sync + 'static>(
    row: &Row<'_>,
    index: usize,
    decode: impl FnOnce(&str) -> Result<T, E>,
) -> rusqlite::Result<T> {
    let raw = row.get_ref(index)?;
    let text = raw
        .as_str()
        .map_err(|error| conversion_error(index, raw.data_type(), error))?;
    decode(text).map_err(|error| conversion_error(index, Type::Text, error))
}

fn conversion_error(
    index: usize,
    kind: Type,
    error: impl std::error::Error + Send + Sync + 'static,
) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(index, kind, Box::new(error))
}

pub(super) fn source_path_bytes(path: &std::path::Path) -> std::borrow::Cow<'_, [u8]> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        path.as_os_str()
            .encode_wide()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>()
            .into()
    }
    #[cfg(not(windows))]
    {
        path.as_os_str().as_encoded_bytes().into()
    }
}

pub(super) fn read_source_path(row: &Row<'_>, index: usize) -> rusqlite::Result<PathBuf> {
    let bytes: Vec<u8> = row.get(index)?;
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        Ok(std::ffi::OsString::from_vec(bytes).into())
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt;
        let words = bytes.chunks_exact(2);
        if !words.remainder().is_empty() {
            return Err(conversion_error(
                index,
                Type::Blob,
                StoreError::InvalidData("invalid UTF-16 source path".into()),
            ));
        }
        let words: Vec<_> = words
            .map(|word| u16::from_le_bytes([word[0], word[1]]))
            .collect();
        Ok(std::ffi::OsString::from_wide(&words).into())
    }
    #[cfg(not(any(unix, windows)))]
    {
        String::from_utf8(bytes)
            .map(PathBuf::from)
            .map_err(|error| conversion_error(index, Type::Blob, error))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amount_key_orders_signed_mixed_scales_without_rounding() {
        let values = [
            "-170141183460469231731687303715884105728",
            "-100000000000000000000000000000.05",
            "-500.001",
            "-500",
            "-499.9999",
            "-1",
            "-0.00000001",
            "0",
            "0.00000001",
            "1",
            "90",
            "100",
            "100.00000001",
            "999",
            "170141183460469231731687303715884105727",
        ];
        let keys: Vec<_> = values
            .into_iter()
            .map(|value| amount_key(value.parse().unwrap()))
            .collect();
        assert!(keys.windows(2).all(|pair| pair[0] < pair[1]));
        assert_eq!(
            amount_key("42.50".parse().unwrap()),
            amount_key("42.5".parse().unwrap())
        );
    }

    fn ledger(narrations: &[&str]) -> openbeans_core::Ledger {
        let entries = narrations
            .iter()
            .enumerate()
            .map(|(index, &narration)| {
                openbeans_core::Entry::Transaction(Transaction {
                    date: NaiveDate::from_ymd_opt(2025, 10, 13).unwrap(),
                    flag: '*',
                    payee: None,
                    narration: narration.into(),
                    tags: Vec::new(),
                    links: Vec::new(),
                    metadata: Vec::new(),
                    postings: Vec::new(),
                    span: SourceSpan::default(),
                    entry_order: index as i64,
                })
            })
            .collect();
        openbeans_core::Ledger {
            entries,
            ..Default::default()
        }
    }

    #[test]
    fn journal_display_pages_keep_id_order_and_project_the_exact_matching_leg() {
        let mut ledger = ledger(&["Exact boundary", "One cent more"]);
        for (entry, units) in ledger
            .entries
            .iter_mut()
            .zip(["9007199254740992.01", "9007199254740992.02"])
        {
            let openbeans_core::Entry::Transaction(txn) = entry else {
                unreachable!()
            };
            let number = Decimal::parse_str(units).unwrap();
            txn.postings = [
                ("Expenses:Food:Groceries", number),
                ("Assets:Cash", number.checked_neg().unwrap()),
            ]
            .map(|(account, number)| Posting {
                account: account.into(),
                units: Some(Amount {
                    number,
                    commodity: "USD".into(),
                }),
                ..Posting::default()
            })
            .into();
        }
        let mut store = Store::open_in_memory().unwrap();
        store.ingest(&ledger).unwrap();

        let all = JournalFilter::default();
        let mut ids = store.fetch_txn_ids(&all).unwrap().value;
        ids.reverse();
        let page = store.journal_display_rows(&ids, &all).unwrap().value;
        assert_eq!(
            page.iter()
                .map(|row| row.transaction.id)
                .collect::<Vec<_>>(),
            ids
        );
        assert_eq!(
            page[0].posting.as_ref().unwrap().1.number,
            "-9007199254740992.01".parse().unwrap()
        );

        let strict = JournalFilter {
            account_prefix: Some("Expenses:Food".into()),
            commodity: Some("USD".into()),
            amount_min: Some("9007199254740992.01".parse().unwrap()),
            amount_min_exclusive: true,
            ..JournalFilter::default()
        };
        let matching = store.fetch_txn_ids(&strict).unwrap().value;
        assert_eq!(matching, ids[1..]);
        let projected = store
            .journal_display_rows(&matching, &strict)
            .unwrap()
            .value;
        let (account, amount) = projected[0].posting.as_ref().unwrap();
        assert_eq!(account, "Expenses:Food:Groceries");
        assert_eq!(amount.number, "9007199254740992.02".parse().unwrap());
        let paged = store
            .query_journal_display_page(&strict, 1, 0)
            .unwrap()
            .value;
        assert_eq!(paged, projected);
        let next = store.query_journal_display_page(&all, 1, 1).unwrap().value;
        assert_eq!(next, page[..1]);
    }

    #[test]
    fn account_page_counts_same_day_assertions_before_postings_and_keeps_opening_balance() {
        let mut ledger = openbeans_core::parse_text(
            "ledger.beancount",
            r#"
2024-01-01 open Assets:Checking USD
2024-01-01 open Equity:Opening USD
2024-01-01 * "Opening"
  Assets:Checking 100.01 USD
  Equity:Opening -100.01 USD
2024-02-01 balance Assets:Checking 100.01 USD
2024-02-01 * "Deposit"
  Assets:Checking 0.02 USD
  Equity:Opening -0.02 USD
2024-02-02 balance Assets:Checking 99.00 USD
"#,
        );
        openbeans_core::book(&mut ledger);
        let mut store = Store::open_in_memory().unwrap();
        store.ingest(&ledger).unwrap();
        let from = NaiveDate::from_ymd_opt(2024, 2, 1).unwrap();
        let to = NaiveDate::from_ymd_opt(2024, 2, 2).unwrap();

        let (page, count) = store
            .account_journal_timeline_page("Assets:Checking", from, to, "USD", 2, 1)
            .unwrap();
        assert_eq!(count, 3);
        let [
            AccountTimelineItem::Transaction(txn),
            AccountTimelineItem::Balance(assertion),
        ] = page.items.as_slice()
        else {
            panic!(
                "The page should start after the first assertion and include the failed assertion"
            );
        };
        assert_eq!(txn.running_balance.value.to_string(), "100.03");
        assert_eq!(assertion.passed, Some(false));
        assert_eq!(page.summary.opening_balance.value.to_string(), "100.01");
        assert_eq!(page.summary.closing_balance.value.to_string(), "100.03");
        assert_eq!(
            page.summary.sparkline.first().unwrap().balance.to_string(),
            "100.03"
        );
    }

    #[test]
    fn bare_numeric_search_merges_amount_and_text_without_duplicate_transactions() {
        let mut store = Store::open_in_memory().unwrap();
        let mut ledger = ledger(&[
            "Unrelated amount",
            "Notice 360",
            "Electric bill",
            "Maintenance",
        ]);
        let entry_updates = [
            (Some("360.00"), None),
            (Some("360"), None),
            (None, Some("Power Co. 360°")),
            (None, Some("Power Co. 735°")),
        ];
        for (entry, (amount, payee)) in ledger.entries.iter_mut().zip(entry_updates) {
            let openbeans_core::Entry::Transaction(txn) = entry else {
                unreachable!("fixture contains only transactions");
            };
            txn.payee = payee.map(str::to_owned);
            if let Some(amount) = amount {
                txn.postings.push(Posting {
                    account: "Expenses:Utilities".into(),
                    units: Some(Amount {
                        number: amount.parse().unwrap(),
                        commodity: "USD".into(),
                    }),
                    ..Posting::default()
                });
            }
        }
        store.ingest(&ledger).unwrap();

        let result = store.omnibox_search("360", 4).unwrap();
        assert!(matches!(
            &result.hits[..],
            [OmniboxHit::Transaction(first), OmniboxHit::Transaction(second),
             OmniboxHit::Payee(payee), OmniboxHit::Transaction(third)]
            if first.narration == "Notice 360" && second.narration == "Unrelated amount"
                && payee == "Power Co. 360°" && third.narration == "Electric bill"
        ));
        let explicit = store.omnibox_search("= 360", 4).unwrap();
        assert_eq!(explicit.hits, result.hits[..2]);
        let limited = store.omnibox_search("360", 1).unwrap();
        assert_eq!(limited.hits, result.hits[..1]);
        let only_text = store.omnibox_search("735", 3).unwrap();
        assert!(matches!(
            &only_text.hits[..],
            [OmniboxHit::Payee(payee), OmniboxHit::Transaction(txn)]
            if payee == "Power Co. 735°" && txn.narration == "Maintenance"
        ));
    }

    #[test]
    fn exact_and_prefix_payees_rank_by_recency_before_the_fts_limit() {
        let mut store = Store::open_in_memory().unwrap();
        let mut ledger = ledger(&[
            "Same day and order, lower ID",
            "Same day and order, higher ID",
            "Same day, lower entry order",
            "Receipt",
            "Costco Costco Costco",
            "Costco mentioned in a long, otherwise unrelated note",
            "Fuel receipt",
        ]);
        let recent = "2026-12-10".parse().unwrap();
        let old = "2017-01-01".parse().unwrap();
        let future = "2027-01-01".parse().unwrap();
        for (entry, (date, order, payee)) in ledger.entries.iter_mut().zip([
            (recent, 20, Some("Costco")),
            (recent, 20, Some("Costco")),
            (recent, 10, Some("Costco")),
            (old, 90, Some("Costco")),
            (old, 100, None),
            (future, 110, None),
            (future, 120, Some("Costco Gas")),
        ]) {
            let openbeans_core::Entry::Transaction(txn) = entry else {
                unreachable!()
            };
            txn.date = date;
            txn.entry_order = order;
            txn.payee = payee.map(str::to_owned);
        }
        store.ingest(&ledger).unwrap();

        let transactions = |query, limit| {
            store
                .omnibox_search(query, limit)
                .unwrap()
                .hits
                .into_iter()
                .filter_map(|hit| match hit {
                    OmniboxHit::Transaction(row) => Some(row.narration),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let expected = [
            "Same day and order, higher ID",
            "Same day and order, lower ID",
            "Same day, lower entry order",
            "Receipt",
            "Fuel receipt",
            "Costco Costco Costco",
            "Costco mentioned in a long, otherwise unrelated note",
        ];
        assert_eq!(transactions("cOsTcO", 5), expected[..3]);
        assert_eq!(transactions("cOsTcO", 9), expected);
        assert_eq!(
            transactions("cost", 5),
            ["Fuel receipt", expected[0], expected[1]]
        );
    }

    #[test]
    fn fts_prefixes_accept_unicode_numbers_and_embedded_nul() {
        let mut store = Store::open_in_memory().unwrap();
        store
            .ingest(&ledger(&[
                "Power ²rated",
                "Half ½price",
                "Café original",
                "Private \u{e000}character",
            ]))
            .unwrap();
        for (query, expected) in [
            ("²", "Power ²rated"),
            ("½", "Half ½price"),
            ("Cafe\u{301}\0orig", "Café original"),
            ("\u{e000}", "Private \u{e000}character"),
        ] {
            let result = store.omnibox_search(query, 3).unwrap();
            assert!(
                matches!(&result.hits[..], [OmniboxHit::Transaction(row)] if row.narration == expected),
                "unexpected hits for {query:?}: {:?}",
                result.hits
            );
        }
    }

    #[test]
    fn failed_reindex_keeps_the_previous_journal_and_fts() {
        let mut store = Store::open_in_memory().unwrap();
        store.ingest(&ledger(&["Café Original"])).unwrap();
        store
            .conn
            .execute_batch(
                "CREATE TRIGGER reject_replacement BEFORE INSERT ON txns
             WHEN NEW.narration = 'Reject replacement'
             BEGIN SELECT RAISE(ABORT, 'replacement rejected'); END;",
            )
            .unwrap();
        let replacement = ledger(&["Café New", "Reject replacement"]);
        assert!(store.ingest(&replacement).is_err());
        let page = store
            .query_journal_page(&JournalFilter::default(), 10, 0)
            .unwrap();
        assert_eq!(
            page.rows
                .iter()
                .map(|row| row.narration.as_str())
                .collect::<Vec<_>>(),
            ["Café Original"]
        );
        let search = store.omnibox_search("cafe orig", 10).unwrap();
        assert!(
            matches!(&search.hits[..], [OmniboxHit::Transaction(row)] if row.narration == "Café Original")
        );
        assert!(
            store
                .omnibox_search("cafe new", 10)
                .unwrap()
                .hits
                .is_empty()
        );

        store
            .conn
            .execute_batch("DROP TRIGGER reject_replacement")
            .unwrap();
        store.ingest(&replacement).unwrap();
        assert!(
            store
                .omnibox_search("cafe orig", 10)
                .unwrap()
                .hits
                .is_empty()
        );
        let search = store.omnibox_search("cafe new", 10).unwrap();
        assert!(
            matches!(&search.hits[..], [OmniboxHit::Transaction(row)] if row.narration == "Café New")
        );
    }

    #[test]
    fn virtual_page_jumps_preserve_order_across_evictions() {
        let mut store = Store::open_in_memory().unwrap();
        store
            .ingest(&ledger(&["first", "second", "third", "fourth", "fifth"]))
            .unwrap();
        let mut cache = store
            .journal_cache(&JournalFilter::default(), 2, 1)
            .unwrap();
        for (index, expected) in [
            (4, "first"),
            (1, "fourth"),
            (0, "fifth"),
            (2, "third"),
            (3, "second"),
            (4, "first"),
        ] {
            let id = cache.id_at(index).unwrap();
            let row = cache.row(index).unwrap().value.unwrap();
            assert_eq!((row.id, row.narration.as_str()), (id, expected));
        }
        assert!(cache.row(5).unwrap().value.is_none());
    }
}
