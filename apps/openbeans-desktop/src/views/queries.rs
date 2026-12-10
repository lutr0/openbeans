use std::{borrow::Cow, cell::RefCell, fmt::Write, rc::Rc};

use openbeans_core::query::{QueryColumn, QueryError, QueryResult, QueryType, QueryValue};
use openbeans_core::{Decimal, Entry, Query, run_query};
use rune::{
    El, FileDialogOptions, GrowthSpec, Key, TextEdit, TextStyle, Tx, col, el, row, text_input,
};
use rune_kit::ScrollBar;

use crate::{
    charts::{fmt_fiat, is_fiat},
    dataset::display_path,
    state::{Beans, Workspace},
    theme::{self, Palette},
    ui::{button, card, count, label, mono, primary_button, scroll, strong},
};

const EDIT_STYLE: TextStyle = theme::mono(13.0, 400.0).lh(20.0);
const ROW_HEIGHT: f32 = 33.0;
const SAVED_HEIGHT: f32 = 46.0;

#[derive(Default)]
pub struct QueriesUi {
    editor: TextEdit,
    selected: Option<Selection>,
    run: Option<Execution>,
    serial: u64,
    saved: RefCell<Saved>,
}

struct Selection {
    name: String,
    entry_order: i64,
}

struct Execution {
    revision: u64,
    text: String,
    result: Result<Rc<QueryResult>, QueryError>,
}

#[derive(Default)]
struct Saved {
    revision: Option<u64>,
    entries: Vec<usize>,
}

impl Saved {
    fn update(&mut self, s: &Beans) {
        if self.revision != Some(s.data.revision) {
            self.entries.clear();
            self.entries.extend(
                s.data
                    .ledger
                    .entries
                    .iter()
                    .enumerate()
                    .filter_map(|(i, entry)| matches!(entry, Entry::Query(_)).then_some(i)),
            );
            self.revision = Some(s.data.revision);
        }
    }

    fn query<'a>(&self, s: &'a Beans, i: usize) -> &'a Query {
        let Entry::Query(query) = &s.data.ledger.entries[self.entries[i]] else {
            unreachable!("saved query index");
        };
        query
    }
}

pub fn open(s: &mut Beans, name: &str) {
    let saved = {
        let mut index = s.queries.saved.borrow_mut();
        index.update(s);
        (0..index.entries.len())
            .map(|i| index.query(s, i))
            .find(|query| query.name == name)
            .map(|query| (query.entry_order, query.query_string.clone()))
    };
    if let Some((entry_order, sql)) = saved {
        load(s, name.to_owned(), entry_order, sql);
    }
}

fn load(s: &mut Beans, name: String, entry_order: i64, sql: String) {
    s.go(Workspace::Queries);
    s.queries.selected = Some(Selection { name, entry_order });
    s.queries.editor = TextEdit::new(sql);
    run(s);
}

fn run(s: &mut Beans) {
    s.data.ensure_full_ledger();
    let sql = &s.queries.editor.text;
    s.queries.run = Some(Execution {
        revision: s.data.revision,
        text: sql.clone(),
        result: run_query(&s.data.ledger, sql).map(Rc::new),
    });
    s.queries.serial = s.queries.serial.wrapping_add(1);
}

pub fn view(s: &Beans, p: &Palette, width: f32) -> El {
    let count = {
        let mut saved = s.queries.saved.borrow_mut();
        saved.update(s);
        saved.entries.len()
    };
    let inset = if width < 640.0 { 14.0 } else { 22.0 };
    let width = (width - 2.0 * inset).max(0.0);
    let compact = width < 720.0;
    let side_width = if compact { 0.0 } else { 280.0 };
    let library = saved_queries(s, p, count, compact, side_width);
    let workbench = col()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .gap(12.0)
        .child(editor(s, p))
        .child(results(
            s,
            p,
            (width - side_width - if compact { 8.0 } else { 22.0 }).max(0.0),
        ));
    let body = if compact {
        col().child(library).child(workbench)
    } else {
        row().child(library).child(workbench)
    };
    col()
        .key("query-workspace")
        .grow(1.0)
        .min_h(0.0)
        .min_w(0.0)
        .w_full()
        .padding(inset)
        .gap(14.0)
        .child(
            col()
                .gap(3.0)
                .child(mono("RESEARCH / NATIVE BQL", 10.0, p.accent))
                .child(strong("Query workbench", 27.0, p.ink)),
        )
        .child(body.grow(1.0).min_h(0.0).min_w(0.0).gap(14.0))
}

