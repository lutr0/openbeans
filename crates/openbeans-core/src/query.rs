//! Native BQL queries over booked entries, with an opt-in external engine.

use std::{
    borrow::Cow, cmp::Ordering, collections::BTreeMap, error::Error, fmt, path::Path,
    process::Command, time::Instant,
};

use chrono::{Datelike, NaiveDate};
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};

use crate::{Amount, Decimal, DecimalError, HoldingLot, Ledger, Posting, Transaction};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum QueryEngine {
    Builtin,
    BeanQuery,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum QueryType {
    Null,
    Boolean,
    Integer,
    Number,
    Text,
    Date,
    Amount,
    Inventory,
    TextSet,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct QueryColumn {
    pub name: String,
    pub data_type: QueryType,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum QueryValue {
    Null,
    Boolean(bool),
    Integer(i64),
    Number(Decimal),
    Text(String),
    Date(NaiveDate),
    Amount(Amount),
    Inventory(BTreeMap<String, Decimal>),
    TextSet(Vec<String>),
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct QueryResult {
    pub columns: Vec<QueryColumn>,
    pub rows: Vec<Vec<QueryValue>>,
    pub elapsed_us: u64,
    pub engine: QueryEngine,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct QueryOptions<'a> {
    /// Invoke an external engine only if the built-in engine cannot parse or plan the query.
    pub bean_query: Option<BeanQueryFallback<'a>>,
}

#[derive(Clone, Copy, Debug)]
pub struct BeanQueryFallback<'a> {
    /// Entry-point ledger to load, including its normal include and plugin behavior.
    pub source_path: &'a Path,
    /// Defaults to `bean-query` on PATH. Only configure a trusted executable and ledger.
    pub executable: Option<&'a Path>,
}

#[derive(Debug)]
pub enum QueryError {
    Invalid(String),
    Unsupported(String),
    Arithmetic(DecimalError),
    External(String),
}

impl fmt::Display for QueryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(message) => write!(f, "invalid query: {message}"),
            Self::Unsupported(message) => write!(f, "unsupported query: {message}"),
            Self::Arithmetic(error) => write!(f, "query arithmetic: {error}"),
            Self::External(message) => write!(f, "bean-query: {message}"),
        }
    }
}

impl Error for QueryError {}

impl From<DecimalError> for QueryError {
    fn from(error: DecimalError) -> Self {
        Self::Arithmetic(error)
    }
}

pub fn run_query(ledger: &Ledger, query: &str) -> Result<QueryResult, QueryError> {
    run_query_with_options(ledger, query, QueryOptions::default())
}

pub fn run_query_with_options(
    ledger: &Ledger,
    query: &str,
    options: QueryOptions<'_>,
) -> Result<QueryResult, QueryError> {
    let start = Instant::now();
    let mut result = match Parser::new(query).and_then(Parser::parse) {
        Ok(plan) => plan.execute(ledger)?,
        Err(error) => match options.bean_query {
            Some(fallback) if is_query_statement(query) => external_query(fallback, query)?,
            _ => return Err(error),
        },
    };
    result.elapsed_us = u64::try_from(start.elapsed().as_micros()).unwrap_or(u64::MAX);
    Ok(result)
}

fn is_query_statement(query: &str) -> bool {
    let command = query
        .trim_start()
        .split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_')
        .next();
    command.is_some_and(|command| {
        ["select", "balances", "journal"]
            .iter()
            .any(|keyword| command.eq_ignore_ascii_case(keyword))
    })
}

fn external_query(fallback: BeanQueryFallback<'_>, query: &str) -> Result<QueryResult, QueryError> {
    let executable = fallback
        .executable
        .unwrap_or_else(|| Path::new("bean-query"));
    // Pass a filesystem path, not a URI interpreted by the external engine.
    let source = std::path::absolute(fallback.source_path).map_err(|error| {
        QueryError::External(format!("{}: {error}", fallback.source_path.display()))
    })?;
    let output = Command::new(executable)
        .env("BEANQUERY_INIT", "")
        .args(["--format", "csv", "--"])
        .arg(source)
        .arg(query)
        .output()
        .map_err(|error| QueryError::External(format!("{}: {error}", executable.display())))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(QueryError::External(format!(
            "{}: {}",
            output.status,
            stderr.trim()
        )));
    }
    read_external_csv(&output.stdout)
}

