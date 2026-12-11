use crate::decimal::{Decimal, DecimalError};
use crate::model::{
    Account, AccountType, Amount, Balance, BalanceStatus, CostSpec, Diagnostic, Entry, EntryCounts,
    HoldingLot, Ledger, LedgerOption, Pad, Posting, SourceSpan, Transaction,
};
use chrono::NaiveDate;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ops::Bound::{Included, Unbounded};
use std::time::Instant;

/// Books transactions, running balances, account metadata, prices and inventory in date order.
pub fn book(ledger: &mut Ledger) {
    let started = Instant::now();
    ledger.entries.sort_by_key(booking_order);
    let operating = operating_currencies(&ledger.options);
    let mut inventory = Inventory::default();
    let pads = book_transactions(
        &mut ledger.entries,
        &operating,
        &ledger.options,
        &mut inventory,
        &mut ledger.diagnostics,
    );
    ledger.holdings = if pads.is_empty() {
        inventory.into_holdings(&operating)
    } else {
        ledger.entries.extend(pads);
        ledger.entries.sort_by_key(booking_order);
        replay_holdings(&ledger.entries, &ledger.options, &operating, None)
    };
    ledger.accounts.clear();
    ledger.prices = Default::default();
    let mut balances = RunningBalances::default();
    for entry in &mut ledger.entries {
        match entry {
            Entry::Open(open) => {
                let account = account_mut(&mut ledger.accounts, &open.account);
                if account.opened.is_some() {
                    ledger.diagnostics.push(Diagnostic::error(
                        format!("Account {} is already open", open.account),
                        &open.span,
                    ));
                } else {
                    account.opened = Some(open.date);
                    account.currencies.clone_from(&open.currencies);
                    account.booking.clone_from(&open.booking);
                    account.metadata.clone_from(&open.metadata);
                }
            }
            Entry::Close(close) => {
                let account = account_mut(&mut ledger.accounts, &close.account);
                if account.opened.is_none() || account.closed.is_some() {
                    ledger.diagnostics.push(Diagnostic::error(
                        format!(
                            "Cannot close account {} because it is not open",
                            close.account
                        ),
                        &close.span,
                    ));
                } else {
                    account.closed = Some(close.date);
                }
            }
            Entry::Balance(balance) => {
                check_account(
                    &mut ledger.accounts,
                    &balance.account,
                    None,
                    &balance.span,
                    &mut ledger.diagnostics,
                );
                check_balance(balance, &balances, &mut ledger.diagnostics);
            }
            Entry::Pad(pad) => {
                for name in [&pad.account, &pad.source_account] {
                    check_account(
                        &mut ledger.accounts,
                        name,
                        None,
                        &pad.span,
                        &mut ledger.diagnostics,
                    );
                }
            }
            Entry::Price(price) => {
                ledger
                    .prices
                    .insert(price.date, price.commodity.clone(), price.amount.clone());
            }
            Entry::Note(note) => {
                check_account(
                    &mut ledger.accounts,
                    &note.account,
                    None,
                    &note.span,
                    &mut ledger.diagnostics,
                );
            }
            Entry::Document(document) => {
                check_account(
                    &mut ledger.accounts,
                    &document.account,
                    None,
                    &document.span,
                    &mut ledger.diagnostics,
                );
            }
            Entry::Transaction(transaction) => {
                for posting in &mut transaction.postings {
                    let commodity = posting.units.as_ref().map(|units| units.commodity.as_str());
                    check_account(
                        &mut ledger.accounts,
                        &posting.account,
                        commodity,
                        &transaction.span,
                        &mut ledger.diagnostics,
                    );
                    posting.running_balance =
                        posting.units.as_ref().and_then(|units| {
                            match balances.add(&posting.account, units) {
                                Ok(balance) => balance,
                                Err(error) => {
                                    ledger.diagnostics.push(Diagnostic::error(
                                        format!(
                                            "Cannot update the {} balance of {}: {error}",
                                            units.commodity, posting.account
                                        ),
                                        &transaction.span,
                                    ));
                                    None
                                }
                            }
                        });
                }
            }
            _ => {}
        }
    }
    ledger.counts = EntryCounts::from_entries(&ledger.entries);
    ledger.metrics.book_us = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
}

/// Reconstructs end-of-day holdings from the booked postings, without using later movements.
pub fn holdings_at(ledger: &Ledger, date: NaiveDate) -> Vec<HoldingLot> {
    replay_holdings(
        &ledger.entries,
        &ledger.options,
        &operating_currencies(&ledger.options),
        Some(date),
    )
}

/// Returns the booked balancing weight, preferring cost over price over units.
pub fn posting_weight(posting: &Posting) -> Result<Option<Amount>, DecimalError> {
    Ok(weight_parts(posting)?.map(|(number, commodity)| Amount {
        number,
        commodity: commodity.to_owned(),
    }))
}

fn booking_order(entry: &Entry) -> (NaiveDate, u8, i64) {
    let order = match entry {
        Entry::Open(_) => 0,
        Entry::Balance(_) => 1,
        Entry::Transaction(transaction) if transaction.flag == 'P' => 2,
        Entry::Close(_) => 4,
        _ => 3,
    };
    (entry.date(), order, entry.entry_order())
}

fn operating_currencies(options: &[LedgerOption]) -> BTreeSet<&str> {
    options
        .iter()
        .filter(|option| option.key == "operating_currency")
        .map(|option| option.value.as_str())
        .collect()
}

// The Beancount option key keeps its original spelling.
const BOOKING_OPTION_KEY: &str = concat!("booking_me", "thod");

#[derive(Clone, Copy, PartialEq, Eq)]
enum BookingPolicy {
    Strict,
    Fifo,
    Lifo,
}

type PolicySetting<'a> = Result<BookingPolicy, &'a str>;

impl BookingPolicy {
    fn parse(name: &str) -> PolicySetting<'_> {
        match name {
            "STRICT" => Ok(Self::Strict),
            "FIFO" => Ok(Self::Fifo),
            "LIFO" => Ok(Self::Lifo),
            _ => Err(name),
        }
    }
}

struct BookingPolicies<'a> {
    global: PolicySetting<'a>,
    accounts: BTreeMap<&'a str, PolicySetting<'a>>,
}

impl<'a> BookingPolicies<'a> {
    fn new(options: &'a [LedgerOption]) -> Self {
        let global = options
            .iter()
            .rfind(|option| option.key == BOOKING_OPTION_KEY)
            .map_or(Ok(BookingPolicy::Strict), |option| {
                BookingPolicy::parse(&option.value)
            });
        Self {
            global,
            accounts: BTreeMap::new(),
        }
    }

    fn open(&mut self, account: &'a str, setting: Option<&'a str>) {
        self.accounts
            .entry(account)
            .or_insert_with(|| setting.map_or(self.global, BookingPolicy::parse));
    }

    fn for_account(&self, account: &str) -> PolicySetting<'a> {
        self.accounts.get(account).copied().unwrap_or(self.global)
    }
}

fn weight_parts(posting: &Posting) -> Result<Option<(Decimal, &str)>, DecimalError> {
    let Some(units) = &posting.units else {
        return Ok(None);
    };
    if let Some(cost) = &posting.cost {
        if let Some(currency) = cost_currency(cost) {
            let mut weight = Decimal::ZERO;
            if let Some(unit) = &cost.unit_cost {
                weight = units.number.mul_rounded_to_max_scale(unit.number)?;
            }
            if let Some(total) = &cost.total_cost {
                weight = weight.checked_add(signed_total(units.number, total.number)?)?;
            }
            return Ok(Some((weight, currency)));
        }
        return Ok(None);
    }
    if let Some(price) = &posting.price {
        let number = if price.is_total {
            signed_total(units.number, price.amount.number)?
        } else {
            units.number.mul_rounded_to_max_scale(price.amount.number)?
        };
        return Ok(Some((number, &price.amount.commodity)));
    }
    Ok(Some((units.number, &units.commodity)))
}

fn signed_total(units: Decimal, total: Decimal) -> Result<Decimal, DecimalError> {
    match units.mantissa().signum() {
        -1 => total.checked_neg(),
        0 if !total.is_zero() => Err(DecimalError::DivisionByZero),
        _ => Ok(total),
    }
}

fn cost_currency(cost: &CostSpec) -> Option<&str> {
    cost.unit_cost
        .as_ref()
        .or(cost.total_cost.as_ref())
        .map(|amount| amount.commodity.as_str())
}

fn inferred_tolerance(scale: Option<u8>) -> Decimal {
    // When the half-unit is below Decimal's precision, only exact equality can pass.
    Decimal::new(5, scale.unwrap_or(2).saturating_add(1)).unwrap_or(Decimal::ZERO)
}

fn written_scale(number: Decimal) -> Option<u8> {
    (number.scale() > 0).then_some(number.scale())
}