fn saved_queries(s: &Beans, p: &Palette, total: usize, compact: bool, width: f32) -> El {
    let heading = row()
        .justify_between()
        .center_y()
        .child(strong("Saved queries", 14.0, p.ink))
        .child(mono(count(total), 11.0, p.accent));
    let library = card(p).key("saved-queries").min_w(0.0).min_h(0.0).gap(9.0);
    if compact {
        if total == 0 {
            return library.child(heading).child(label(
                "No saved queries in this ledger.",
                12.0,
                p.secondary,
            ));
        }
        let pal = *p;
        let tabs = row()
            .key("saved-query-tabs")
            .gap(5.0)
            .virtual_cols(
                total,
                204.0,
                |_: &Beans, i| i.to_string().into(),
                move |s: &Beans, i| saved_query(s, &pal, i).w(199.0),
            )
            .virtual_rows_version(s.data.revision);
        return library.child(heading).child(
            row()
                .key("saved-query-strip")
                .w_full()
                .h(SAVED_HEIGHT + 4.0)
                .scroll_x()
                .scroll_edge_fade(14.0)
                .child(tabs)
                .scroll_bar_styled(p.scroll_bar().horizontal()),
        );
    }
    let library = library
        .w(width)
        .h_full()
        .child(heading)
        .child(label("From your Beancount sources", 11.0, p.secondary).truncate());
    if total == 0 {
        return library.child(label("No saved queries in this ledger.", 12.0, p.secondary));
    }
    let pal = *p;
    library.child(scroll(
        p,
        "saved-query-scroll",
        col()
            .key("saved-query-list")
            .growth(GrowthSpec::default())
            .virtual_rows(
                total,
                SAVED_HEIGHT,
                |_: &Beans, i| i.to_string().into(),
                move |s: &Beans, i| saved_query(s, &pal, i),
            )
            .virtual_rows_version(s.data.revision),
    ))
}

fn saved_query(s: &Beans, p: &Palette, i: usize) -> El {
    let index = s.queries.saved.borrow();
    let query = index.query(s, i);
    let name = query.name.clone();
    let entry_order = query.entry_order;
    let active = s
        .queries
        .selected
        .as_ref()
        .is_some_and(|selected| selected.entry_order == entry_order && selected.name == name);
    row()
        .key(format!("saved-query-{i}"))
        .role("button")
        .focusable(true)
        .press_on_return()
        .checked(active)
        .label(&name)
        .cursor(rune::Cursor::Pointer)
        .h(SAVED_HEIGHT)
        .center_y()
        .gap(10.0)
        .px(8.0)
        .radius(6.0)
        .fill(if active { p.tint } else { p.surface })
        .hover_fill(if active { p.tint } else { p.surface2 })
        .focus_ring(1.0, 1.0, p.blue)
        .child(mono(
            format!("{:02}", i + 1),
            10.0,
            if active { p.accent } else { p.muted },
        ))
        .child(
            strong(&name, 12.0, if active { p.accent } else { p.ink })
                .max_lines(2)
                .grow(1.0),
        )
        .on_press(move |s: &mut Beans| {
            let sql = s.data.ledger.entries.iter().find_map(|entry| match entry {
                Entry::Query(q) if q.entry_order == entry_order && q.name == name => {
                    Some(q.query_string.clone())
                }
                _ => None,
            });
            if let Some(sql) = sql {
                load(s, name.clone(), entry_order, sql);
            }
        })
}