fn read_external_csv(bytes: &[u8]) -> Result<QueryResult, QueryError> {
    // CSV has no type information. In particular an account name or narration can look numeric.
    let mut reader = csv::Reader::from_reader(bytes);
    let error = |error: csv::Error| QueryError::External(format!("invalid CSV output: {error}"));
    let columns = reader
        .headers()
        .map_err(error)?
        .iter()
        .map(|name| QueryColumn {
            name: name.to_owned(),
            data_type: QueryType::Text,
        })
        .collect();
    let mut rows = Vec::new();
    let mut record = csv::StringRecord::new();
    while reader.read_record(&mut record).map_err(error)? {
        rows.push(
            record
                .iter()
                .map(|text| QueryValue::Text(text.to_owned()))
                .collect(),
        );
    }
    Ok(QueryResult {
        columns,
        rows,
        elapsed_us: 0,
        engine: QueryEngine::BeanQuery,
    })
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Value<'a> {
    Null,
    Boolean(bool),
    Integer(i64),
    Number(Decimal),
    Text(Cow<'a, str>),
    Date(NaiveDate),
    Amount(&'a str, Decimal),
    Inventory(BTreeMap<&'a str, Decimal>),
    TextSet(&'a [String]),
}

impl Value<'_> {
    fn into_public(self) -> QueryValue {
        match self {
            Self::Null => QueryValue::Null,
            Self::Boolean(value) => QueryValue::Boolean(value),
            Self::Integer(value) => QueryValue::Integer(value),
            Self::Number(value) => QueryValue::Number(value),
            Self::Text(value) => QueryValue::Text(value.into_owned()),
            Self::Date(value) => QueryValue::Date(value),
            Self::Amount(commodity, number) => QueryValue::Amount(Amount {
                number,
                commodity: commodity.to_owned(),
            }),
            Self::Inventory(values) => QueryValue::Inventory(
                values
                    .into_iter()
                    .map(|(commodity, number)| (commodity.to_owned(), number))
                    .collect(),
            ),
            Self::TextSet(values) => QueryValue::TextSet(values.to_vec()),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Source {
    Postings,
    Transactions,
    Holdings,
}

#[derive(Clone, Copy)]
enum Row<'a> {
    Transaction(&'a Transaction, Option<&'a Posting>),
    Holding(&'a HoldingLot),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Field {
    Date,
    Account,
    Payee,
    Narration,
    Flag,
    PostingFlag,
    Tag,
    Link,
    Position,
    Units,
    Cost,
    Currency,
    Number,
    Balance,
    Inferred,
}

impl Field {
    fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "date" => Self::Date,
            "account" => Self::Account,
            "payee" => Self::Payee,
            "narration" => Self::Narration,
            "flag" | "txn_flag" => Self::Flag,
            "posting_flag" => Self::PostingFlag,
            "tag" | "tags" => Self::Tag,
            "link" | "links" => Self::Link,
            "position" => Self::Position,
            "units" => Self::Units,
            "cost" => Self::Cost,
            "currency" | "commodity" => Self::Currency,
            "number" => Self::Number,
            "balance" => Self::Balance,
            "inferred" => Self::Inferred,
            _ => return None,
        })
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Date => "date",
            Self::Account => "account",
            Self::Payee => "payee",
            Self::Narration => "narration",
            Self::Flag => "flag",
            Self::PostingFlag => "posting_flag",
            Self::Tag => "tag",
            Self::Link => "link",
            Self::Position => "position",
            Self::Units => "units",
            Self::Cost => "cost",
            Self::Currency => "currency",
            Self::Number => "number",
            Self::Balance => "balance",
            Self::Inferred => "inferred",
        }
    }

    const fn data_type(self) -> QueryType {
        match self {
            Self::Date => QueryType::Date,
            Self::Account
            | Self::Payee
            | Self::Narration
            | Self::Flag
            | Self::PostingFlag
            | Self::Currency => QueryType::Text,
            Self::Tag | Self::Link => QueryType::TextSet,
            Self::Position | Self::Units | Self::Cost | Self::Balance => QueryType::Amount,
            Self::Number => QueryType::Number,
            Self::Inferred => QueryType::Boolean,
        }
    }

    fn validate(self, source: Source) -> Result<(), QueryError> {
        let available = match source {
            Source::Postings => true,
            Source::Transactions => matches!(
                self,
                Self::Date | Self::Payee | Self::Narration | Self::Flag | Self::Tag | Self::Link
            ),
            Source::Holdings => matches!(
                self,
                Self::Date
                    | Self::Account
                    | Self::Position
                    | Self::Units
                    | Self::Cost
                    | Self::Currency
                    | Self::Number
            ),
        };
        if available {
            Ok(())
        } else {
            Err(QueryError::Unsupported(format!(
                "{} is not available in {source:?}",
                self.name()
            )))
        }
    }

    fn read(self, row: Row<'_>) -> Result<Value<'_>, QueryError> {
        Ok(match row {
            Row::Holding(lot) => match self {
                Self::Date => Value::Date(lot.acq_date),
                Self::Account => text(&lot.account),
                Self::Position | Self::Units => Value::Amount(&lot.commodity, lot.units),
                Self::Cost => match (lot.cost_basis()?, &lot.cost_currency) {
                    (Some(basis), Some(currency)) => Value::Amount(currency, basis),
                    _ => Value::Amount(&lot.commodity, lot.units),
                },
                Self::Currency => text(&lot.commodity),
                Self::Number => Value::Number(lot.units),
                _ => unreachable!("holding field validated by the planner"),
            },
            Row::Transaction(txn, posting) => match self {
                Self::Date => Value::Date(txn.date),
                Self::Payee => txn.payee.as_deref().map_or(Value::Null, text),
                Self::Narration => text(&txn.narration),
                Self::Flag => flag(txn.flag),
                Self::Tag => Value::TextSet(&txn.tags),
                Self::Link => Value::TextSet(&txn.links),
                _ => {
                    let posting = posting.expect("posting field validated by the planner");
                    let units = posting.units.as_ref();
                    match self {
                        Self::Account => text(&posting.account),
                        Self::PostingFlag => posting.flag.map_or(Value::Null, flag),
                        Self::Position | Self::Units => units.map_or(Value::Null, amount),
                        Self::Cost => match units {
                            Some(units) => posting_cost(posting, units)?,
                            None => Value::Null,
                        },
                        Self::Currency => units.map_or(Value::Null, |units| text(&units.commodity)),
                        Self::Number => {
                            units.map_or(Value::Null, |units| Value::Number(units.number))
                        }
                        Self::Balance => match (units, posting.running_balance) {
                            (Some(units), Some(balance)) => {
                                Value::Amount(&units.commodity, balance)
                            }
                            _ => Value::Null,
                        },
                        Self::Inferred => Value::Boolean(posting.inferred),
                        _ => unreachable!(),
                    }
                }
            },
        })
    }
}

fn text(value: &str) -> Value<'_> {
    Value::Text(Cow::Borrowed(value))
}

fn amount(value: &Amount) -> Value<'_> {
    Value::Amount(&value.commodity, value.number)
}

fn flag(value: char) -> Value<'static> {
    match value {
        '*' => text("*"),
        '!' => text("!"),
        value => Value::Text(Cow::Owned(value.to_string())),
    }
}