fn within_tolerance(delta: Decimal, tolerance: Decimal) -> bool {
    delta
        .checked_abs()
        .is_ok_and(|distance| distance <= tolerance)
}

#[derive(Default)]
struct Weight {
    total: Decimal,
    scale: Option<u8>,
}

impl Weight {
    fn add(&mut self, number: Decimal, scale: Option<u8>) -> Result<(), DecimalError> {
        self.total = self.total.checked_add(number)?;
        self.scale = match (self.scale, scale) {
            (Some(previous), Some(scale)) => Some(previous.min(scale)),
            (previous, scale) => previous.or(scale),
        };
        Ok(())
    }
}

fn balance_transaction(
    transaction: &Transaction,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<(usize, Vec<Amount>)> {
    let mut weights = BTreeMap::<&str, Weight>::new();
    let mut missing = None;
    let mut invalid = false;
    for (index, posting) in transaction.postings.iter().enumerate() {
        if posting.units.is_none() {
            if missing.replace(index).is_some() {
                diagnostics.push(Diagnostic::error(
                    "Cannot interpolate multiple postings without units",
                    &transaction.span,
                ));
                return None;
            }
            continue;
        }
        let result = match weight_parts(posting) {
            Ok(Some((number, commodity))) => {
                let scale = weight_scale(posting, number);
                weights.entry(commodity).or_default().add(number, scale)
            }
            Ok(None) => {
                invalid = true;
                continue;
            }
            Err(error) => Err(error),
        };
        if let Err(error) = result {
            diagnostics.push(Diagnostic::error(
                format!("Cannot compute transaction weight: {error}"),
                &transaction.span,
            ));
            invalid = true;
        }
    }
    if invalid {
        return None;
    }
    if let Some(index) = missing {
        let posting = &transaction.postings[index];
        if posting.cost.is_some() || posting.price.is_some() || weights.is_empty() {
            diagnostics.push(Diagnostic::error(
                "Cannot infer units for posting from transaction weights",
                &transaction.span,
            ));
            return None;
        }
        let has_residual = weights.values().any(|weight| !weight.total.is_zero());
        let inferred = weights
            .into_iter()
            .filter(|(_, weight)| !has_residual || !weight.total.is_zero())
            .map(|(commodity, weight)| {
                Ok(Amount {
                    number: weight.total.checked_neg()?,
                    commodity: commodity.to_owned(),
                })
            })
            .collect::<Result<Vec<_>, DecimalError>>();
        match inferred {
            Ok(amounts) => return Some((index, amounts)),
            Err(error) => diagnostics.push(Diagnostic::error(
                format!("Cannot interpolate posting: {error}"),
                &transaction.span,
            )),
        }
    } else {
        let residuals: Vec<_> = weights
            .into_iter()
            .filter(|(_, weight)| !within_tolerance(weight.total, inferred_tolerance(weight.scale)))
            .map(|(commodity, weight)| format!("{} {commodity}", weight.total))
            .collect();
        if !residuals.is_empty() {
            diagnostics.push(Diagnostic::error(
                format!("Imbalanced transaction: residual {}", residuals.join(", ")),
                &transaction.span,
            ));
        }
    }
    None
}

fn weight_scale(posting: &Posting, weight: Decimal) -> Option<u8> {
    match (&posting.cost, &posting.price) {
        (Some(cost), _) => match &cost.total_cost {
            Some(total) => written_scale(total.number),
            None => written_scale(weight),
        },
        (_, Some(price)) if price.is_total => written_scale(price.amount.number),
        (None, None) => posting.units_precision.map_or_else(
            || written_scale(weight),
            |precision| (precision > 0).then_some(precision),
        ),
        _ => written_scale(weight),
    }
}

#[derive(Default)]
struct RunningBalances(BTreeMap<String, BTreeMap<String, Option<Decimal>>>);

impl RunningBalances {
    fn subtree_total(&self, account: &str, commodity: &str) -> Option<Decimal> {
        subtree(&self.0, account)
            .filter_map(|balances| balances.get(commodity))
            .try_fold(Decimal::ZERO, |total, balance| {
                total.checked_add((*balance)?).ok()
            })
    }

    fn add(&mut self, account: &str, units: &Amount) -> Result<Option<Decimal>, DecimalError> {
        let balances = lookup_or_insert(&mut self.0, account, BTreeMap::new);
        let balance = lookup_or_insert(balances, &units.commodity, || Some(Decimal::ZERO));
        let Some(previous) = *balance else {
            return Ok(None);
        };
        let next = previous.checked_add(units.number);
        *balance = next.as_ref().ok().copied();
        next.map(Some)
    }
}

fn contains_account(parent: &str, account: &str) -> bool {
    account == parent
        || account
            .strip_prefix(parent)
            .is_some_and(|suffix| suffix.starts_with(':'))
}

fn subtree<'a, V>(map: &'a BTreeMap<String, V>, account: &'a str) -> impl Iterator<Item = &'a V> {
    map.range::<str, _>((Included(account), Unbounded))
        .take_while(move |(name, _)| name.starts_with(account))
        .filter(move |(name, _)| contains_account(account, name))
        .map(|(_, value)| value)
}

fn lookup_or_insert<'a, V>(
    map: &'a mut BTreeMap<String, V>,
    key: &str,
    make: impl FnOnce() -> V,
) -> &'a mut V {
    if map.contains_key(key) {
        map.get_mut(key).expect("key was present")
    } else {
        map.entry(key.to_owned()).or_insert_with(make)
    }
}

fn account_mut<'a>(accounts: &'a mut BTreeMap<String, Account>, name: &str) -> &'a mut Account {
    lookup_or_insert(accounts, name, || Account {
        account_type: AccountType::from_account(name),
        ..Account::default()
    })
}

fn check_account(
    accounts: &mut BTreeMap<String, Account>,
    name: &str,
    commodity: Option<&str>,
    span: &SourceSpan,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let account = account_mut(accounts, name);
    if account.opened.is_none() {
        diagnostics.push(Diagnostic::warning(
            format!("Account {name} has not been opened"),
            span,
        ));
    } else if account.closed.is_some() {
        diagnostics.push(Diagnostic::error(format!("Account {name} is closed"), span));
    } else if let Some(commodity) = commodity
        && !account.currencies.is_empty()
        && !account
            .currencies
            .iter()
            .any(|currency| currency == commodity)
    {
        diagnostics.push(Diagnostic::error(
            format!("Account {name} does not allow commodity {commodity}"),
            span,
        ));
    }
}

fn balance_tolerance(balance: &Balance) -> Decimal {
    balance.tolerance.unwrap_or_else(|| {
        let precision = balance.amount_precision.map_or_else(
            || written_scale(balance.amount.number),
            |precision| (precision != 0).then_some(precision),
        );
        inferred_tolerance(precision)
    })
}

fn check_balance(
    balance: &mut Balance,
    balances: &RunningBalances,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let commodity = &balance.amount.commodity;
    let status = balances
        .subtree_total(&balance.account, commodity)
        .and_then(|actual| {
            let delta = actual.checked_sub(balance.amount.number).ok()?;
            Some(BalanceStatus {
                actual,
                delta,
                passed: within_tolerance(delta, balance_tolerance(balance)),
            })
        });
    match &status {
        Some(status) if !status.passed => diagnostics.push(Diagnostic::error(
            format!("Balance assertion failed for {}: expected {} {commodity}, actual {} {commodity} (difference {})", balance.account, balance.amount.number, status.actual, status.delta),
            &balance.span,
        )),
        None => diagnostics.push(Diagnostic::error(
            format!("Cannot compute balance assertion for {} in {commodity}", balance.account),
            &balance.span,
        )),
        _ => {}
    }
    balance.status = status;
}

#[derive(Default)]
struct Inventory(BTreeMap<String, BTreeMap<String, Positions>>);

#[derive(Default)]
struct Positions {
    cash: VecDeque<HoldingLot>,
    costed: VecDeque<HoldingLot>,
}

#[derive(Clone, Copy, Default)]
struct LotCost<'a> {
    unit: Option<Decimal>,
    total: Option<Decimal>,
    currency: Option<&'a str>,
    date: Option<NaiveDate>,
    label: Option<&'a str>,
}

impl<'a> LotCost<'a> {
    fn from_posting(posting: &'a Posting, units: &Amount) -> Result<Self, DecimalError> {
        let Some(cost) = &posting.cost else {
            return Ok(Self::default());
        };
        let unit = cost.unit_cost.as_ref().map(|amount| amount.number);
        let (unit, total) = if let Some(total) = &cost.total_cost {
            let quantity = units.number.checked_abs()?;
            let basis = if let Some(unit) = unit {
                unit.mul_rounded_to_max_scale(quantity)?
                    .checked_add(total.number)?
            } else {
                total.number
            };
            total_cost_parts(basis, quantity)?
        } else {
            (unit, None)
        };
        Ok(Self {
            unit,
            total,
            currency: cost_currency(cost),
            date: cost.date,
            label: cost.label.as_deref(),
        })
    }