fn editor(s: &Beans, p: &Palette) -> El {
    let title = s
        .queries
        .selected
        .as_ref()
        .map_or("Untitled query", |query| query.name.as_str());
    let input = rune::auto_grow(
        text_input(&s.queries.editor, EDIT_STYLE)
            .key("bql-editor")
            .label("BQL query")
            .w_full()
            .min_w(0.0)
            .color(p.ink)
            .caret(p.accent, p.tint)
            .placeholder("SELECT date, payee, narration FROM transactions", p.muted)
            .on_edit(|s: &mut Beans| &mut s.queries.editor)
            .on_submit(|s: &mut Beans, _| s.queries.editor.insert("\n"))
            .on_key_preview(|s: &mut Beans, ev, _| {
                if ev.key == Key::Enter
                    && (ev.mods.cmd || ev.mods.ctrl)
                    && !s.queries.editor.text.trim().is_empty()
                {
                    run(s);
                    true
                } else {
                    false
                }
            }),
        3,
        6,
    );
    card(p)
        .min_w(0.0)
        .gap(10.0)
        .child(
            row()
                .center_y()
                .justify_between()
                .gap(6.0)
                .child(strong(title, 15.0, p.ink).truncate())
                .child(mono("BQL", 10.0, p.accent)),
        )
        .child(
            col()
                .min_w(0.0)
                .padding(9.0)
                .radius(5.0)
                .fill(p.canvas)
                .border(1.0, p.hairline)
                .focus_visible_within_ring(1.0, 1.0, p.blue)
                .child(input),
        )
        .child(
            row()
                .center_y()
                .gap(10.0)
                .child(
                    primary_button(p, "run-bql", "Run Query")
                        .disabled(s.queries.editor.text.trim().is_empty())
                        .on_press(run),
                )
                .child(mono("All ledger dates · Ctrl / ⌘ + Enter", 10.0, p.secondary).truncate()),
        )
}

fn results(s: &Beans, p: &Palette, width: f32) -> El {
    let panel = col()
        .key("query-results-panel")
        .fill(p.surface)
        .radius(7.0)
        .border(1.0, p.hairline)
        .min_w(0.0)
        .min_h(0.0)
        .grow(1.0);
    let heading = row()
        .px(12.0)
        .py(8.0)
        .center_y()
        .gap(8.0)
        .child(strong("Results", 14.0, p.ink));
    let Some(execution) = &s.queries.run else {
        return panel
            .child(heading)
            .child(empty(p, "Run a BQL statement to see its results."));
    };
    if execution.revision != s.data.revision {
        return panel.child(heading).child(empty(
            p,
            "The ledger changed. Run the query to refresh results.",
        ));
    }
    let changed = execution.text != s.queries.editor.text;
    let result = match &execution.result {
        Ok(result) => result,
        Err(error) => {
            return panel.child(heading).child(
                col()
                    .gap(6.0)
                    .padding(12.0)
                    .child(strong("Query could not run", 13.0, p.red))
                    .child(mono(error.to_string(), 12.0, p.ink).wrap_anywhere())
                    .children(
                        changed
                            .then(|| label("Run again to check your changes.", 12.0, p.secondary)),
                    ),
            );
        }
    };
    let heading = heading
        .child(
            mono(
                format!("Native BQL · {}", latency(result.elapsed_us)),
                10.0,
                p.green,
            )
            .truncate(),
        )
        .child(el().grow(1.0))
        .child(button(p, "export-csv", "Export CSV", false).on_press_tx(export));
    let total = result.rows.len();
    let status = row()
        .gap(8.0)
        .center_y()
        .px(12.0)
        .py(6.0)
        .child(mono(
            format!(
                "{} {}",
                count(total),
                if total == 1 { "row" } else { "rows" }
            ),
            10.0,
            p.secondary,
        ))
        .children(changed.then(|| {
            label(
                "Showing the previous run. Run again to update.",
                11.0,
                p.amber,
            )
            .truncate()
        }));
    panel
        .child(heading)
        .child(status)
        .child(result_table(s, p, result, width))
}

fn empty(p: &Palette, message: &str) -> El {
    col()
        .grow(1.0)
        .min_h(0.0)
        .padding(14.0)
        .child(label(message, 13.0, p.secondary).wrap())
}

