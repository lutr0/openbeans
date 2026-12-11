use std::borrow::Cow;
use std::path::Path;

use openbeans_core::Entry;
use openbeans_core::query::{QueryColumn, QueryEngine, QueryResult, QueryValue};
use serde::{Deserialize, Serialize, Serializer};
use serde_json::json;

use super::{ApiError, ApiResult, LedgerState, Params, Reply, View, directive_page, source, text};
use crate::privacy::scrub;

const MAX_QUERY_SIZE: usize = 8 * 1024;
const MAX_QUERY_ROWS: usize = 500;
const MAX_CSV_SIZE: usize = 4 * 1024 * 1024;

pub(super) fn saved(params: &Params, root: &Path, view: &View) -> ApiResult<Reply> {
    let (limit, offset) = params.page(100, super::MAX_PAGE)?;
    let (queries, total_count) = directive_page(
        &view.ledger.entries,
        limit,
        offset,
        |entry| matches!(entry, Entry::Query(_)),
        |entry| {
            let Entry::Query(row) = entry else {
                unreachable!()
            };
            json!({
                "name": row.name, "query_string": row.query_string, "date": row.date,
                "source": source(root, &row.span),
            })
        },
    );
    Reply::json(
        json!({ "queries": queries, "total_count": total_count, "limit": limit, "offset": offset }),
    )
}

#[derive(Deserialize)]
struct QueryRequest<'a> {
    #[serde(borrow)]
    query: Cow<'a, str>,
}

pub(crate) fn run_query(body: &[u8], params: &Params, state: &LedgerState) -> ApiResult<Reply> {
    let request: QueryRequest<'_> = serde_json::from_slice(body)
        .map_err(|_| ApiError::bad("Expected a JSON object with a BQL query string"))?;
    let query = request.query.trim();
    if query.is_empty() {
        return Err(ApiError::bad("A BQL query is required"));
    }
    if query.len() > MAX_QUERY_SIZE {
        return Err(ApiError::too_large("BQL query is too large"));
    }
    // The native expression and predicate trees are recursive. Bound their
    // possible depth as well as request bytes before invoking the engine.
    let groups = query
        .bytes()
        .filter(|byte| matches!(byte, b'(' | b','))
        .take(129)
        .count();
    let conditions = query
        .split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_'))
        .filter(|word| {
            ["and", "or", "not"]
                .iter()
                .any(|operator| word.eq_ignore_ascii_case(operator))
        })
        .take(129)
        .count();
    if groups > 128 || conditions > 128 {
        return Err(ApiError::too_large("BQL query is too complex"));
    }
    let csv = match text(params, "format") {
        None | Some("json") => false,
        Some("csv") => true,
        _ => return Err(ApiError::bad("Format must be json or csv")),
    };
    let (limit, offset) = params.page(100, MAX_QUERY_ROWS)?;
    let view = state.view()?;
    let result = openbeans_core::run_query(&view.ledger, query)
        .map_err(|error| ApiError::bad(error.to_string()))?;
    let rows = &result.rows[offset.min(result.rows.len())..];
    let rows = &rows[..limit.min(rows.len())];
    if csv {
        return csv_result(&result, rows);
    }
    Reply::json(QueryResponse {
        columns: &result.columns,
        rows: Rows(rows),
        total_count: result.rows.len(),
        limit,
        offset,
        engine: result.engine,
        elapsed_us: result.elapsed_us,
    })
}

#[derive(Serialize)]
struct QueryResponse<'a> {
    columns: &'a [QueryColumn],
    rows: Rows<'a>,
    total_count: usize,
    limit: usize,
    offset: usize,
    engine: QueryEngine,
    elapsed_us: u64,
}

struct Rows<'a>(&'a [Vec<QueryValue>]);

impl Serialize for Rows<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.0.iter().map(|row| Row(row)))
    }
}

struct Row<'a>(&'a [QueryValue]);

impl Serialize for Row<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.0.iter().map(Cell))
    }
}

struct Cell<'a>(&'a QueryValue);

impl Serialize for Cell<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.0 {
            QueryValue::Null => serializer.serialize_none(),
            QueryValue::Boolean(value) => serializer.serialize_bool(*value),
            QueryValue::Integer(value) => serializer.collect_str(value),
            QueryValue::Number(value) => value.serialize(serializer),
            QueryValue::Text(value) => value.serialize(serializer),
            QueryValue::Date(value) => value.serialize(serializer),
            QueryValue::Amount(value) => value.serialize(serializer),
            QueryValue::Inventory(value) => value.serialize(serializer),
            QueryValue::TextSet(value) => value.serialize(serializer),
        }
    }
}

fn csv_result(result: &QueryResult, rows: &[Vec<QueryValue>]) -> ApiResult<Reply> {
    let mut output = Vec::new();
    csv_record(
        &mut output,
        result
            .columns
            .iter()
            .map(|column| Cow::Borrowed(column.name.as_str())),
    )?;
    for row in rows {
        csv_record(&mut output, row.iter().map(csv_cell))?;
    }
    Ok(Reply::bytes("text/csv; charset=utf-8", output))
}

fn csv_cell(cell: &QueryValue) -> Cow<'_, str> {
    match cell {
        QueryValue::Null => Cow::Borrowed(""),
        QueryValue::Text(value) => Cow::Borrowed(value),
        QueryValue::Boolean(true) => Cow::Borrowed("true"),
        QueryValue::Boolean(false) => Cow::Borrowed("false"),
        QueryValue::Integer(value) => Cow::Owned(value.to_string()),
        QueryValue::Number(value) => Cow::Owned(value.to_string()),
        QueryValue::Date(value) => Cow::Owned(value.to_string()),
        QueryValue::Amount(value) => Cow::Owned(format!("{} {}", value.number, value.commodity)),
        QueryValue::Inventory(value) => {
            use std::fmt::Write;
            let mut field = String::new();
            for (commodity, amount) in value {
                if !field.is_empty() {
                    field.push_str(", ");
                }
                let _ = write!(&mut field, "{amount} {commodity}");
            }
            Cow::Owned(field)
        }
        QueryValue::TextSet(value) => Cow::Owned(value.join(", ")),
    }
}

fn csv_record<'a>(
    output: &mut Vec<u8>,
    fields: impl Iterator<Item = Cow<'a, str>>,
) -> ApiResult<()> {
    for (index, field) in fields.enumerate() {
        let field = scrub(&field);
        let quotes = field.bytes().filter(|byte| *byte == b'"').count();
        let quoted = field.is_empty() || quotes > 0 || field.contains([',', '\n', '\r']);
        let overhead = 2 * usize::from(quoted) + usize::from(index != 0);
        if output
            .len()
            .saturating_add(field.len())
            .saturating_add(quotes)
            .saturating_add(overhead)
            > MAX_CSV_SIZE - 2
        {
            return Err(ApiError::too_large(
                "CSV page is too large; lower the page limit",
            ));
        }
        if index != 0 {
            output.push(b',');
        }
        if quoted {
            output.push(b'"');
            for byte in field.bytes() {
                output.push(byte);
                if byte == b'"' {
                    output.push(byte);
                }
            }
            output.push(b'"');
        } else {
            output.extend_from_slice(field.as_bytes());
        }
    }
    output.extend_from_slice(b"\r\n");
    Ok(())
}