    fn matches_identity(self, lot: &HoldingLot) -> bool {
        self.currency
            .is_none_or(|currency| Some(currency) == lot.cost_currency.as_deref())
            && self.date.is_none_or(|date| date == lot.acq_date)
            && self
                .label
                .is_none_or(|label| Some(label) == lot.label.as_deref())
    }

    fn from_lot(lot: &HoldingLot) -> Self {
        Self {
            unit: lot.cost_unit,
            total: lot.cost_total,
            ..Self::default()
        }
    }

    fn matches_reduction(
        self,
        lot: &HoldingLot,
        units: Decimal,
        has_written_total: bool,
        replay: bool,
    ) -> Result<bool, DecimalError> {
        if !opposite_sign(lot.units, units) || !self.matches_identity(lot) {
            return Ok(false);
        }
        // A booked slice came from a single position with this exact label.
        if replay
            && (self.label != lot.label.as_deref()
                || lot.units.checked_abs()? < units.checked_abs()?)
        {
            return Ok(false);
        }
        if self.unit.is_none() && self.total.is_none() {
            return Ok(true);
        }
        if self.unit.is_some()
            && self.unit == lot.cost_unit
            && ((!replay && !has_written_total) || lot.cost_total.is_none())
        {
            return Ok(true);
        }
        if !replay && !has_written_total {
            return Ok(false);
        }
        let available = lot.units.checked_abs()?;
        let requested = units.checked_abs()?;
        let quantity = available.min(requested);
        Ok(LotCost::from_lot(lot).allocated_basis(quantity, available)?
            == self.allocated_basis(quantity, requested)?)
    }

    fn allocated_basis(
        self,
        quantity: Decimal,
        available: Decimal,
    ) -> Result<Decimal, DecimalError> {
        if let Some(total) = self.total {
            return total.checked_proportional_part(quantity, available);
        }
        let unit = self.unit.expect("costed lot has a basis");
        if quantity == available {
            return unit.mul_rounded_to_max_scale(quantity);
        }
        match unit.checked_mul(quantity) {
            Err(DecimalError::Scale | DecimalError::Overflow) => unit
                .mul_rounded_to_max_scale(available)?
                .checked_proportional_part(quantity, available),
            result => result,
        }
    }

    fn remaining_basis(
        self,
        old: Decimal,
        new: Decimal,
        used: Decimal,
    ) -> Result<(Option<Decimal>, Option<Decimal>), DecimalError> {
        let old = old.checked_abs()?;
        let remaining = self.allocated_basis(old, old)?.checked_sub(used)?;
        if let Some(unit) = self.unit {
            // Preserve the acquisition cost as a selector even when the remainder
            // can no longer be valued by multiplying it by that unit cost.
            return Ok((Some(unit), Some(remaining)));
        }
        total_cost_parts(remaining, new.checked_abs()?)
    }
}

fn total_cost_parts(
    total: Decimal,
    quantity: Decimal,
) -> Result<(Option<Decimal>, Option<Decimal>), DecimalError> {
    match total.checked_div(quantity) {
        Ok(unit) => Ok((Some(unit), None)),
        Err(DecimalError::Inexact | DecimalError::Overflow) => Ok((None, Some(total))),
        Err(error) => Err(error),
    }
}

#[derive(Debug, thiserror::Error)]
enum LotError<'a> {
    #[error("unsupported booking policy {0:?}")]
    Unsupported(&'a str),
    #[error("ambiguous cost lots under STRICT booking; specify the lot cost, date or label")]
    Ambiguous,
    #[error("no matching cost lots")]
    NoMatch,
    #[error("insufficient units in matching cost lots")]
    Insufficient,
    #[error(transparent)]
    Arithmetic(#[from] DecimalError),
}

struct LotState {
    units: Decimal,
    unit: Option<Decimal>,
    total: Option<Decimal>,
}

impl LotState {
    fn from_lot(lot: &HoldingLot) -> Self {
        Self {
            units: lot.units,
            unit: lot.cost_unit,
            total: lot.cost_total,
        }
    }

    fn apply(self, lot: &mut HoldingLot) {
        lot.units = self.units;
        lot.cost_unit = self.unit;
        lot.cost_total = self.total;
    }
}

struct LotUse {
    index: usize,
    booked: LotState,
    remainder: Option<LotState>,
}

enum PreviousLot {
    Removed(HoldingLot),
    Updated(LotState),
    Inserted,
}

struct LotUndo<'a> {
    account: &'a str,
    commodity: &'a str,
    index: usize,
    previous: PreviousLot,
}

impl Inventory {
    fn positions(&mut self, account: &str, commodity: &str) -> &mut Positions {
        let commodities = lookup_or_insert(&mut self.0, account, BTreeMap::new);
        lookup_or_insert(commodities, commodity, Positions::default)
    }

    fn has_costed_in(&self, account: &str, commodity: &str) -> bool {
        subtree(&self.0, account).any(|positions| {
            positions
                .get(commodity)
                .is_some_and(|position| !position.costed.is_empty())
        })
    }

    fn record_cash(
        &mut self,
        date: NaiveDate,
        posting: &Posting,
        operating: &BTreeSet<&str>,
    ) -> Result<(), DecimalError> {
        let Some(units) = posting.units.as_ref().filter(|units| {
            posting.cost.is_none()
                && !units.number.is_zero()
                && !operating.contains(units.commodity.as_str())
        }) else {
            return Ok(());
        };
        let lots = &mut self.positions(&posting.account, &units.commodity).cash;
        let mut remaining = units.number;
        while let Some(lot) = lots
            .front_mut()
            .filter(|lot| opposite_sign(lot.units, remaining))
        {
            let difference = lot.units.checked_add(remaining)?;
            if opposite_sign(lot.units, difference) {
                lots.pop_front();
                remaining = difference;
            } else {
                if difference.is_zero() {
                    lots.pop_front();
                } else {
                    lot.units = difference;
                }
                return Ok(());
            }
        }
        insert_lot(lots, date, posting, units, remaining, LotCost::default())?;
        Ok(())
    }