fn posting_cost<'a>(posting: &'a Posting, units: &'a Amount) -> Result<Value<'a>, QueryError> {
    let Some(spec) = &posting.cost else {
        return Ok(amount(units));
    };
    let unit = spec.unit_cost.as_ref();
    let total = spec.total_cost.as_ref();
    let Some(cost) = unit.or(total) else {
        return Ok(amount(units));
    };
    let mut number = match unit {
        Some(unit) => units.number.mul_rounded_to_max_scale(unit.number)?,
        None => Decimal::ZERO,
    };
    if let Some(total) = total {
        if total.commodity != cost.commodity {
            return Err(QueryError::Invalid(
                "posting has conflicting cost currencies".into(),
            ));
        }
        let weighted_total = match units.number.cmp(&Decimal::ZERO) {
            Ordering::Less => total.number.checked_neg()?,
            Ordering::Equal => Decimal::ZERO,
            Ordering::Greater => total.number,
        };
        number = number.checked_add(weighted_total)?;
    }
    Ok(Value::Amount(&cost.commodity, number))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum DatePart {
    Year,
    Month,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Aggregate {
    Sum,
    Count,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum Expr {
    Literal(Value<'static>),
    Field(Field),
    DatePart(DatePart, Box<Self>),
    Root(Box<Self>, usize),
    Leaf(Box<Self>),
    Cost,
    Aggregate(Aggregate, Option<Box<Self>>),
}

impl Expr {
    fn data_type(&self) -> QueryType {
        match self {
            Self::Literal(value) => match value {
                Value::Null => QueryType::Null,
                Value::Boolean(_) => QueryType::Boolean,
                Value::Integer(_) => QueryType::Integer,
                Value::Number(_) => QueryType::Number,
                Value::Text(_) => QueryType::Text,
                Value::Date(_) => QueryType::Date,
                _ => unreachable!("lexer only emits scalar literals"),
            },
            Self::Field(field) => field.data_type(),
            Self::DatePart(..) | Self::Aggregate(Aggregate::Count, _) => QueryType::Integer,
            Self::Root(..) | Self::Leaf(_) => QueryType::Text,
            Self::Cost => QueryType::Amount,
            Self::Aggregate(Aggregate::Sum, value) => {
                match value.as_ref().expect("sum takes an argument").data_type() {
                    QueryType::Amount | QueryType::Inventory => QueryType::Inventory,
                    scalar => scalar,
                }
            }
        }
    }

    fn label(&self) -> String {
        match self {
            Self::Literal(value) => match value {
                Value::Null => "null".into(),
                Value::Boolean(value) => value.to_string(),
                Value::Integer(value) => value.to_string(),
                Value::Number(value) => value.to_string(),
                Value::Text(value) => format!("'{value}'"),
                Value::Date(value) => value.to_string(),
                _ => unreachable!("lexer only emits scalar literals"),
            },
            Self::Field(field) => field.name().into(),
            Self::DatePart(part, expr) => {
                let name = match part {
                    DatePart::Year => "year",
                    DatePart::Month => "month",
                };
                format!("{name}({})", expr.label())
            }
            Self::Root(expr, depth) => format!("root({}, {depth})", expr.label()),
            Self::Leaf(expr) => format!("leaf({})", expr.label()),
            Self::Cost => "cost(position)".into(),
            Self::Aggregate(op, expr) => {
                let name = match op {
                    Aggregate::Sum => "sum",
                    Aggregate::Count => "count",
                };
                let argument = expr
                    .as_ref()
                    .map_or_else(|| "*".to_owned(), |expr| expr.label());
                format!("{name}({argument})")
            }
        }
    }

    fn validate(&self, source: Source, aggregates: bool) -> Result<(), QueryError> {
        match self {
            Self::Literal(_) => Ok(()),
            Self::Field(field) => field.validate(source),
            Self::Cost => Field::Cost.validate(source),
            Self::DatePart(_, expr) | Self::Root(expr, _) | Self::Leaf(expr) => {
                expr.validate(source, false)
            }
            Self::Aggregate(_, expr) if aggregates => match expr {
                Some(expr) => expr.validate(source, false),
                None => Ok(()),
            },
            Self::Aggregate(..) => Err(QueryError::Invalid("aggregate is not allowed here".into())),
        }
    }

    fn read<'a>(&'a self, row: Row<'a>) -> Result<Value<'a>, QueryError> {
        Ok(match self {
            Self::Literal(Value::Text(value)) => text(value),
            Self::Literal(value) => value.clone(),
            Self::Field(field) => field.read(row)?,
            Self::Cost => Field::Cost.read(row)?,
            Self::DatePart(part, expr) => match expr.read(row)? {
                Value::Date(date) => Value::Integer(match part {
                    DatePart::Year => i64::from(date.year()),
                    DatePart::Month => i64::from(date.month()),
                }),
                _ => Value::Null,
            },
            Self::Root(expr, depth) => account_part(expr.read(row)?, |account| {
                let end = account
                    .match_indices(':')
                    .nth(depth - 1)
                    .map_or(account.len(), |(index, _)| index);
                &account[..end]
            }),
            Self::Leaf(expr) => account_part(expr.read(row)?, |account| {
                account.rsplit_once(':').map_or(account, |(_, leaf)| leaf)
            }),
            Self::Aggregate(..) => unreachable!("aggregates are evaluated by the grouping stage"),
        })
    }
}

fn account_part(value: Value<'_>, part: impl FnOnce(&str) -> &str) -> Value<'_> {
    match value {
        Value::Text(Cow::Borrowed(value)) => text(part(value)),
        Value::Text(Cow::Owned(value)) => Value::Text(Cow::Owned(part(&value).to_owned())),
        _ => Value::Null,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Compare {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Like,
    NotLike,
}

#[derive(Debug)]
enum Predicate {
    Truth(Expr),
    IsNull(Expr, bool),
    Compare(Expr, Compare, Expr),
    Regex(Expr, Regex, bool),
    And(Box<Self>, Box<Self>),
    Or(Box<Self>, Box<Self>),
    Not(Box<Self>),
}

impl Predicate {
    fn validate(&self, source: Source) -> Result<(), QueryError> {
        match self {
            Self::Truth(expr) | Self::IsNull(expr, _) | Self::Regex(expr, _, _) => {
                expr.validate(source, false)
            }
            Self::Compare(left, _, right) => {
                left.validate(source, false)?;
                right.validate(source, false)
            }
            Self::And(left, right) | Self::Or(left, right) => {
                left.validate(source)?;
                right.validate(source)
            }
            Self::Not(predicate) => predicate.validate(source),
        }
    }

    fn matches(&self, row: Row<'_>) -> Result<bool, QueryError> {
        Ok(match self {
            Self::Truth(expr) => matches!(expr.read(row)?, Value::Boolean(true)),
            Self::IsNull(expr, negate) => (expr.read(row)? == Value::Null) != *negate,
            Self::Compare(left, op, right) => {
                let left = left.read(row)?;
                let right = right.read(row)?;
                match (&left, &right) {
                    (Value::Null, _) | (_, Value::Null) => false,
                    (Value::TextSet(set), Value::Text(value))
                    | (Value::Text(value), Value::TextSet(set)) => {
                        let value = value.trim_start_matches(['#', '^']);
                        let contains = set
                            .iter()
                            .any(|item| item.trim_start_matches(['#', '^']) == value);
                        contains != (*op == Compare::Ne)
                    }
                    _ => {
                        let order = match (&left, &right) {
                            (Value::Integer(left), Value::Number(right)) => {
                                Decimal::from(*left).cmp(right)
                            }
                            (Value::Number(left), Value::Integer(right)) => {
                                left.cmp(&Decimal::from(*right))
                            }
                            _ => left.cmp(&right),
                        };
                        match op {
                            Compare::Eq => order.is_eq(),
                            Compare::Ne => !order.is_eq(),
                            Compare::Lt => order.is_lt(),
                            Compare::Le => !order.is_gt(),
                            Compare::Gt => order.is_gt(),
                            Compare::Ge => !order.is_lt(),
                            _ => unreachable!("regex has its own predicate"),
                        }
                    }
                }
            }
            Self::Regex(expr, regex, negate) => match expr.read(row)? {
                Value::Text(text) => regex.is_match(&text) != *negate,
                Value::TextSet(set) => set.iter().any(|text| regex.is_match(text)) != *negate,
                _ => false,
            },
            Self::And(left, right) => left.matches(row)? && right.matches(row)?,
            Self::Or(left, right) => left.matches(row)? || right.matches(row)?,
            Self::Not(predicate) => !predicate.matches(row)?,
        })
    }
}

struct Projection {
    name: String,
    expr: Expr,
}

impl Projection {
    fn new(expr: Expr, alias: Option<String>) -> Self {
        Self {
            name: alias.unwrap_or_else(|| expr.label()),
            expr,
        }
    }
}

struct Plan {
    source: Source,
    from: Option<Predicate>,
    filter: Option<Predicate>,
    projections: Vec<Projection>,
    // Sort-only expressions are appended here and stripped from the returned rows.
    visible: usize,
    group: Vec<Expr>,
    order: Vec<(usize, bool)>,
    limit: Option<usize>,
    distinct: bool,
}

impl Plan {
    fn validate(&self) -> Result<(), QueryError> {
        if let Some(from) = &self.from {
            from.validate(Source::Transactions)?;
        }
        if let Some(filter) = &self.filter {
            filter.validate(self.source)?;
        }
        for key in &self.group {
            key.validate(self.source, false)?;
        }
        for projection in &self.projections {
            projection.expr.validate(self.source, true)?;
        }
        if self.grouped() {
            for projection in &self.projections {
                let expr = &projection.expr;
                if !matches!(expr, Expr::Literal(_) | Expr::Aggregate(..))
                    && !self.group.contains(expr)
                {
                    return Err(QueryError::Invalid(format!(
                        "{} must appear in GROUP BY",
                        expr.label()
                    )));
                }
            }
        }
        Ok(())
    }

    fn grouped(&self) -> bool {
        !self.group.is_empty()
            || self
                .projections
                .iter()
                .any(|column| matches!(column.expr, Expr::Aggregate(..)))
    }

    fn execute(&self, ledger: &Ledger) -> Result<QueryResult, QueryError> {
        let columns = self.projections[..self.visible]
            .iter()
            .map(|column| QueryColumn {
                name: column.name.clone(),
                data_type: column.expr.data_type(),
            })
            .collect();
        let mut rows = if self.limit == Some(0) {
            Vec::new()
        } else if self.grouped() {
            self.grouped_rows(ledger)?
        } else {
            let mut rows = Vec::new();
            let early_limit = if self.order.is_empty() && !self.distinct {
                self.limit
            } else {
                None
            };
            self.visit(ledger, |row| {
                rows.push(
                    self.projections
                        .iter()
                        .map(|column| column.expr.read(row))
                        .collect::<Result<Vec<_>, _>>()?,
                );
                Ok(early_limit != Some(rows.len()))
            })?;
            rows
        };
        if self.distinct {
            rows.sort_unstable();
            rows.dedup();
        }
        if !self.order.is_empty() {
            rows.sort_by(|left, right| {
                self.order
                    .iter()
                    .find_map(|&(index, descending)| {
                        let order = left[index].cmp(&right[index]);
                        (!order.is_eq()).then(|| if descending { order.reverse() } else { order })
                    })
                    .unwrap_or(Ordering::Equal)
            });
        }
        if let Some(limit) = self.limit {
            rows.truncate(limit);
        }
        let rows = rows
            .into_iter()
            .map(|row| {
                row.into_iter()
                    .take(self.visible)
                    .map(Value::into_public)
                    .collect()
            })
            .collect();
        Ok(QueryResult {
            columns,
            rows,
            elapsed_us: 0,
            engine: QueryEngine::Builtin,
        })
    }

    fn visit<'a>(
        &'a self,
        ledger: &'a Ledger,
        mut visit: impl FnMut(Row<'a>) -> Result<bool, QueryError>,
    ) -> Result<(), QueryError> {
        let mut visit_filtered = |row| {
            if let Some(filter) = &self.filter
                && !filter.matches(row)?
            {
                return Ok(true);
            }
            visit(row)
        };
        if self.source == Source::Holdings {
            for lot in &ledger.holdings {
                if !visit_filtered(Row::Holding(lot))? {
                    break;
                }
            }
        } else {
            for txn in ledger.transactions() {
                let transaction = Row::Transaction(txn, None);
                if let Some(from) = &self.from
                    && !from.matches(transaction)?
                {
                    continue;
                }
                if self.source == Source::Transactions {
                    if !visit_filtered(transaction)? {
                        break;
                    }
                } else {
                    for posting in &txn.postings {
                        if !visit_filtered(Row::Transaction(txn, Some(posting)))? {
                            return Ok(());
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn grouped_rows<'a>(&'a self, ledger: &'a Ledger) -> Result<Vec<Vec<Value<'a>>>, QueryError> {
        let aggregates: Vec<_> = self
            .projections
            .iter()
            .filter_map(|column| match &column.expr {
                Expr::Aggregate(op, expr) => Some((*op, expr.as_deref(), column.expr.data_type())),
                _ => None,
            })
            .collect();
        let accumulators = || {
            aggregates
                .iter()
                .map(|&(_, _, data_type)| Accumulator::new(data_type))
                .collect::<Vec<_>>()
        };
        let mut groups = BTreeMap::<Vec<Value<'a>>, Vec<Accumulator<'a>>>::new();
        if self.group.is_empty() {
            groups.insert(Vec::new(), accumulators());
        }
        let mut key = Vec::with_capacity(self.group.len());
        self.visit(ledger, |row| {
            for expr in &self.group {
                key.push(expr.read(row)?);
            }
            let states = match groups.get_mut(&key) {
                Some(states) => states,
                None => {
                    let new_key = std::mem::replace(&mut key, Vec::with_capacity(self.group.len()));
                    groups.entry(new_key).or_insert_with(accumulators)
                }
            };
            for (state, &(op, expr, _)) in states.iter_mut().zip(&aggregates) {
                let value = match expr {
                    Some(expr) => expr.read(row)?,
                    None => Value::Boolean(true),
                };
                if value != Value::Null {
                    state.add(op, value)?;
                }
            }
            key.clear();
            Ok(true)
        })?;
        let group_slots: Vec<_> = self
            .projections
            .iter()
            .map(|column| match &column.expr {
                Expr::Aggregate(..) => GroupSlot::Aggregate,
                Expr::Literal(_) => GroupSlot::Literal(&column.expr),
                expr => GroupSlot::Key(
                    self.group
                        .iter()
                        .position(|key| key == expr)
                        .expect("group key validated by planner"),
                ),
            })
            .collect();
        groups
            .into_iter()
            .map(|(key, states)| {
                let mut states = states.into_iter();
                group_slots
                    .iter()
                    .map(|slot| match slot {
                        GroupSlot::Aggregate => {
                            Ok(states.next().expect("one state per aggregate").finish())
                        }
                        GroupSlot::Literal(Expr::Literal(Value::Text(text_value))) => {
                            Ok(text(text_value))
                        }
                        GroupSlot::Literal(Expr::Literal(value)) => Ok(value.clone()),
                        GroupSlot::Literal(_) => unreachable!(),
                        GroupSlot::Key(index) => Ok(key[*index].clone()),
                    })
                    .collect()
            })
            .collect()
    }
}

enum GroupSlot<'a> {
    Aggregate,
    Literal(&'a Expr),
    Key(usize),
}

enum Accumulator<'a> {
    Integer(i64),
    Number(Decimal),
    Inventory(BTreeMap<&'a str, Decimal>),
}

impl<'a> Accumulator<'a> {
    fn new(data_type: QueryType) -> Self {
        match data_type {
            QueryType::Integer => Self::Integer(0),
            QueryType::Number => Self::Number(Decimal::ZERO),
            QueryType::Inventory => Self::Inventory(BTreeMap::new()),
            _ => unreachable!("aggregate type validated by planner"),
        }
    }

    fn add(&mut self, op: Aggregate, value: Value<'a>) -> Result<(), QueryError> {
        match (self, op, value) {
            (Self::Integer(total), Aggregate::Count, _) => *total += 1,
            (Self::Integer(total), Aggregate::Sum, Value::Integer(value)) => {
                *total = total
                    .checked_add(value)
                    .ok_or_else(|| QueryError::Invalid("integer SUM overflow".into()))?;
            }
            (Self::Number(total), Aggregate::Sum, Value::Number(value)) => {
                *total = total.checked_add(value)?
            }
            (Self::Inventory(total), Aggregate::Sum, Value::Amount(currency, value)) => {
                let current = total.entry(currency).or_default();
                *current = current.checked_add(value)?;
            }
            _ => unreachable!("aggregate argument validated by planner"),
        }
        Ok(())
    }

    fn finish(self) -> Value<'a> {
        match self {
            Self::Integer(value) => Value::Integer(value),
            Self::Number(value) => Value::Number(value),
            Self::Inventory(mut value) => {
                value.retain(|_, amount| !amount.is_zero());
                Value::Inventory(value)
            }
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
enum Token {
    Ident(String),
    Literal(Value<'static>),
    Operator(Compare),
    Open,
    Close,
    Comma,
    Star,
    Semicolon,
    End,
}

fn tokens(input: &str) -> Result<Vec<Token>, QueryError> {
    let mut tokens = Vec::new();
    let mut remaining = input.trim_start();
    while let Some(&byte) = remaining.as_bytes().first() {
        let (token, consumed) = match byte {
            b'(' => (Token::Open, 1),
            b')' => (Token::Close, 1),
            b',' => (Token::Comma, 1),
            b'*' => (Token::Star, 1),
            b';' => (Token::Semicolon, 1),
            b'=' => (
                Token::Operator(Compare::Eq),
                if remaining.starts_with("==") { 2 } else { 1 },
            ),
            b'~' => (Token::Operator(Compare::Like), 1),
            b'!' if remaining.starts_with("!=") => (Token::Operator(Compare::Ne), 2),
            b'!' if remaining.starts_with("!~") => (Token::Operator(Compare::NotLike), 2),
            b'<' if remaining.starts_with("<>") => (Token::Operator(Compare::Ne), 2),
            b'<' if remaining.starts_with("<=") => (Token::Operator(Compare::Le), 2),
            b'>' if remaining.starts_with(">=") => (Token::Operator(Compare::Ge), 2),
            b'<' => (Token::Operator(Compare::Lt), 1),
            b'>' => (Token::Operator(Compare::Gt), 1),
            b'\'' | b'"' => {
                let (value, len) = quoted(remaining, char::from(byte))?;
                (Token::Literal(Value::Text(Cow::Owned(value))), len)
            }
            b'#' | b'^' => {
                let len = remaining
                    .bytes()
                    .take_while(|byte| byte.is_ascii_alphanumeric() || b"#^_.-/".contains(byte))
                    .count();
                if len == 1 {
                    return Err(QueryError::Invalid("empty tag or link literal".into()));
                }
                (
                    Token::Literal(Value::Text(Cow::Owned(remaining[1..len].to_owned()))),
                    len,
                )
            }
            b'a'..=b'z' | b'A'..=b'Z' | b'_' => {
                let len = remaining
                    .bytes()
                    .take_while(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
                    .count();
                (Token::Ident(remaining[..len].to_owned()), len)
            }
            b'0'..=b'9' | b'+' | b'-' | b'.'
                if byte.is_ascii_digit()
                    || remaining.as_bytes().get(1).is_some_and(u8::is_ascii_digit)
                    || matches!(remaining.as_bytes(), [b'+' | b'-', b'.', digit, ..] if digit.is_ascii_digit()) =>
            {
                let (value, len) = number_or_date(remaining)?;
                (Token::Literal(value), len)
            }
            _ => {
                return Err(QueryError::Unsupported(format!(
                    "unrecognized syntax near {remaining:?}"
                )));
            }
        };
        tokens.push(token);
        remaining = remaining[consumed..].trim_start();
    }
    Ok(tokens)
}

fn quoted(input: &str, quote: char) -> Result<(String, usize), QueryError> {
    let mut value = String::new();
    let mut chars = input[1..].char_indices().peekable();
    while let Some((index, ch)) = chars.next() {
        if ch == quote {
            if chars.next_if(|&(_, ch)| ch == quote).is_none() {
                return Ok((value, index + 2));
            }
        } else if ch == '\\'
            && let Some((_, escaped)) = chars.next_if(|&(_, next)| next == quote || next == '\\')
        {
            value.push(escaped);
            continue;
        }
        value.push(ch);
    }
    Err(QueryError::Invalid("unterminated quoted string".into()))
}

fn number_or_date(input: &str) -> Result<(Value<'static>, usize), QueryError> {
    if let [a, b, c, d, b'-', e, f, b'-', g, h, ..] = input.as_bytes()
        && [a, b, c, d, e, f, g, h].into_iter().all(u8::is_ascii_digit)
    {
        return Ok((Value::Date(parse_date(&input[..10])?), 10));
    }
    let signed = usize::from(input.starts_with(['+', '-']));
    let mut len = signed
        + input[signed..]
            .bytes()
            .take_while(u8::is_ascii_digit)
            .count();
    let decimal = input.as_bytes().get(len) == Some(&b'.');
    if decimal {
        len += 1 + input[len + 1..]
            .bytes()
            .take_while(u8::is_ascii_digit)
            .count();
    }
    let value = &input[..len];
    if !decimal && let Ok(integer) = value.parse::<i64>() {
        return Ok((Value::Integer(integer), len));
    }
    let number = Decimal::parse_str(value)
        .map_err(|error| QueryError::Invalid(format!("{value}: {error}")))?;
    Ok((Value::Number(number), len))
}

fn parse_date(value: &str) -> Result<NaiveDate, QueryError> {
    NaiveDate::parse_from_str(value, "%Y-%m-%d")
        .map_err(|_| QueryError::Invalid(format!("invalid date {value:?}")))
}

struct Parser {
    tokens: std::vec::IntoIter<Token>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Statement {
    Select,
    Balances,
    Journal,
}

impl Parser {
    fn new(input: &str) -> Result<Self, QueryError> {
        Ok(Self {
            tokens: tokens(input)?.into_iter(),
        })
    }

    fn parse(mut self) -> Result<Plan, QueryError> {
        let statement = if self.keyword("select") {
            Statement::Select
        } else if self.keyword("balances") {
            Statement::Balances
        } else if self.keyword("journal") {
            Statement::Journal
        } else {
            return Err(QueryError::Unsupported(
                "expected SELECT, BALANCES or JOURNAL".into(),
            ));
        };
        let distinct = statement == Statement::Select && self.keyword("distinct");
        let star = statement == Statement::Select && self.consume(&Token::Star);
        let mut projections = match statement {
            Statement::Select if !star => self.projections()?,
            Statement::Select => Vec::new(),
            Statement::Balances => vec![
                Projection::new(Expr::Field(Field::Account), None),
                Projection::new(
                    Expr::Aggregate(Aggregate::Sum, Some(Box::new(Expr::Field(Field::Position)))),
                    Some("balance".into()),
                ),
            ],
            Statement::Journal => fields(&[
                Field::Date,
                Field::Flag,
                Field::Payee,
                Field::Narration,
                Field::Account,
                Field::Position,
                Field::Balance,
            ]),
        };
        let journal_filter = if statement == Statement::Journal
            && matches!(self.peek(), Token::Literal(Value::Text(_)))
        {
            Some(self.regex(Expr::Field(Field::Account), false)?)
        } else {
            None
        };
        let mut source = Source::Postings;
        let mut from = None;
        if self.keyword("from") {
            if let Some(explicit) = self.take_source() {
                source = explicit;
            } else {
                from = Some(self.predicate()?);
            }
        }
        if star {
            projections = match source {
                Source::Postings => fields(&[
                    Field::Date,
                    Field::Flag,
                    Field::Payee,
                    Field::Narration,
                    Field::Account,
                    Field::Position,
                    Field::Balance,
                    Field::Tag,
                    Field::Link,
                ]),
                Source::Transactions => fields(&[
                    Field::Date,
                    Field::Flag,
                    Field::Payee,
                    Field::Narration,
                    Field::Tag,
                    Field::Link,
                ]),
                Source::Holdings => {
                    fields(&[Field::Date, Field::Account, Field::Position, Field::Cost])
                }
            };
        }
        let visible = projections.len();
        let filter = if self.keyword("where") {
            let filter = self.predicate()?;
            Some(match journal_filter {
                Some(journal) => Predicate::And(Box::new(journal), Box::new(filter)),
                None => filter,
            })
        } else {
            journal_filter
        };
        let mut group = Vec::new();
        if self.keyword("group") {
            self.require_keyword("by")?;
            loop {
                group.push(self.key(&projections)?.expression(&projections));
                if !self.consume(&Token::Comma) {
                    break;
                }
            }
        } else if statement == Statement::Balances {
            group.push(Expr::Field(Field::Account));
        }
        let mut order = Vec::new();
        if self.keyword("order") {
            self.require_keyword("by")?;
            loop {
                let index = match self.key(&projections[..visible])? {
                    Key::Projection(index) => index,
                    Key::Expression(expr) => {
                        if let Some(index) =
                            projections.iter().position(|column| column.expr == expr)
                        {
                            index
                        } else {
                            if distinct {
                                return Err(QueryError::Invalid(
                                    "DISTINCT requires ORDER BY expressions in SELECT".into(),
                                ));
                            }
                            projections.push(Projection::new(expr, None));
                            projections.len() - 1
                        }
                    }
                };
                let descending = self.keyword("desc");
                if !descending {
                    self.keyword("asc");
                }
                order.push((index, descending));
                if !self.consume(&Token::Comma) {
                    break;
                }
            }
        } else if statement != Statement::Select {
            order.push((0, false));
        }
        let limit = if self.keyword("limit") {
            Some(self.unsigned("LIMIT")?)
        } else {
            None
        };
        self.consume(&Token::Semicolon);
        if self.peek() != &Token::End {
            return Err(QueryError::Unsupported(format!(
                "unexpected clause starting with {:?}",
                self.peek()
            )));
        }
        let plan = Plan {
            source,
            from,
            filter,
            projections,
            visible,
            group,
            order,
            limit,
            distinct,
        };
        plan.validate()?;
        Ok(plan)
    }

    fn projections(&mut self) -> Result<Vec<Projection>, QueryError> {
        let mut projections = Vec::new();
        loop {
            let field_name = match self.tokens.as_slice() {
                [Token::Ident(name), next, ..] if *next != Token::Open => Some(name.clone()),
                [Token::Ident(name)] => Some(name.clone()),
                _ => None,
            };
            let expr = self.expr()?;
            let alias = if self.keyword("as") {
                match self.next() {
                    Token::Ident(name) => Some(name),
                    Token::Literal(Value::Text(name)) => Some(name.into_owned()),
                    _ => {
                        return Err(QueryError::Invalid(
                            "expected a column alias after AS".into(),
                        ));
                    }
                }
            } else if matches!(expr, Expr::Field(_)) {
                field_name
            } else {
                None
            };
            projections.push(Projection::new(expr, alias));
            if !self.consume(&Token::Comma) {
                return Ok(projections);
            }
        }
    }

    fn take_source(&mut self) -> Option<Source> {
        let Token::Ident(word) = self.peek() else {
            return None;
        };
        let source = match word.to_ascii_lowercase().as_str() {
            "postings" => Source::Postings,
            "transactions" => Source::Transactions,
            "holdings" => Source::Holdings,
            _ => return None,
        };
        self.next();
        Some(source)
    }

    fn peek(&self) -> &Token {
        self.tokens.as_slice().first().unwrap_or(&Token::End)
    }

    fn next(&mut self) -> Token {
        self.tokens.next().unwrap_or(Token::End)
    }

    fn consume(&mut self, token: &Token) -> bool {
        if self.peek() != token {
            return false;
        }
        self.next();
        true
    }

    fn keyword(&mut self, keyword: &str) -> bool {
        if !matches!(self.peek(), Token::Ident(word) if word.eq_ignore_ascii_case(keyword)) {
            return false;
        }
        self.next();
        true
    }

    fn require_keyword(&mut self, keyword: &str) -> Result<(), QueryError> {
        if self.keyword(keyword) {
            Ok(())
        } else {
            Err(QueryError::Invalid(format!("expected {keyword}")))
        }
    }

    fn require(&mut self, token: &Token) -> Result<(), QueryError> {
        if self.consume(token) {
            Ok(())
        } else {
            Err(QueryError::Invalid(format!("expected {token:?}")))
        }
    }

    fn unsigned(&mut self, context: &str) -> Result<usize, QueryError> {
        let Token::Literal(Value::Integer(value)) = self.next() else {
            return Err(QueryError::Invalid(format!(
                "{context} requires a nonnegative integer"
            )));
        };
        usize::try_from(value)
            .map_err(|_| QueryError::Invalid(format!("{context} requires a nonnegative integer")))
    }

    fn key(&mut self, projections: &[Projection]) -> Result<Key, QueryError> {
        if matches!(self.peek(), Token::Literal(Value::Integer(_))) {
            let index = self
                .unsigned("column position")?
                .checked_sub(1)
                .filter(|&index| index < projections.len())
                .ok_or_else(|| QueryError::Invalid("column position is out of range".into()))?;
            return Ok(Key::Projection(index));
        }
        if let Token::Ident(name) = self.peek()
            && self.tokens.as_slice().get(1) != Some(&Token::Open)
            && let Some(index) = projections
                .iter()
                .position(|column| column.name.eq_ignore_ascii_case(name))
        {
            self.next();
            return Ok(Key::Projection(index));
        }
        Ok(Key::Expression(self.expr()?))
    }

    fn expr(&mut self) -> Result<Expr, QueryError> {
        match self.next() {
            Token::Literal(value) => Ok(Expr::Literal(value)),
            Token::Ident(name) => {
                let name = name.to_ascii_lowercase();
                if self.consume(&Token::Open) {
                    self.function(&name)
                } else {
                    match name.as_str() {
                        "true" => Ok(Expr::Literal(Value::Boolean(true))),
                        "false" => Ok(Expr::Literal(Value::Boolean(false))),
                        "null" => Ok(Expr::Literal(Value::Null)),
                        _ => Field::parse(&name).map(Expr::Field).ok_or_else(|| {
                            QueryError::Unsupported(format!("unknown column {name:?}"))
                        }),
                    }
                }
            }
            Token::Open => {
                let expr = self.expr()?;
                self.require(&Token::Close)?;
                Ok(expr)
            }
            token => Err(QueryError::Invalid(format!(
                "expected an expression, got {token:?}"
            ))),
        }
    }

    fn function(&mut self, name: &str) -> Result<Expr, QueryError> {
        let expr = match name {
            "count" if self.consume(&Token::Star) => Expr::Aggregate(Aggregate::Count, None),
            "count" => Expr::Aggregate(Aggregate::Count, Some(Box::new(self.expr()?))),
            "sum" => {
                let argument = self.expr()?;
                require_type(
                    name,
                    &argument,
                    &[QueryType::Integer, QueryType::Number, QueryType::Amount],
                )?;
                Expr::Aggregate(Aggregate::Sum, Some(Box::new(argument)))
            }
            "cost" => match self.expr()? {
                Expr::Field(Field::Position | Field::Units | Field::Cost) | Expr::Cost => {
                    Expr::Cost
                }
                Expr::Aggregate(Aggregate::Sum, Some(argument))
                    if matches!(
                        *argument,
                        Expr::Field(Field::Position | Field::Units | Field::Cost) | Expr::Cost
                    ) =>
                {
                    Expr::Aggregate(Aggregate::Sum, Some(Box::new(Expr::Cost)))
                }
                _ => {
                    return Err(QueryError::Unsupported(
                        "COST requires position or SUM(position)".into(),
                    ));
                }
            },
            "year" | "month" => {
                let argument = self.expr()?;
                require_type(name, &argument, &[QueryType::Date])?;
                let part = if name == "year" {
                    DatePart::Year
                } else {
                    DatePart::Month
                };
                Expr::DatePart(part, Box::new(argument))
            }
            "root" | "leaf" => {
                let argument = self.expr()?;
                require_type(name, &argument, &[QueryType::Text])?;
                if name == "leaf" {
                    Expr::Leaf(Box::new(argument))
                } else {
                    self.require(&Token::Comma)?;
                    let depth = self.unsigned("ROOT")?;
                    if depth == 0 {
                        return Err(QueryError::Invalid("ROOT depth must be positive".into()));
                    }
                    Expr::Root(Box::new(argument), depth)
                }
            }
            _ => {
                return Err(QueryError::Unsupported(format!(
                    "unknown function {name:?}"
                )));
            }
        };
        self.require(&Token::Close)?;
        Ok(expr)
    }

    fn predicate(&mut self) -> Result<Predicate, QueryError> {
        let mut left = self.conjunction()?;
        while self.keyword("or") {
            left = Predicate::Or(Box::new(left), Box::new(self.conjunction()?));
        }
        Ok(left)
    }

    fn conjunction(&mut self) -> Result<Predicate, QueryError> {
        let mut left = self.condition()?;
        while self.keyword("and") {
            left = Predicate::And(Box::new(left), Box::new(self.condition()?));
        }
        Ok(left)
    }

    fn starts_grouped_predicate(&self) -> bool {
        let tokens = self.tokens.as_slice();
        if tokens.first() != Some(&Token::Open) {
            return false;
        }
        let mut depth = 0;
        for (index, token) in tokens.iter().enumerate() {
            match token {
                Token::Open => depth += 1,
                Token::Close => {
                    depth -= 1;
                    if depth == 0 {
                        return match tokens.get(index + 1) {
                            Some(Token::Operator(_)) => false,
                            Some(Token::Ident(word)) => !["is", "in", "not"]
                                .iter()
                                .any(|keyword| word.eq_ignore_ascii_case(keyword)),
                            _ => true,
                        };
                    }
                }
                _ => {}
            }
        }
        true
    }

    fn condition(&mut self) -> Result<Predicate, QueryError> {
        if self.keyword("not") {
            return Ok(Predicate::Not(Box::new(self.condition()?)));
        }
        if self.starts_grouped_predicate() {
            self.next();
            let predicate = self.predicate()?;
            self.require(&Token::Close)?;
            return Ok(predicate);
        }
        let mut left = self.expr()?;
        if self.keyword("is") {
            let negate = self.keyword("not");
            self.require_keyword("null")?;
            return Ok(Predicate::IsNull(left, negate));
        }
        let not_in = self.keyword("not");
        if not_in || self.keyword("in") {
            if not_in {
                self.require_keyword("in")?;
            }
            let set = self.expr()?;
            require_type("IN", &left, &[QueryType::Text])?;
            require_type("IN", &set, &[QueryType::TextSet])?;
            return Ok(Predicate::Compare(
                left,
                if not_in { Compare::Ne } else { Compare::Eq },
                set,
            ));
        }
        let Token::Operator(op) = self.peek() else {
            require_type("predicate", &left, &[QueryType::Boolean])?;
            return Ok(Predicate::Truth(left));
        };
        let op = *op;
        self.next();
        if matches!(op, Compare::Like | Compare::NotLike) {
            return self.regex(left, op == Compare::NotLike);
        }
        let mut right = self.expr()?;
        if left.data_type() == QueryType::Date {
            coerce_date(&mut right)?;
        }
        if right.data_type() == QueryType::Date {
            coerce_date(&mut left)?;
        }
        let left_type = left.data_type();
        let right_type = right.data_type();
        let compatible = left_type == right_type
            || [left_type, right_type].contains(&QueryType::Null)
            || matches!(
                (left_type, right_type),
                (QueryType::Integer, QueryType::Number) | (QueryType::Number, QueryType::Integer)
            )
            || matches!(op, Compare::Eq | Compare::Ne)
                && matches!(
                    (left_type, right_type),
                    (QueryType::TextSet, QueryType::Text) | (QueryType::Text, QueryType::TextSet)
                );
        if !compatible {
            return Err(QueryError::Invalid(format!(
                "cannot compare {left_type:?} and {right_type:?}"
            )));
        }
        Ok(Predicate::Compare(left, op, right))
    }

    fn regex(&mut self, expr: Expr, negate: bool) -> Result<Predicate, QueryError> {
        require_type("regex", &expr, &[QueryType::Text, QueryType::TextSet])?;
        let Token::Literal(Value::Text(pattern)) = self.next() else {
            return Err(QueryError::Invalid(
                "regex requires a quoted pattern".into(),
            ));
        };
        let regex = RegexBuilder::new(&pattern)
            .case_insensitive(true)
            .build()
            .map_err(|error| QueryError::Invalid(format!("invalid regular expression: {error}")))?;
        Ok(Predicate::Regex(expr, regex, negate))
    }
}

enum Key {
    Projection(usize),
    Expression(Expr),
}

impl Key {
    fn expression(self, projections: &[Projection]) -> Expr {
        match self {
            Self::Projection(index) => projections[index].expr.clone(),
            Self::Expression(expr) => expr,
        }
    }
}

fn fields(fields: &[Field]) -> Vec<Projection> {
    fields
        .iter()
        .map(|&field| Projection::new(Expr::Field(field), None))
        .collect()
}

fn coerce_date(expr: &mut Expr) -> Result<(), QueryError> {
    if let Expr::Literal(Value::Text(value)) = expr {
        *expr = Expr::Literal(Value::Date(parse_date(value)?));
    }
    Ok(())
}

fn require_type(context: &str, expr: &Expr, types: &[QueryType]) -> Result<(), QueryError> {
    let actual = expr.data_type();
    if types.contains(&actual) {
        Ok(())
    } else {
        Err(QueryError::Invalid(format!(
            "{context} does not accept {actual:?}"
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CostSpec, Entry, PriceSpec, SourceSpan};

    fn decimal(number: &str) -> Decimal {
        Decimal::parse_str(number).unwrap()
    }

    fn ledger_amount(commodity: &str, number: &str) -> Amount {
        Amount {
            number: decimal(number),
            commodity: commodity.into(),
        }
    }

    fn posting(account: &str, commodity: &str, number: &str) -> Posting {
        Posting {
            account: account.into(),
            units: Some(ledger_amount(commodity, number)),
            ..Posting::default()
        }
    }

    fn transaction(
        date: &str,
        payee: Option<&str>,
        narration: &str,
        postings: Vec<Posting>,
    ) -> Entry {
        Entry::Transaction(Transaction {
            date: parse_date(date).unwrap(),
            flag: if payee.is_some() { '*' } else { '!' },
            payee: payee.map(str::to_owned),
            narration: narration.into(),
            tags: vec!["travel".into()],
            links: Vec::new(),
            metadata: Vec::new(),
            postings,
            span: SourceSpan::default(),
            entry_order: 0,
        })
    }

    fn inventory(amounts: &[(&str, &str)]) -> QueryValue {
        QueryValue::Inventory(
            amounts
                .iter()
                .map(|&(commodity, number)| (commodity.into(), decimal(number)))
                .collect(),
        )
    }

    #[test]
    fn grouped_select_matches_transaction_and_posting_predicates() {
        let expenses = "Expenses:Travel:Rail";
        let ledger = Ledger {
            entries: vec![
                transaction(
                    "2025-01-13",
                    Some("Amtrak"),
                    "Old ticket",
                    vec![posting(expenses, "USD", "99")],
                ),
                transaction(
                    "2026-01-02",
                    Some("Amtrak"),
                    "City ticket",
                    vec![
                        posting(expenses, "USD", "0.1"),
                        posting(expenses, "USD", "0.2"),
                        posting("Assets:Cash", "USD", "-0.3"),
                    ],
                ),
                transaction(
                    "2026-01-16",
                    Some("VIA Rail"),
                    "Ticket 42",
                    vec![posting(expenses, "CAD", "2.75")],
                ),
                transaction(
                    "2026-01-20",
                    Some("GO Transit"),
                    "Toronto",
                    vec![posting(expenses, "CAD", "75")],
                ),
                transaction(
                    "2026-02-10",
                    Some("Amtrak"),
                    "Mountain ticket",
                    vec![posting(expenses, "USD", "19.6")],
                ),
            ],
            ..Ledger::default()
        };
        let result = run_query(
            &ledger,
            r"
            SELECT YEAR(date) AS yr, MONTH(date) AS month, ROOT(account, 2) AS category,
                   SUM(position) AS volume, COUNT(*) AS legs
            FROM ((date)) >= '2026-01-01' AND tag = #travel
            WHERE (account) ~ '^expenses:travel:' AND (payee ~ '^amtrak$' OR narration ~ 'ticket \d+')
            GROUP BY 1, month, ROOT(account, 2)
            ORDER BY legs DESC, month LIMIT 1;
        ",
        )
        .unwrap();
        assert_eq!(
            result.rows,
            vec![vec![
                QueryValue::Integer(2026),
                QueryValue::Integer(1),
                QueryValue::Text("Expenses:Travel".into()),
                inventory(&[("USD", "0.3"), ("CAD", "2.75")]),
                QueryValue::Integer(3),
            ]]
        );
    }

    #[test]
    fn cost_aggregation_preserves_booked_and_uncosted_commodities() {
        let account = "Assets:Broker";
        let mut purchase = posting(account, "VTI", "3");
        purchase.cost = Some(CostSpec {
            unit_cost: Some(ledger_amount("USD", "4.25")),
            ..CostSpec::default()
        });
        let mut sale = posting(account, "VTI", "-1");
        sale.cost = Some(CostSpec {
            total_cost: Some(ledger_amount("USD", "5.25")),
            ..CostSpec::default()
        });
        let mut currency = posting(account, "EUR", "1.2");
        currency.price = Some(PriceSpec {
            amount: ledger_amount("CAD", "0.95"),
            is_total: false,
        });
        let ledger = Ledger {
            entries: vec![transaction(
                "2026-01-03",
                None,
                "Holdings",
                vec![purchase, sale, currency],
            )],
            holdings: vec![
                HoldingLot {
                    account: account.into(),
                    commodity: "VTI".into(),
                    units: decimal("2.5"),
                    cost_unit: Some(decimal("4.25")),
                    cost_total: None,
                    cost_currency: Some("USD".into()),
                    acq_date: parse_date("2026-01-03").unwrap(),
                    label: None,
                },
                HoldingLot {
                    account: account.into(),
                    commodity: "VXUS".into(),
                    units: decimal("3"),
                    cost_unit: None,
                    cost_total: Some(decimal("100")),
                    cost_currency: Some("CAD".into()),
                    acq_date: parse_date("2026-01-03").unwrap(),
                    label: None,
                },
            ],
            ..Ledger::default()
        };
        let basis = inventory(&[("EUR", "1.2"), ("USD", "7.5")]);
        let result = run_query(
            &ledger,
            "SELECT SUM(position), SUM(COST(position)), COST(SUM(position))",
        )
        .unwrap();
        assert_eq!(
            result.rows,
            vec![vec![
                inventory(&[("EUR", "1.2"), ("VTI", "2")]),
                basis.clone(),
                basis
            ]]
        );

        let result = run_query(
            &ledger,
            "SELECT commodity, SUM(COST(position)) FROM holdings GROUP BY commodity",
        )
        .unwrap();
        assert_eq!(
            result.rows,
            vec![
                vec![
                    QueryValue::Text("VTI".into()),
                    inventory(&[("USD", "10.625")])
                ],
                vec![
                    QueryValue::Text("VXUS".into()),
                    inventory(&[("CAD", "100")])
                ],
            ]
        );
    }

    #[test]
    fn journal_and_balances_use_postings_and_keep_decimal_sort_exact() {
        let mut first = posting("Assets:Bank:Checking", "USD", "2");
        first.running_balance = Some(decimal("2"));
        let mut second = posting("Assets:Bank:Checking", "USD", "10");
        second.running_balance = Some(decimal("12"));
        let other = posting("Assets:Bank:Saving", "EUR", "100");
        let ledger = Ledger {
            entries: vec![
                transaction(
                    "2026-03-01",
                    Some("Amtrak"),
                    "Small transfer",
                    vec![first, posting("Assets:Bank:Travel", "USD", "5")],
                ),
                transaction(
                    "2026-03-05",
                    None,
                    "Review transfer",
                    vec![second, other, posting("Assets:Bank:Travel", "USD", "-5")],
                ),
            ],
            ..Ledger::default()
        };
        let result = run_query(
            &ledger,
            "JOURNAL '^Assets:Bank:Checking$' FROM tag = 'travel' ORDER BY number DESC LIMIT 1",
        )
        .unwrap();
        assert_eq!(
            result.rows,
            vec![vec![
                QueryValue::Date(parse_date("2026-03-05").unwrap()),
                QueryValue::Text("!".into()),
                QueryValue::Null,
                QueryValue::Text("Review transfer".into()),
                QueryValue::Text("Assets:Bank:Checking".into()),
                QueryValue::Amount(ledger_amount("USD", "10")),
                QueryValue::Amount(ledger_amount("USD", "12")),
            ]]
        );
        let result = run_query(&ledger, "BALANCES WHERE account ~ '^Assets:Bank:'").unwrap();
        assert_eq!(
            result.rows,
            vec![
                vec![
                    QueryValue::Text("Assets:Bank:Checking".into()),
                    inventory(&[("USD", "12")])
                ],
                vec![
                    QueryValue::Text("Assets:Bank:Saving".into()),
                    inventory(&[("EUR", "100")])
                ],
                vec![
                    QueryValue::Text("Assets:Bank:Travel".into()),
                    inventory(&[])
                ],
            ]
        );

        let result = run_query(
            &ledger,
            "SELECT DISTINCT date, narration, flag FROM flag = '!' ORDER BY 1 DESC",
        )
        .unwrap();
        assert_eq!(
            result.rows,
            vec![vec![
                QueryValue::Date(parse_date("2026-03-05").unwrap()),
                QueryValue::Text("Review transfer".into()),
                QueryValue::Text("!".into()),
            ]]
        );
        let result = run_query(&ledger, "SELECT LEAF(account) AS name FROM flag = '!' WHERE payee IS NULL ORDER BY name DESC LIMIT 1").unwrap();
        assert_eq!(result.rows, vec![vec![QueryValue::Text("Travel".into())]]);
    }

    #[test]
    fn empty_aggregates_keep_their_declared_types() {
        let result = run_query(
            &Ledger::default(),
            "SELECT COUNT(*) AS legs, SUM(position) AS balance",
        )
        .unwrap();
        assert_eq!(
            result.columns,
            vec![
                QueryColumn {
                    name: "legs".into(),
                    data_type: QueryType::Integer
                },
                QueryColumn {
                    name: "balance".into(),
                    data_type: QueryType::Inventory
                },
            ]
        );
        assert_eq!(
            result.rows,
            vec![vec![QueryValue::Integer(0), inventory(&[])]]
        );
        assert!(matches!(
            run_query(&Ledger::default(), "SELECT account, SUM(position)"),
            Err(QueryError::Invalid(_))
        ));
    }

    #[test]
    fn external_csv_retains_quoted_and_numeric_looking_text() {
        let result =
            read_external_csv(b"payee,narration\r\n001,\"two, lines\n\"\"quoted\"\"\"\r\n")
                .unwrap();
        assert_eq!(
            result.rows,
            vec![vec![
                QueryValue::Text("001".into()),
                QueryValue::Text("two, lines\n\"quoted\"".into()),
            ]]
        );
    }
}