fn result_table(s: &Beans, p: &Palette, result: &Rc<QueryResult>, width: f32) -> El {
    let mut sizes: Vec<f32> = result.columns.iter().map(column_width).collect();
    let natural_width = sizes.iter().sum::<f32>() + 12.0;
    let extra = (width - natural_width).max(0.0) / sizes.len().max(1) as f32;
    for size in &mut sizes {
        *size += extra;
    }
    let sizes = Rc::new(sizes);
    let header = table_line(p, 30.0, p.surface2).sticky_top(0.0).children(
        result
            .columns
            .iter()
            .zip(sizes.iter())
            .map(|(column, &size)| {
                table_cell(
                    mono(&column.name, 11.0, p.secondary),
                    size,
                    numeric(column.data_type),
                )
            }),
    );
    let pal = *p;
    let total = result.rows.len();
    let result = Rc::clone(result);
    let body = col()
        .key("query-result-rows")
        .growth(GrowthSpec::default())
        .virtual_rows(
            total,
            ROW_HEIGHT,
            |_: &Beans, i| i.to_string().into(),
            move |_: &Beans, i| result_row(&pal, &result, i, sizes.as_slice()),
        )
        .virtual_rows_version(s.queries.serial);
    let content = col()
        .min_w(width.max(natural_width))
        .child(header)
        .child(if total == 0 {
            empty(p, "No rows matched this query.")
        } else {
            body
        });
    let bar = p.scroll_bar();
    col()
        .key(format!("query-result-scroll-{}", s.queries.serial))
        .grow(1.0)
        .min_h(0.0)
        .min_w(0.0)
        .scroll_xy()
        .child(content)
        .scroll_bars_xy_styled(bar, bar.horizontal())
}

fn result_row(p: &Palette, result: &QueryResult, i: usize, widths: &[f32]) -> El {
    let fill = if i.is_multiple_of(2) {
        p.surface
    } else {
        p.canvas
    };
    table_line(p, ROW_HEIGHT, fill).children(
        result.rows[i]
            .iter()
            .zip(&result.columns)
            .zip(widths)
            .map(|((value, column), &width)| {
                let value_is_null = matches!(value, QueryValue::Null);
                let text = value_text(value, Output::Display);
                table_cell(
                    mono(text, 11.0, if value_is_null { p.muted } else { p.ink }).selectable(true),
                    width,
                    numeric(column.data_type),
                )
            }),
    )
}

fn table_line(p: &Palette, height: f32, fill: rune::Color) -> El {
    row()
        .h(height)
        .w_full()
        .center_y()
        .px(6.0)
        .fill(fill)
        .border_sides([0.0, 0.0, 1.0, 0.0], p.hairline)
}

fn table_cell(text: El, width: f32, align_end: bool) -> El {
    let cell = row()
        .w(width)
        .min_w(width)
        .px(7.0)
        .center_y()
        .child(text.truncate());
    if align_end { cell.justify_end() } else { cell }
}

fn numeric(kind: QueryType) -> bool {
    matches!(
        kind,
        QueryType::Integer | QueryType::Number | QueryType::Amount | QueryType::Inventory
    )
}

fn column_width(column: &QueryColumn) -> f32 {
    let width: f32 = match column.data_type {
        QueryType::Integer | QueryType::Boolean => 74.0,
        QueryType::Date | QueryType::Number => 116.0,
        QueryType::Amount | QueryType::Inventory => 178.0,
        QueryType::Text | QueryType::TextSet | QueryType::Null => 234.0,
    };
    width.max((column.name.chars().count() as f32 * 7.0 + 18.0).min(340.0))
}

#[derive(Clone, Copy)]
enum Output {
    Display,
    Csv,
}

fn value_text(value: &QueryValue, output: Output) -> Cow<'_, str> {
    match value {
        QueryValue::Null => Cow::Borrowed(match output {
            Output::Display => "NULL",
            Output::Csv => "",
        }),
        QueryValue::Boolean(value) => Cow::Borrowed(if *value { "true" } else { "false" }),
        QueryValue::Integer(value) => value.to_string().into(),
        QueryValue::Number(value) => value.to_string().into(),
        QueryValue::Text(value) => Cow::Borrowed(value),
        QueryValue::Date(value) => value.to_string().into(),
        QueryValue::Amount(value) => {
            let mut text = String::new();
            write_amount(&mut text, value.number, &value.commodity, output);
            text.into()
        }
        QueryValue::Inventory(values) => {
            let mut text = String::new();
            for (commodity, amount) in values {
                if !text.is_empty() {
                    text.push_str(", ");
                }
                write_amount(&mut text, *amount, commodity, output);
            }
            text.into()
        }
        QueryValue::TextSet(values) => values.join(", ").into(),
    }
}

fn write_amount(text: &mut String, value: Decimal, commodity: &str, output: Output) {
    if matches!(output, Output::Display) && is_fiat(commodity) {
        write!(text, "{} {commodity}", fmt_fiat(value))
    } else {
        write!(text, "{value} {commodity}")
    }
    .expect("writing into a string is infallible");
}