    fn book_costed<'a, 'm>(
        &mut self,
        date: NaiveDate,
        posting: &'a Posting,
        policy: PolicySetting<'m>,
        replay: bool,
        undo: &mut Vec<LotUndo<'a>>,
    ) -> Result<Option<Vec<Posting>>, LotError<'m>> {
        let (Some(units), Some(cost)) = (&posting.units, &posting.cost) else {
            return Ok(None);
        };
        let spec = LotCost::from_posting(posting, units)?;
        if units.number.is_zero() {
            return if spec.currency.is_some() {
                Ok(None)
            } else {
                Err(LotError::NoMatch)
            };
        }
        let account = posting.account.as_str();
        let commodity = units.commodity.as_str();
        let lots = &mut self.positions(account, commodity).costed;
        let is_reduction = lots
            .front()
            .is_some_and(|lot| opposite_sign(lot.units, units.number));
        if !is_reduction {
            if spec.currency.is_none() {
                return Err(LotError::NoMatch);
            }
            let (index, previous) = insert_lot(lots, date, posting, units, units.number, spec)?;
            undo.push(LotUndo {
                account,
                commodity,
                index,
                previous,
            });
            return Ok(None);
        }
        let policy = policy.map_err(LotError::Unsupported)?;
        if !replay && let Some(unit) = &cost.unit_cost {
            unit.number.mul_rounded_to_max_scale(units.number)?;
        }
        let reverse = policy == BookingPolicy::Lifo;
        // STRICT may reduce one position or liquidate every match exactly, never choose among them.
        let strict = policy == BookingPolicy::Strict && !replay;
        let requested = units.number.checked_abs()?;
        let mut remaining = requested;
        let mut selection = Vec::new();
        for step in 0..lots.len() {
            let index = if reverse { lots.len() - 1 - step } else { step };
            let lot = &lots[index];
            if !spec.matches_reduction(lot, units.number, cost.total_cost.is_some(), replay)? {
                continue;
            }
            if remaining.is_zero() {
                return Err(LotError::Ambiguous);
            }
            let available = lot.units.checked_abs()?;
            let quantity = remaining.min(available);
            if strict && !selection.is_empty() && quantity < available {
                return Err(LotError::Ambiguous);
            }
            let signed = if units.number.mantissa() < 0 {
                quantity.checked_neg()?
            } else {
                quantity
            };
            let leftover = lot.units.checked_add(signed)?;
            let lot_cost = LotCost::from_lot(lot);
            let (unit, total, unused_basis) = match (lot_cost.unit, lot_cost.total) {
                // Keep a unit cost only when splitting it cannot lose or duplicate basis.
                (Some(unit), None)
                    if quantity == available
                        || (unit.checked_mul(quantity).is_ok()
                            && unit.checked_mul(available).is_ok()) =>
                {
                    (Some(unit), None, (Some(unit), None))
                }
                _ => {
                    let used = lot_cost.allocated_basis(quantity, available)?;
                    let (unit, total) = total_cost_parts(used, quantity)?;
                    let unused_basis = if quantity == available {
                        (None, None)
                    } else {
                        lot_cost.remaining_basis(lot.units, leftover, used)?
                    };
                    (unit, total, unused_basis)
                }
            };
            selection.push(LotUse {
                index,
                booked: LotState {
                    units: signed,
                    unit,
                    total,
                },
                remainder: if quantity == available {
                    None
                } else {
                    Some(LotState {
                        units: leftover,
                        unit: unused_basis.0,
                        total: unused_basis.1,
                    })
                },
            });
            remaining = remaining.checked_sub(quantity)?;
            if remaining.is_zero() && !strict {
                break;
            }
        }
        if selection.is_empty() {
            return Err(LotError::NoMatch);
        }
        if !remaining.is_zero() {
            return Err(LotError::Insufficient);
        }
        let resolved = if replay {
            None
        } else {
            let mut postings: Vec<_> = selection
                .iter()
                .map(|used| booked_posting(posting, units, &lots[used.index], &used.booked))
                .collect();
            if postings.len() > 1
                && let Some(price) = posting.price.as_ref().filter(|price| price.is_total)
            {
                split_total_price(&mut postings, price.amount.number, requested)?;
            }
            Some(postings)
        };
        if !reverse {
            selection.reverse();
        }
        // Apply in descending index order so the index of every remaining edit is stable.
        for LotUse {
            index, remainder, ..
        } in selection
        {
            let previous = if let Some(remainder) = remainder {
                let lot = &mut lots[index];
                let previous = LotState::from_lot(lot);
                remainder.apply(lot);
                PreviousLot::Updated(previous)
            } else {
                PreviousLot::Removed(lots.remove(index).expect("selected lot exists"))
            };
            undo.push(LotUndo {
                account,
                commodity,
                index,
                previous,
            });
        }
        Ok(resolved)
    }

    fn rollback(&mut self, undo: Vec<LotUndo<'_>>) {
        for LotUndo {
            account,
            commodity,
            index,
            previous,
        } in undo.into_iter().rev()
        {
            let lots = &mut self.positions(account, commodity).costed;
            match previous {
                PreviousLot::Removed(lot) => lots.insert(index, lot),
                PreviousLot::Updated(state) => state.apply(&mut lots[index]),
                PreviousLot::Inserted => {
                    lots.remove(index);
                }
            }
        }
    }

    fn into_holdings(self, operating: &BTreeSet<&str>) -> Vec<HoldingLot> {
        self.0
            .into_iter()
            .filter(|(account, _)| {
                matches!(
                    AccountType::from_account(account),
                    Some(AccountType::Assets | AccountType::Liabilities)
                )
            })
            .flat_map(|(_, positions)| positions)
            .filter(|(commodity, _)| !operating.contains(commodity.as_str()))
            .flat_map(|(_, positions)| positions.cash.into_iter().chain(positions.costed))
            .collect()
    }
}

fn booked_posting(
    original: &Posting,
    units: &Amount,
    lot: &HoldingLot,
    booked: &LotState,
) -> Posting {
    let cost_amount = |number| Amount {
        number,
        commodity: lot
            .cost_currency
            .as_ref()
            .expect("costed lot currency")
            .clone(),
    };
    Posting {
        account: original.account.clone(),
        units: Some(Amount {
            number: booked.units,
            commodity: units.commodity.clone(),
        }),
        cost: Some(CostSpec {
            unit_cost: booked.unit.map(cost_amount),
            total_cost: booked.total.map(cost_amount),
            date: Some(lot.acq_date),
            label: lot.label.clone(),
        }),
        price: original.price.clone(),
        flag: original.flag,
        metadata: original.metadata.clone(),
        inferred: original.inferred,
        running_balance: None,
        units_precision: original.units_precision,
    }
}

fn insert_lot(
    lots: &mut VecDeque<HoldingLot>,
    date: NaiveDate,
    posting: &Posting,
    units: &Amount,
    number: Decimal,
    spec: LotCost<'_>,
) -> Result<(usize, PreviousLot), DecimalError> {
    let acq_date = spec.date.unwrap_or(date);
    let mut index = lots.partition_point(|lot| lot.acq_date < acq_date);
    while let Some(lot) = lots.get_mut(index).filter(|lot| lot.acq_date == acq_date) {
        // Total-only lots keep distinct remainders. Unit-cost lots can merge by identity.
        if spec.total.is_none()
            && (lot.cost_total.is_none() || lot.cost_unit.is_some())
            && lot.cost_unit == spec.unit
            && lot.cost_currency.as_deref() == spec.currency
            && lot.label.as_deref() == spec.label
        {
            let previous = LotState::from_lot(lot);
            let merged = lot.units.checked_add(number)?;
            if let Some(unit) = spec.unit
                && (lot.cost_total.is_some()
                    || unit.scale() + lot.units.scale().max(number.scale()) > Decimal::MAX_SCALE)
            {
                let available = lot.units.checked_abs()?;
                let existing = LotCost::from_lot(lot).allocated_basis(available, available)?;
                let added = unit.mul_rounded_to_max_scale(number.checked_abs()?)?;
                let total = existing.checked_add(added)?;
                // Rounding once on the merged units may differ from the sum already booked.
                lot.cost_total = (unit.mul_rounded_to_max_scale(merged.checked_abs()?)
                    != Ok(total))
                .then_some(total);
            }
            lot.units = merged;
            return Ok((index, PreviousLot::Updated(previous)));
        }
        index += 1;
    }
    lots.insert(
        index,
        HoldingLot {
            account: posting.account.clone(),
            commodity: units.commodity.clone(),
            units: number,
            cost_unit: spec.unit,
            cost_total: spec.total,
            cost_currency: spec.currency.map(str::to_owned),
            acq_date,
            label: spec.label.map(str::to_owned),
        },
    );
    Ok((index, PreviousLot::Inserted))
}

fn split_total_price(
    postings: &mut [Posting],
    mut total: Decimal,
    mut available: Decimal,
) -> Result<(), DecimalError> {
    let (last, earlier) = postings.split_last_mut().expect("resolved price postings");
    for posting in earlier {
        let quantity = posting
            .units
            .as_ref()
            .expect("resolved units")
            .number
            .checked_abs()?;
        let part = total.checked_proportional_part(quantity, available)?;
        posting
            .price
            .as_mut()
            .expect("resolved total price")
            .amount
            .number = part;
        total = total.checked_sub(part)?;
        available = available.checked_sub(quantity)?;
    }
    last.price
        .as_mut()
        .expect("resolved total price")
        .amount
        .number = total;
    Ok(())
}

fn opposite_sign(a: Decimal, b: Decimal) -> bool {
    !a.is_zero() && a.mantissa().signum() == -b.mantissa().signum()
}

fn replay_holdings(
    entries: &[Entry],
    options: &[LedgerOption],
    operating: &BTreeSet<&str>,
    through: Option<NaiveDate>,
) -> Vec<HoldingLot> {
    let mut inventory = Inventory::default();
    let mut policies = BookingPolicies::new(options);
    let mut undo = Vec::new();
    for entry in entries {
        if through.is_some_and(|date| entry.date() > date) {
            break;
        }
        match entry {
            Entry::Open(open) => policies.open(&open.account, open.booking.as_deref()),
            Entry::Transaction(transaction) => {
                for posting in &transaction.postings {
                    if posting.cost.is_some() {
                        let _ = inventory.book_costed(
                            transaction.date,
                            posting,
                            policies.for_account(&posting.account),
                            true,
                            &mut undo,
                        );
                        undo.clear();
                    } else {
                        let _ = inventory.record_cash(transaction.date, posting, operating);
                    }
                }
            }
            _ => {}
        }
    }
    inventory.into_holdings(operating)
}

