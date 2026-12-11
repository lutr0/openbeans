use std::{collections::BTreeMap, path::PathBuf, time::SystemTime};

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use crate::{Decimal, DecimalError};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum AccountType {
    Assets,
    Liabilities,
    Equity,
    Income,
    Expenses,
}

impl AccountType {
    pub const ALL: [Self; 5] = [
        Self::Assets,
        Self::Liabilities,
        Self::Equity,
        Self::Income,
        Self::Expenses,
    ];

    pub fn from_account(account: &str) -> Option<Self> {
        let root = account.split(':').next()?;
        Self::ALL.into_iter().find(|kind| kind.as_str() == root)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Assets => "Assets",
            Self::Liabilities => "Liabilities",
            Self::Equity => "Equity",
            Self::Income => "Income",
            Self::Expenses => "Expenses",
        }
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceSpan {
    pub file: PathBuf,
    pub line: usize,
    pub end_line: usize,
    pub raw_text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Amount {
    pub number: Decimal,
    pub commodity: String,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CostSpec {
    pub unit_cost: Option<Amount>,
    pub total_cost: Option<Amount>,
    pub date: Option<NaiveDate>,
    pub label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PriceSpec {
    pub amount: Amount,
    pub is_total: bool,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Posting {
    pub account: String,
    pub units: Option<Amount>,
    pub cost: Option<CostSpec>,
    pub price: Option<PriceSpec>,
    pub flag: Option<char>,
    pub metadata: Vec<(String, String)>,
    pub inferred: bool,
    pub running_balance: Option<Decimal>,
    /// Precision in the source, including trailing zeros used to infer tolerance.
    pub units_precision: Option<u8>,
}

macro_rules! directives {
    ($($name:ident as $count:ident { $($field:ident: $ty:ty),* $(,)? })*) => {
        $(
            #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
            pub struct $name {
                pub date: NaiveDate,
                pub span: SourceSpan,
                pub entry_order: i64,
                pub metadata: Vec<(String, String)>,
                $(pub $field: $ty,)*
            }
        )*

        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        pub enum EntryKind { $($name,)* }

        #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
        pub enum Entry { $($name($name),)* }

        impl Entry {
            pub const fn kind(&self) -> EntryKind {
                match self { $(Self::$name(_) => EntryKind::$name,)* }
            }

            pub const fn date(&self) -> NaiveDate {
                match self { $(Self::$name(entry) => entry.date,)* }
            }

            pub const fn span(&self) -> &SourceSpan {
                match self { $(Self::$name(entry) => &entry.span,)* }
            }

            pub const fn entry_order(&self) -> i64 {
                match self { $(Self::$name(entry) => entry.entry_order,)* }
            }

            pub fn metadata(&self) -> &[(String, String)] {
                match self { $(Self::$name(entry) => &entry.metadata,)* }
            }
        }

        #[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
        pub struct EntryCounts {
            $(pub $count: usize,)*
            pub total: usize,
        }

        impl EntryCounts {
            pub fn from_entries(entries: &[Entry]) -> Self {
                let mut counts = Self::default();
                for entry in entries { counts.record(entry.kind()); }
                counts
            }

            pub fn record(&mut self, kind: EntryKind) {
                match kind { $(EntryKind::$name => self.$count += 1,)* }
                self.total += 1;
            }

            pub const fn get(&self, kind: EntryKind) -> usize {
                match kind { $(EntryKind::$name => self.$count,)* }
            }
        }
    };
}

directives! {
    Balance as balance {
        account: String, amount: Amount, amount_precision: Option<u8>, tolerance: Option<Decimal>, status: Option<BalanceStatus>,
    }
    Close as close { account: String }
    Commodity as commodity { commodity: String }
    Custom as custom { custom_type: String, values: Vec<String> }
    Document as document { account: String, filename: String, tags: Vec<String>, links: Vec<String> }
    Event as event { event_type: String, description: String }
    Note as note { account: String, comment: String, tags: Vec<String>, links: Vec<String> }
    Open as open { account: String, currencies: Vec<String>, booking: Option<String> }
    Pad as pad { account: String, source_account: String }
    Price as price { commodity: String, amount: Amount }
    Query as query { name: String, query_string: String }
    Transaction as transaction {
        flag: char, payee: Option<String>, narration: String, tags: Vec<String>, links: Vec<String>, postings: Vec<Posting>,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BalanceStatus {
    pub actual: Decimal,
    /// Actual minus expected.
    pub delta: Decimal,
    pub passed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LedgerOption {
    pub key: String,
    pub value: String,
    pub span: SourceSpan,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plugin {
    pub name: String,
    pub config: Option<String>,
    pub span: SourceSpan,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Severity {
    Warning,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostic {
    pub severity: Severity,
    pub message: String,
    pub span: SourceSpan,
}

impl Diagnostic {
    pub fn error(message: impl Into<String>, span: &SourceSpan) -> Self {
        Self {
            severity: Severity::Error,
            message: message.into(),
            span: span.clone(),
        }
    }

    pub fn warning(message: impl Into<String>, span: &SourceSpan) -> Self {
        Self {
            severity: Severity::Warning,
            message: message.into(),
            span: span.clone(),
        }
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    pub account_type: Option<AccountType>,
    pub opened: Option<NaiveDate>,
    pub closed: Option<NaiveDate>,
    pub currencies: Vec<String>,
    pub booking: Option<String>,
    pub metadata: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HoldingLot {
    pub account: String,
    pub commodity: String,
    pub units: Decimal,
    pub cost_unit: Option<Decimal>,
    /// Overrides the unit cost for basis calculations when rounded allocations require it,
    /// or gives the basis for the absolute remaining units in a total-only lot.
    pub cost_total: Option<Decimal>,
    pub cost_currency: Option<String>,
    pub acq_date: NaiveDate,
    pub label: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PriceStatus {
    Priced(Decimal),
    Missing,
}

impl HoldingLot {
    /// Returns the signed cost basis in `cost_currency`, if the lot is costed.
    pub fn cost_basis(&self) -> Result<Option<Decimal>, DecimalError> {
        if let Some(total) = self.cost_total {
            return if self.units < Decimal::ZERO {
                total.checked_neg().map(Some)
            } else {
                Ok(Some(total))
            };
        }
        self.cost_unit
            .map(|unit| self.units.mul_rounded_to_max_scale(unit))
            .transpose()
    }

    pub fn value(
        &self,
        prices: &PriceMap,
        quote: &str,
        date: NaiveDate,
    ) -> Result<PriceStatus, DecimalError> {
        match prices.get(&self.commodity, quote, date) {
            Some(rate) => Ok(PriceStatus::Priced(
                self.units.mul_rounded_to_max_scale(rate)?,
            )),
            None => Ok(PriceStatus::Missing),
        }
    }
}

type QuoteHistory = BTreeMap<String, BTreeMap<NaiveDate, Decimal>>;

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PriceMap(BTreeMap<String, QuoteHistory>);

impl PriceMap {
    pub fn insert(&mut self, date: NaiveDate, commodity: String, amount: Amount) {
        self.0
            .entry(commodity)
            .or_default()
            .entry(amount.commodity)
            .or_default()
            .insert(date, amount.number);
    }

    pub fn series(&self, commodity: &str, quote: &str) -> Option<&BTreeMap<NaiveDate, Decimal>> {
        self.0.get(commodity)?.get(quote)
    }

    pub fn get(&self, commodity: &str, quote: &str, date: NaiveDate) -> Option<Decimal> {
        if commodity == quote {
            return Some(Decimal::ONE);
        }
        self.series(commodity, quote)?
            .range(..=date)
            .next_back()
            .map(|(_, rate)| *rate)
    }

    pub fn latest(&self, commodity: &str, quote: &str) -> Option<(NaiveDate, Decimal)> {
        self.series(commodity, quote)?
            .last_key_value()
            .map(|(&date, &rate)| (date, rate))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceFile {
    pub path: PathBuf,
    pub sha256: [u8; 32],
    pub modified: Option<SystemTime>,
    pub len: u64,
    /// Physical lines in the parsed source, including a final unterminated line.
    pub lines: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IncludePattern {
    pub pattern: String,
    pub paths: Vec<PathBuf>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LedgerMetrics {
    pub parse_us: u64,
    pub book_us: u64,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ledger {
    pub entries: Vec<Entry>,
    pub options: Vec<LedgerOption>,
    pub plugins: Vec<Plugin>,
    pub accounts: BTreeMap<String, Account>,
    pub prices: PriceMap,
    pub holdings: Vec<HoldingLot>,
    pub diagnostics: Vec<Diagnostic>,
    pub counts: EntryCounts,
    pub manifest: Vec<SourceFile>,
    pub include_patterns: Vec<IncludePattern>,
    pub metrics: LedgerMetrics,
}

impl Ledger {
    pub fn transactions(&self) -> impl Iterator<Item = &Transaction> {
        self.entries.iter().filter_map(|entry| match entry {
            Entry::Transaction(transaction) => Some(transaction),
            _ => None,
        })
    }

    pub fn operating_currencies(&self) -> impl Iterator<Item = &str> {
        self.options
            .iter()
            .filter(|option| option.key == "operating_currency")
            .map(|option| option.value.as_str())
    }
}