fn export(s: &mut Beans, tx: &mut Tx) {
    let Some(result) = s
        .queries
        .run
        .as_ref()
        .filter(|run| run.revision == s.data.revision)
        .and_then(|run| run.result.as_ref().ok())
    else {
        return;
    };
    let result = Rc::clone(result);
    let options = FileDialogOptions {
        title: "Export query results".into(),
        file_name: Some("query-results.csv".into()),
        add_to_recent: false,
        ..FileDialogOptions::new().filter("Comma-separated values", &["csv"])
    };
    tx.save_file(options, move |s: &mut Beans, picked, _| match picked {
        Ok(Some(path)) => {
            match csv::Writer::from_path(&path).and_then(|writer| write_csv(writer, &result)) {
                Ok(()) => s.toast(format!(
                    "Exported {} rows to {}",
                    count(result.rows.len()),
                    display_path(&path)
                )),
                Err(error) => s.toast(format!("Could not export CSV: {error}")),
            }
        }
        Ok(None) => {}
        Err(error) => s.toast(format!("Could not open Save dialog: {error}")),
    });
}

fn write_csv(
    mut writer: csv::Writer<impl std::io::Write>,
    result: &QueryResult,
) -> Result<(), csv::Error> {
    writer.write_record(result.columns.iter().map(|column| column.name.as_str()))?;
    let mut record = csv::StringRecord::new();
    for row in &result.rows {
        record.clear();
        for value in row {
            record.push_field(&value_text(value, Output::Csv));
        }
        writer.write_record(&record)?;
    }
    writer.flush()?;
    Ok(())
}

pub(super) fn latency(micros: u64) -> String {
    match micros {
        0..=99 => format!("{micros} µs"),
        100..=999 => format!("{:.2} ms", micros as f64 / 1_000.0),
        1_000..=999_999 => format!("{:.1} ms", micros as f64 / 1_000.0),
        _ => format!("{:.2} s", micros as f64 / 1_000_000.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openbeans_core::query::QueryEngine;

    #[test]
    fn query_display_rounds_fiat_but_csv_preserves_exact_financial_values() {
        let result = QueryResult {
            columns: [
                ("description", QueryType::Text),
                ("spend", QueryType::Amount),
                ("total", QueryType::Inventory),
                ("raw_price", QueryType::Number),
                ("missing", QueryType::Null),
            ]
            .into_iter()
            .map(|(name, data_type)| QueryColumn {
                name: name.into(),
                data_type,
            })
            .collect(),
            rows: vec![vec![
                QueryValue::Text("Café, \"receipt\"\nSecond line".into()),
                QueryValue::Amount(openbeans_core::Amount {
                    number: "210.6".parse().unwrap(),
                    commodity: "USD".into(),
                }),
                QueryValue::Inventory(
                    [
                        ("VTSAX".into(), "0.0123456789".parse().unwrap()),
                        ("USD".into(), "12.345".parse().unwrap()),
                        ("CAD".into(), "-0.60".parse().unwrap()),
                    ]
                    .into_iter()
                    .collect(),
                ),
                QueryValue::Number("0.12345678".parse().unwrap()),
                QueryValue::Null,
            ]],
            elapsed_us: 0,
            engine: QueryEngine::Builtin,
        };
        assert_eq!(
            value_text(&result.rows[0][1], Output::Display),
            "210.60 USD"
        );
        assert_eq!(
            value_text(&result.rows[0][2], Output::Display),
            "−0.60 CAD, 12.35 USD, 0.0123456789 VTSAX"
        );
        assert_eq!(
            value_text(&result.rows[0][3], Output::Display),
            "0.12345678"
        );
        let mut bytes = Vec::new();
        write_csv(csv::Writer::from_writer(&mut bytes), &result).unwrap();
        let mut reader = csv::Reader::from_reader(bytes.as_slice());
        assert_eq!(
            reader.headers().unwrap().iter().collect::<Vec<_>>(),
            ["description", "spend", "total", "raw_price", "missing"]
        );
        let rows = reader.records().collect::<Result<Vec<_>, _>>().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0].iter().collect::<Vec<_>>(),
            [
                "Café, \"receipt\"\nSecond line",
                "210.6 USD",
                "-0.6 CAD, 12.345 USD, 0.0123456789 VTSAX",
                "0.12345678",
                ""
            ],
        );
    }
}