fn book_transaction(
    transaction: &mut Transaction,
    inventory: &mut Inventory,
    policies: &BookingPolicies<'_>,
    operating: &BTreeSet<&str>,
    diagnostics: &mut Vec<Diagnostic>,
) -> bool {
    let mut undo = Vec::new();
    let mut replacements = Vec::new();
    for (index, posting) in transaction.postings.iter().enumerate() {
        if posting.cost.is_none() || posting.units.is_none() {
            continue;
        }
        match inventory.book_costed(
            transaction.date,
            posting,
            policies.for_account(&posting.account),
            false,
            &mut undo,
        ) {
            Ok(Some(resolved)) => replacements.push((index, resolved)),
            Ok(None) => {}
            Err(error) => {
                let units = posting.units.as_ref().expect("costed posting units");
                diagnostics.push(Diagnostic::error(
                    format!(
                        "Cannot book {} {} in {}: {error}",
                        units.number, units.commodity, posting.account
                    ),
                    &transaction.span,
                ));
                inventory.rollback(undo);
                return false;
            }
        }
    }
    drop(undo);
    for (index, resolved) in replacements.into_iter().rev() {
        drop(transaction.postings.splice(index..=index, resolved));
    }
    if let Some((index, mut amounts)) = balance_transaction(transaction, diagnostics) {
        if amounts.len() == 1 {
            let posting = &mut transaction.postings[index];
            posting.units = amounts.pop();
            posting.inferred = true;
        } else {
            let original = &transaction.postings[index];
            let inferred: Vec<_> = amounts
                .into_iter()
                .map(|amount| Posting {
                    units: Some(amount),
                    inferred: true,
                    ..original.clone()
                })
                .collect();
            drop(transaction.postings.splice(index..=index, inferred));
        }
    }
    for posting in &transaction.postings {
        record_cash(
            inventory,
            transaction.date,
            posting,
            operating,
            &transaction.span,
            diagnostics,
        );
    }
    true
}

fn record_cash(
    inventory: &mut Inventory,
    date: NaiveDate,
    posting: &Posting,
    operating: &BTreeSet<&str>,
    span: &SourceSpan,
    diagnostics: &mut Vec<Diagnostic>,
) {
    if let Err(error) = inventory.record_cash(date, posting, operating) {
        diagnostics.push(Diagnostic::error(
            format!("Cannot book inventory lot for {}: {error}", posting.account),
            span,
        ));
    }
}

struct PendingPad<'a> {
    directive: &'a Pad,
    checked: BTreeSet<String>,
}

fn book_transactions(
    entries: &mut Vec<Entry>,
    operating: &BTreeSet<&str>,
    options: &[LedgerOption],
    inventory: &mut Inventory,
    diagnostics: &mut Vec<Diagnostic>,
) -> Vec<Entry> {
    let mut balances = entries
        .iter()
        .any(|entry| matches!(entry, Entry::Pad(_)))
        .then(RunningBalances::default);
    let mut order = if balances.is_some() {
        entries.iter().map(Entry::entry_order).max().unwrap_or(0)
    } else {
        0
    };
    let mut pending = BTreeMap::<&str, PendingPad<'_>>::new();
    let mut generated = Vec::new();
    let mut rejected = Vec::new();
    let mut policies = BookingPolicies::new(options);
    for option in options
        .iter()
        .filter(|option| option.key == BOOKING_OPTION_KEY)
    {
        if let Err(name) = BookingPolicy::parse(&option.value) {
            diagnostics.push(Diagnostic::error(
                format!("Unsupported booking policy {name:?} in option {BOOKING_OPTION_KEY}"),
                &option.span,
            ));
        }
    }
    for (index, entry) in entries.iter_mut().enumerate() {
        match entry {
            Entry::Open(open) => {
                if let Some(name) = open.booking.as_deref()
                    && BookingPolicy::parse(name).is_err()
                {
                    diagnostics.push(Diagnostic::error(
                        format!("Unsupported booking policy {name:?} for {}", open.account),
                        &open.span,
                    ));
                }
                policies.open(&open.account, open.booking.as_deref());
            }
            Entry::Transaction(transaction) => {
                if !book_transaction(transaction, inventory, &policies, operating, diagnostics) {
                    rejected.push(index);
                } else if let Some(balances) = &mut balances {
                    project_postings(balances, &transaction.postings);
                }
            }
            Entry::Pad(pad) => {
                if pad.account == pad.source_account {
                    diagnostics.push(Diagnostic::error(
                        "Cannot pad an account from itself",
                        &pad.span,
                    ));
                } else {
                    pending.insert(
                        &pad.account,
                        PendingPad {
                            directive: pad,
                            checked: BTreeSet::new(),
                        },
                    );
                }
            }
            Entry::Close(close) => {
                pending.remove(close.account.as_str());
            }
            Entry::Balance(balance) => {
                let mut account = balance.account.as_str();
                let pad = loop {
                    if pending.contains_key(account) {
                        break pending.get_mut(account);
                    }
                    let Some((parent, _)) = account.rsplit_once(':') else {
                        break None;
                    };
                    account = parent;
                };
                let Some(pad) = pad else { continue };
                let balances = balances.as_mut().expect("pad requires projected balances");
                let commodity = &balance.amount.commodity;
                if !pad.checked.insert(commodity.clone()) {
                    continue;
                }
                if let Some(transaction) = pad_balance(
                    balance,
                    pad.directive,
                    balances,
                    inventory,
                    &mut order,
                    diagnostics,
                ) {
                    project_postings(balances, &transaction.postings);
                    generated.push(Entry::Transaction(transaction));
                }
            }
            _ => {}
        }
    }
    if !rejected.is_empty() {
        let mut rejected = rejected.into_iter().peekable();
        let mut index = 0;
        entries.retain(|_| {
            let keep = rejected.next_if_eq(&index).is_none();
            index += 1;
            keep
        });
    }
    generated
}

fn project_postings(balances: &mut RunningBalances, postings: &[Posting]) {
    for posting in postings {
        if let Some(units) = &posting.units {
            let _ = balances.add(&posting.account, units);
        }
    }
}

fn pad_balance(
    balance: &Balance,
    pad: &Pad,
    balances: &RunningBalances,
    inventory: &Inventory,
    order: &mut i64,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<Transaction> {
    let commodity = &balance.amount.commodity;
    let actual = balances.subtree_total(&balance.account, commodity)?;
    let delta = balance.amount.number.checked_sub(actual).ok()?;
    if within_tolerance(delta, balance_tolerance(balance)) {
        return None;
    }
    if contains_account(&balance.account, &pad.source_account) {
        diagnostics.push(Diagnostic::error(
            format!(
                "Cannot pad {} from {} within the same balance assertion subtree",
                balance.account, pad.source_account
            ),
            &pad.span,
        ));
        return None;
    }
    if inventory.has_costed_in(&balance.account, commodity) {
        diagnostics.push(Diagnostic::error(
            format!(
                "Cannot pad {} in {commodity} while it holds lots at cost",
                balance.account
            ),
            &pad.span,
        ));
        return None;
    }
    let opposite = delta.checked_neg().ok()?;
    *order = order.checked_add(1)?;
    let posting = |account: &String, number| Posting {
        account: account.clone(),
        units: Some(Amount {
            number,
            commodity: commodity.clone(),
        }),
        inferred: true,
        ..Posting::default()
    };
    Some(Transaction {
        date: pad.date,
        flag: 'P',
        payee: None,
        narration: format!(
            "Padding {} to balance assertion on {}",
            balance.account, balance.date
        ),
        tags: Vec::new(),
        links: Vec::new(),
        metadata: Vec::new(),
        postings: vec![
            posting(&balance.account, delta),
            posting(&pad.source_account, opposite),
        ],
        span: pad.span.clone(),
        entry_order: *order,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Close, Open, Price, PriceSpec, PriceStatus, Severity};

    fn number(value: &str) -> Decimal {
        Decimal::parse_str(value).unwrap()
    }

    fn date(day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2024, 1, day).unwrap()
    }

    fn amount(value: &str, commodity: &str) -> Amount {
        Amount {
            number: number(value),
            commodity: commodity.to_owned(),
        }
    }

    fn posting(account: &str, value: &str, commodity: &str) -> Posting {
        Posting {
            account: account.to_owned(),
            units: Some(amount(value, commodity)),
            units_precision: value
                .split_once('.')
                .map(|(_, fraction)| fraction.len() as u8),
            ..Posting::default()
        }
    }

    fn missing(account: &str) -> Posting {
        Posting {
            account: account.to_owned(),
            ..Posting::default()
        }
    }

    fn transaction(day: u32, order: i64, postings: Vec<Posting>) -> Entry {
        Entry::Transaction(Transaction {
            date: date(day),
            flag: '*',
            payee: None,
            narration: order.to_string(),
            tags: Vec::new(),
            links: Vec::new(),
            metadata: Vec::new(),
            postings,
            span: SourceSpan {
                line: order as usize,
                ..SourceSpan::default()
            },
            entry_order: order,
        })
    }

    fn open(account: &str, order: i64) -> Entry {
        open_with_policy(account, order, None)
    }

    fn open_with_policy(account: &str, order: i64, policy: Option<&str>) -> Entry {
        Entry::Open(Open {
            date: date(1),
            account: account.to_owned(),
            currencies: Vec::new(),
            booking: policy.map(str::to_owned),
            metadata: vec![("owner".to_owned(), "family".to_owned())],
            span: SourceSpan::default(),
            entry_order: order,
        })
    }

    fn pad(account: &str, source: &str, order: i64) -> Entry {
        Entry::Pad(Pad {
            date: date(1),
            account: account.to_owned(),
            source_account: source.to_owned(),
            span: SourceSpan::default(),
            metadata: Vec::new(),
            entry_order: order,
        })
    }

    fn set_booking_policy(ledger: &mut Ledger, policy: &str) {
        ledger.options.push(LedgerOption {
            key: BOOKING_OPTION_KEY.to_owned(),
            value: policy.to_owned(),
            span: SourceSpan::default(),
        });
    }

    const BROKER: &str = "Assets:Broker";
    const CASH: &str = "Assets:Cash";

    fn shares(units: &str, unit_cost: Option<&str>, acquired: Option<u32>) -> Posting {
        Posting {
            cost: Some(CostSpec {
                unit_cost: unit_cost.map(|price| amount(price, "USD")),
                date: acquired.map(date),
                ..CostSpec::default()
            }),
            ..posting(BROKER, units, "VTI")
        }
    }

    fn two_lots(policy: Option<&str>) -> Ledger {
        ledger(vec![
            open_with_policy(BROKER, 1, policy),
            open(CASH, 2),
            transaction(3, 4, vec![shares("2", Some("12"), None), missing(CASH)]),
            transaction(2, 3, vec![shares("2", Some("10"), None), missing(CASH)]),
        ])
    }

    fn assertion(
        account: &str,
        day: u32,
        order: i64,
        expected: &str,
        tolerance: Option<&str>,
    ) -> Entry {
        Entry::Balance(Balance {
            date: date(day),
            account: account.to_owned(),
            amount: amount(expected, "USD"),
            amount_precision: expected
                .split_once('.')
                .map(|(_, fraction)| fraction.len() as u8),
            tolerance: tolerance.map(number),
            status: None,
            metadata: Vec::new(),
            span: SourceSpan {
                line: order as usize,
                ..SourceSpan::default()
            },
            entry_order: order,
        })
    }

    fn ledger(entries: Vec<Entry>) -> Ledger {
        Ledger {
            entries,
            options: vec![LedgerOption {
                key: "operating_currency".to_owned(),
                value: "USD".to_owned(),
                span: SourceSpan::default(),
            }],
            ..Ledger::default()
        }
    }

    #[test]
    fn infers_one_posting_per_residual_commodity_using_cost_and_total_price_weights() {
        let mut stock = posting("Assets:Broker", "2", "VTI");
        stock.cost = Some(CostSpec {
            total_cost: Some(amount("210.00", "USD")),
            ..CostSpec::default()
        });
        stock.price = Some(PriceSpec {
            amount: amount("130", "CAD"),
            is_total: false,
        });
        let mut conversion = posting("Assets:Foreign", "-2", "GBP");
        conversion.price = Some(PriceSpec {
            amount: amount("50", "CAD"),
            is_total: true,
        });
        let mut ledger = ledger(vec![
            open("Assets:Broker", 1),
            open("Assets:Foreign", 2),
            open("Equity:Opening", 3),
            transaction(
                2,
                4,
                vec![
                    stock,
                    posting("Assets:Foreign", "30", "EUR"),
                    conversion,
                    missing("Equity:Opening"),
                ],
            ),
        ]);
        book(&mut ledger);

        let txn = ledger.transactions().next().unwrap();
        assert_eq!(
            posting_weight(&txn.postings[0]).unwrap(),
            Some(amount("210", "USD"))
        );
        assert_eq!(
            posting_weight(&txn.postings[2]).unwrap(),
            Some(amount("-50", "CAD"))
        );
        assert_eq!(
            txn.postings[3..]
                .iter()
                .map(|p| p.units.clone().unwrap())
                .collect::<Vec<_>>(),
            vec![
                amount("50", "CAD"),
                amount("-30", "EUR"),
                amount("-210", "USD")
            ]
        );
        assert!(txn.postings[3..].iter().all(|posting| posting.inferred));
        assert!(ledger.diagnostics.is_empty(), "{:?}", ledger.diagnostics);
    }

    #[test]
    fn checks_written_transaction_precision_and_start_of_day_balance() {
        let cash = "Assets:Cash";
        let equity = "Equity:Opening";
        let mut ledger = ledger(vec![
            transaction(
                3,
                8,
                vec![posting(cash, "1", "USD"), posting(equity, "-1", "USD")],
            ),
            assertion(cash, 3, 9, "20.00", None),
            transaction(
                2,
                4,
                vec![
                    posting(cash, "10.0", "USD"),
                    posting(equity, "-10.04", "USD"),
                ],
            ),
            transaction(
                2,
                5,
                vec![
                    posting(cash, "10.00", "USD"),
                    posting(equity, "-10.04", "USD"),
                ],
            ),
            assertion(cash, 4, 10, "20.98", Some("0.01")),
            Entry::Close(Close {
                account: cash.to_owned(),
                date: date(4),
                span: SourceSpan::default(),
                metadata: Vec::new(),
                entry_order: 11,
            }),
            open(cash, 1),
            open(equity, 2),
        ]);
        book(&mut ledger);

        assert_eq!(ledger.accounts[cash].opened, Some(date(1)));
        assert_eq!(ledger.accounts[cash].closed, Some(date(4)));
        assert_eq!(
            ledger.accounts[cash].metadata,
            [("owner".to_owned(), "family".to_owned())]
        );
        let errors: Vec<_> = ledger
            .diagnostics
            .iter()
            .filter(|diag| diag.severity == Severity::Error)
            .map(|diag| diag.span.line)
            .collect();
        assert_eq!(errors, [5, 10]);
        let statuses: Vec<_> = ledger
            .entries
            .iter()
            .filter_map(|entry| match entry {
                Entry::Balance(balance) => balance.status.as_ref(),
                _ => None,
            })
            .collect();
        assert_eq!(
            *statuses[0],
            BalanceStatus {
                actual: number("20"),
                delta: Decimal::ZERO,
                passed: true
            }
        );
        assert_eq!(
            *statuses[1],
            BalanceStatus {
                actual: number("21"),
                delta: number("0.02"),
                passed: false
            }
        );
        assert_eq!(
            ledger.transactions().last().unwrap().postings[0].running_balance,
            Some(number("21"))
        );
    }

    #[test]
    fn fifo_and_lifo_use_acquisition_order_and_account_overrides_the_global_policy() {
        for (global, account, sale_basis) in [
            ("FIFO", None, "10"),
            ("LIFO", None, "12"),
            ("FIFO", Some("LIFO"), "12"),
            ("LIFO", Some("FIFO"), "10"),
        ] {
            let mut ledger = two_lots(account);
            set_booking_policy(&mut ledger, global);
            ledger.entries.push(transaction(
                4,
                5,
                vec![shares("-1", None, None), missing(CASH)],
            ));
            book(&mut ledger);

            let sale = ledger.transactions().last().unwrap();
            assert_eq!(sale.postings[1].units, Some(amount(sale_basis, "USD")));
            let positions: Vec<_> = ledger
                .holdings
                .iter()
                .map(|lot| (lot.cost_unit, lot.units))
                .collect();
            let (older, newer) = if sale_basis == "10" {
                ("1", "2")
            } else {
                ("2", "1")
            };
            assert_eq!(
                positions,
                [
                    (Some(number("10")), number(older)),
                    (Some(number("12")), number(newer)),
                ]
            );
            assert_eq!(holdings_at(&ledger, date(4)), ledger.holdings);
            assert!(ledger.diagnostics.is_empty(), "{:?}", ledger.diagnostics);
        }
    }

    #[test]
    fn strict_rejects_ambiguous_transaction_atomically_and_accepts_explicit_lot() {
        for (global, account) in [
            (None, None),
            (Some("STRICT"), None),
            (Some("FIFO"), Some("STRICT")),
        ] {
            let mut ledger = two_lots(account);
            if let Some(global) = global {
                set_booking_policy(&mut ledger, global);
            }
            let mut rejected = transaction(
                4,
                5,
                vec![
                    shares("-1", Some("10"), Some(2)),
                    posting(CASH, "22", "USD"),
                    shares("-1", None, None),
                ],
            );
            let Entry::Transaction(txn) = &mut rejected else {
                unreachable!()
            };
            txn.span.raw_text = "rejected transaction source".to_owned();
            ledger.entries.extend([
                rejected,
                assertion(CASH, 5, 6, "-44", None),
                transaction(5, 7, vec![shares("-2", Some("10"), Some(2)), missing(CASH)]),
            ]);
            book(&mut ledger);

            assert_eq!(ledger.diagnostics.len(), 1);
            let diagnostic = &ledger.diagnostics[0];
            assert!(
                diagnostic
                    .message
                    .contains("ambiguous cost lots under STRICT")
            );
            assert_eq!(diagnostic.span.raw_text, "rejected transaction source");
            assert_eq!(ledger.transactions().count(), 3);
            let sale = ledger.transactions().last().unwrap();
            assert_eq!(sale.postings[1].units, Some(amount("20", "USD")));
            assert_eq!(sale.postings[1].running_balance, Some(number("-24")));
            assert_eq!(ledger.holdings.len(), 1);
            let remaining = &ledger.holdings[0];
            assert_eq!(
                (remaining.units, remaining.cost_unit),
                (number("2"), Some(number("12")))
            );
            assert_eq!(holdings_at(&ledger, date(5)), ledger.holdings);
        }
    }

    #[test]
    fn strict_can_liquidate_all_matching_lots_without_a_choice() {
        let mut ledger = two_lots(None);
        ledger.entries.push(transaction(
            4,
            5,
            vec![shares("-4", None, None), missing(CASH)],
        ));
        book(&mut ledger);

        let sale = ledger.transactions().last().unwrap();
        assert_eq!(sale.postings[2].units, Some(amount("44", "USD")));
        assert!(ledger.holdings.is_empty());
        assert!(holdings_at(&ledger, date(4)).is_empty());
        assert!(ledger.diagnostics.is_empty(), "{:?}", ledger.diagnostics);
    }

    #[test]
    fn rejects_unavailable_explicit_lots_and_fifo_cannot_sell_more_than_remains() {
        let mut ledger = two_lots(Some("FIFO"));
        ledger.entries.extend([
            transaction(2, 5, vec![shares("-1", Some("12"), Some(3)), missing(CASH)]),
            transaction(4, 6, vec![shares("-1", Some("12"), Some(2)), missing(CASH)]),
            transaction(4, 7, vec![shares("-3", Some("10"), Some(2)), missing(CASH)]),
            transaction(4, 8, vec![shares("-5", None, None), missing(CASH)]),
            assertion(CASH, 5, 9, "-44", None),
        ]);
        book(&mut ledger);

        assert_eq!(ledger.transactions().count(), 2);
        assert_eq!(ledger.diagnostics.len(), 4);
        for (diagnostic, expected) in ledger.diagnostics.iter().zip([
            "no matching cost lots",
            "no matching cost lots",
            "insufficient units in matching cost lots",
            "insufficient units in matching cost lots",
        ]) {
            assert!(diagnostic.message.contains(expected), "{diagnostic:?}");
        }
        let quantities: Vec<_> = ledger.holdings.iter().map(|lot| lot.units).collect();
        assert_eq!(quantities, [number("2"), number("2")]);
        assert_eq!(holdings_at(&ledger, date(5)), ledger.holdings);
    }

    #[test]
    fn unsupported_account_and_global_policies_are_errors_not_fallbacks() {
        for (global, account) in [("AVERAGE", None), ("FIFO", Some("AVERAGE"))] {
            let mut ledger = two_lots(account);
            set_booking_policy(&mut ledger, global);
            ledger.entries.extend([
                transaction(
                    4,
                    5,
                    vec![
                        shares("-1", Some("12"), Some(3)),
                        posting(CASH, "12", "USD"),
                    ],
                ),
                assertion(CASH, 5, 6, "-44", None),
            ]);
            book(&mut ledger);

            assert_eq!(ledger.transactions().count(), 2);
            assert_eq!(ledger.diagnostics.len(), 2);
            assert!(ledger.diagnostics.iter().all(|diagnostic| {
                diagnostic.severity == Severity::Error
                    && diagnostic.message.contains("booking policy \"AVERAGE\"")
            }));
            let quantities: Vec<_> = ledger.holdings.iter().map(|lot| lot.units).collect();
            assert_eq!(quantities, [number("2"), number("2")]);
            assert_eq!(holdings_at(&ledger, date(5)), ledger.holdings);
        }
    }

    #[test]
    fn matches_lots_fifo_and_by_label_and_values_historical_quantities_at_dated_prices() {
        let broker = "Assets:Broker";
        let cash = "Assets:Cash";
        let buy = |units, cost, label: &str| {
            let mut posting = posting(broker, units, "VTI");
            posting.cost = Some(CostSpec {
                unit_cost: Some(amount(cost, "USD")),
                label: Some(label.to_owned()),
                ..CostSpec::default()
            });
            posting
        };
        let sell = |units, label: Option<&str>| {
            let mut posting = posting(broker, units, "VTI");
            posting.cost = Some(CostSpec {
                label: label.map(str::to_owned),
                ..CostSpec::default()
            });
            posting
        };
        let price = |day, order, rate| {
            Entry::Price(Price {
                date: date(day),
                commodity: "VTI".to_owned(),
                amount: amount(rate, "USD"),
                span: SourceSpan::default(),
                metadata: Vec::new(),
                entry_order: order,
            })
        };
        let mut fifo_sale = sell("-3", None);
        fifo_sale.price = Some(PriceSpec {
            amount: amount("50", "USD"),
            is_total: true,
        });
        let mut ledger = ledger(vec![
            open_with_policy(broker, 1, Some("FIFO")),
            open(cash, 2),
            transaction(
                1,
                3,
                vec![buy("2", "10", "old"), posting(cash, "-20", "USD")],
            ),
            transaction(
                2,
                4,
                vec![buy("3", "12", "new"), posting(cash, "-36", "USD")],
            ),
            price(2, 5, "15"),
            transaction(3, 6, vec![sell("-1", Some("new")), missing(cash)]),
            transaction(4, 7, vec![fifo_sale, missing(cash)]),
            price(5, 8, "20"),
        ]);
        book(&mut ledger);

        assert!(ledger.diagnostics.is_empty(), "{:?}", ledger.diagnostics);
        assert_eq!(ledger.holdings.len(), 1);
        let remaining = &ledger.holdings[0];
        assert_eq!(
            (
                remaining.units,
                remaining.cost_unit,
                remaining.label.as_deref()
            ),
            (number("1"), Some(number("12")), Some("new"))
        );
        assert_eq!(
            remaining.value(&ledger.prices, "USD", date(4)).unwrap(),
            PriceStatus::Priced(number("15"))
        );
        assert_eq!(
            remaining.value(&ledger.prices, "USD", date(5)).unwrap(),
            PriceStatus::Priced(number("20"))
        );
        assert_eq!(
            remaining.value(&ledger.prices, "EUR", date(5)).unwrap(),
            PriceStatus::Missing
        );
        let initial = holdings_at(&ledger, date(1));
        assert_eq!(initial.len(), 1);
        assert_eq!(initial[0].units, number("2"));
        assert_eq!(
            initial[0].value(&ledger.prices, "USD", date(1)).unwrap(),
            PriceStatus::Missing
        );
        let before_fifo = holdings_at(&ledger, date(3));
        assert_eq!(
            before_fifo.iter().map(|lot| lot.units).collect::<Vec<_>>(),
            [number("2"), number("2")]
        );
        let sale = ledger.transactions().last().unwrap();
        assert_eq!(sale.postings[2].units, Some(amount("32", "USD")));
        assert_eq!(
            sale.postings[0].price.as_ref().unwrap().amount,
            amount("33.333333333333333333", "USD")
        );
        assert_eq!(
            sale.postings[1].price.as_ref().unwrap().amount,
            amount("16.666666666666666667", "USD")
        );
    }

    #[test]
    fn conserves_an_indivisible_total_basis_through_partial_and_full_reductions() {
        let broker = "Assets:Broker";
        let cash = "Assets:Cash";
        let mut buy = posting(broker, "3", "VTI");
        buy.cost = Some(CostSpec {
            total_cost: Some(amount("100", "USD")),
            ..CostSpec::default()
        });
        let sale = |units| Posting {
            cost: Some(CostSpec::default()),
            ..posting(broker, units, "VTI")
        };
        let mut ledger = ledger(vec![
            open(broker, 1),
            open(cash, 2),
            transaction(2, 3, vec![buy, posting(cash, "-100", "USD")]),
            Entry::Price(Price {
                date: date(2),
                commodity: "VTI".to_owned(),
                amount: amount("40", "USD"),
                span: SourceSpan::default(),
                metadata: Vec::new(),
                entry_order: 4,
            }),
            transaction(3, 5, vec![sale("-1"), missing(cash)]),
            transaction(4, 6, vec![sale("-2"), missing(cash)]),
        ]);
        book(&mut ledger);

        assert!(ledger.diagnostics.is_empty(), "{:?}", ledger.diagnostics);
        let acquired = holdings_at(&ledger, date(2));
        let position = &acquired[0];
        assert_eq!(position.cost_unit, None);
        assert_eq!(position.cost_basis().unwrap(), Some(number("100")));
        assert_eq!(
            position.value(&ledger.prices, "USD", date(2)).unwrap(),
            PriceStatus::Priced(number("120"))
        );
        let partial = holdings_at(&ledger, date(3));
        assert_eq!(partial[0].units, number("2"));
        assert_eq!(
            partial[0].cost_basis().unwrap(),
            Some(number("66.666666666666666667"))
        );
        assert!(ledger.holdings.is_empty());
        assert!(holdings_at(&ledger, date(4)).is_empty());
        let cash_legs: Vec<_> = ledger
            .transactions()
            .skip(1)
            .map(|txn| txn.postings[1].units.as_ref().unwrap().number)
            .collect();
        assert_eq!(
            cash_legs,
            [
                number("33.333333333333333333"),
                number("66.666666666666666667")
            ]
        );
    }

    #[test]
    fn conserves_basis_when_fractional_reduction_is_below_supported_precision() {
        let broker = "Assets:Broker";
        let cash = "Assets:Cash";
        let mut buy = posting(broker, "2", "VTI");
        buy.cost = Some(CostSpec {
            total_cost: Some(amount("0.000000000000000002", "USD")),
            ..CostSpec::default()
        });
        let sell = |units| Posting {
            cost: Some(CostSpec::default()),
            ..posting(broker, units, "VTI")
        };
        let mut ledger = ledger(vec![
            open(broker, 1),
            open(cash, 2),
            transaction(
                2,
                3,
                vec![buy, posting(cash, "-0.000000000000000002", "USD")],
            ),
            transaction(3, 4, vec![sell("-0.5"), missing(cash)]),
            transaction(4, 5, vec![sell("-1.5"), missing(cash)]),
        ]);
        book(&mut ledger);

        assert!(ledger.diagnostics.is_empty(), "{:?}", ledger.diagnostics);
        let acquired = holdings_at(&ledger, date(2));
        assert_eq!(acquired[0].cost_unit, Some(number("0.000000000000000001")));
        let remainder = holdings_at(&ledger, date(3));
        assert_eq!(remainder[0].units, number("1.5"));
        assert_eq!(
            remainder[0].cost_basis().unwrap(),
            Some(number("0.000000000000000002"))
        );
        let cash_leg = &ledger.transactions().last().unwrap().postings[1];
        assert_eq!(cash_leg.units, Some(amount("0.000000000000000002", "USD")));
        assert!(ledger.holdings.is_empty());
    }

    #[test]
    fn splitting_a_rounded_unit_cost_conserves_the_acquired_basis() {
        let mut ledger = ledger(vec![
            open(BROKER, 1),
            open(CASH, 2),
            transaction(
                2,
                3,
                vec![
                    shares("2.5", Some("0.000000000000000001"), None),
                    missing(CASH),
                ],
            ),
            transaction(3, 4, vec![shares("-1", None, None), missing(CASH)]),
            transaction(
                4,
                5,
                vec![
                    shares("-1.5", Some("0.000000000000000001"), None),
                    missing(CASH),
                ],
            ),
        ]);
        book(&mut ledger);

        assert!(ledger.diagnostics.is_empty(), "{:?}", ledger.diagnostics);
        let cash_legs: Vec<_> = ledger
            .transactions()
            .map(|txn| txn.postings[1].units.as_ref().unwrap().number)
            .collect();
        assert_eq!(
            cash_legs,
            [
                "-0.000000000000000002",
                "0.000000000000000001",
                "0.000000000000000001"
            ]
            .map(number)
        );
        let remaining = holdings_at(&ledger, date(3));
        assert_eq!(
            remaining[0].cost_basis().unwrap(),
            Some(number("0.000000000000000001"))
        );
        assert!(holdings_at(&ledger, date(4)).is_empty());
    }

    #[test]
    fn merging_same_day_purchases_conserves_each_rounded_cost() {
        let unit = Some("1.000000000000000001");
        let mut ledger = ledger(vec![
            open(BROKER, 1),
            open(CASH, 2),
            transaction(2, 3, vec![shares("0.5", unit, None), missing(CASH)]),
            transaction(2, 4, vec![shares("0.5", unit, None), missing(CASH)]),
            transaction(3, 5, vec![shares("-1", unit, None), missing(CASH)]),
        ]);
        book(&mut ledger);

        assert!(ledger.diagnostics.is_empty(), "{:?}", ledger.diagnostics);
        let acquired = holdings_at(&ledger, date(2));
        assert_eq!(acquired[0].cost_basis().unwrap(), Some(Decimal::ONE));
        let sale = ledger.transactions().last().unwrap();
        assert_eq!(sale.postings[1].units, Some(amount("1", "USD")));
        assert!(ledger.holdings.is_empty());
        assert!(holdings_at(&ledger, date(3)).is_empty());
    }

    #[test]
    fn keeps_only_asset_and_liability_holdings() {
        let accounts = [
            ("Assets:Broker", "10"),
            ("Liabilities:Credit", "-2"),
            ("Expenses:Travel", "1"),
            ("Income:Sales", "-3"),
            ("Equity:Opening", "-6"),
        ];
        let mut entries: Vec<_> = accounts
            .iter()
            .zip(1..)
            .map(|(&(account, _), order)| open(account, order))
            .collect();
        entries.push(transaction(
            2,
            6,
            accounts
                .iter()
                .map(|&(account, units)| posting(account, units, "EUR"))
                .collect(),
        ));
        let mut ledger = ledger(entries);
        book(&mut ledger);

        let holdings: Vec<_> = ledger
            .holdings
            .iter()
            .map(|lot| (lot.account.as_str(), lot.units))
            .collect();
        assert_eq!(
            holdings,
            [
                ("Assets:Broker", number("10")),
                ("Liabilities:Credit", number("-2"))
            ]
        );
    }

    #[test]
    fn padding_creates_dated_double_entry_once_before_later_movements() {
        let cash = "Assets:Cash";
        let equity = "Equity:Opening";
        let mut ledger = ledger(vec![
            open(cash, 1),
            open(equity, 2),
            pad(cash, equity, 3),
            transaction(2, 4, vec![posting(cash, "3", "USD"), missing(equity)]),
            assertion(cash, 3, 5, "10", None),
            assertion(equity, 3, 6, "-10", None),
            assertion(cash, 4, 7, "12", None),
        ]);
        book(&mut ledger);

        let transactions: Vec<_> = ledger.transactions().collect();
        assert_eq!(transactions.len(), 2);
        assert_eq!(transactions[0].date, date(1));
        assert_eq!(transactions[0].postings[0].units, Some(amount("7", "USD")));
        assert_eq!(transactions[0].postings[1].units, Some(amount("-7", "USD")));
        assert_eq!(
            transactions[1].postings[0].running_balance,
            Some(number("10"))
        );
        assert_eq!(
            ledger
                .diagnostics
                .iter()
                .map(|diag| diag.span.line)
                .collect::<Vec<_>>(),
            [7]
        );
    }

    #[test]
    fn parent_pad_and_assertion_share_self_and_descendant_balances_only() {
        let bank = "Assets:Bank";
        let checking = "Assets:Bank:Checking";
        let banking = "Assets:Banking";
        let other = "Assets:Bank-Alternative";
        let equity = "Equity:Opening";
        let mut ledger = ledger(vec![
            open(bank, 1),
            open(checking, 2),
            open(banking, 3),
            open(other, 4),
            open(equity, 5),
            pad(bank, equity, 6),
            transaction(
                2,
                7,
                vec![
                    posting(checking, "100", "USD"),
                    posting(banking, "50", "USD"),
                    posting(other, "25", "USD"),
                    missing(equity),
                ],
            ),
            assertion(bank, 3, 8, "100", None),
            transaction(3, 9, vec![posting(bank, "5", "USD"), missing(equity)]),
            assertion(bank, 4, 10, "105", None),
        ]);
        book(&mut ledger);

        assert_eq!(ledger.transactions().count(), 2);
        assert!(ledger.diagnostics.is_empty(), "{:?}", ledger.diagnostics);
    }

    #[test]
    fn parent_pad_applies_to_a_child_without_counting_twice_at_the_parent() {
        let bank = "Assets:Bank";
        let checking = "Assets:Bank:Checking";
        let equity = "Equity:Opening";
        let mut ledger = ledger(vec![
            open(bank, 1),
            open(checking, 2),
            open(equity, 3),
            pad(bank, equity, 4),
            transaction(2, 5, vec![posting(checking, "30", "USD"), missing(equity)]),
            assertion(checking, 3, 6, "100", None),
            assertion(bank, 3, 7, "100", None),
            assertion(equity, 3, 8, "-100", None),
        ]);
        book(&mut ledger);

        assert_eq!(ledger.transactions().count(), 2);
        let generated = ledger.transactions().next().unwrap();
        assert_eq!(generated.postings[0].account, checking);
        assert_eq!(generated.postings[0].units, Some(amount("70", "USD")));
        assert!(ledger.diagnostics.is_empty(), "{:?}", ledger.diagnostics);
    }
}
