use std::fs;

use chrono::NaiveDate;
use openbeans_core::{
    Decimal, Entry, EntryCounts, PriceStatus, Severity, book, generate_demo, holdings_at, load,
    parse_text, run_query,
};

fn d(value: &str) -> Decimal {
    value.parse().unwrap()
}
fn day(value: &str) -> NaiveDate {
    value.parse().unwrap()
}

#[test]
fn loads_every_directive_with_exact_source_and_books_costs() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("main.beancount");
    fs::create_dir(dir.path().join("years")).unwrap();
    let included = dir.path().join("years/2015.beancount");
    let raw = concat!(
        "2015-01-02 * \"Broker\" \"Buy stock; first lot\" #invest ^contract ; verbatim\r\n",
        "  invoice: \"A-1\"\r\n",
        "  ! Assets:Broker  2 VTI {10.00 USD, 2015-01-02, \"first\"} @ 11 USD\r\n",
        "    desk: \"Chicago\"\r\n",
        "  Assets:Cash\r\n",
    );
    fs::write(&included, raw).unwrap();
    fs::write(&path, concat!(
        "option \"title\" \"Local Example\"\n",
        "option \"operating_currency\" \"USD\"\n",
        "plugin \"beancount.plugins.auto_accounts\" \"demo\"\n",
        "2015-01-01 commodity VTI\n",
        "2015-01-01 open Assets:Cash USD,CAD\n",
        "2015-01-01 open Assets:Broker VTI \"FIFO\"\n",
        "2015-01-01 open Equity:Opening USD\n",
        "2015-01-01 open Assets:Legacy\n",
        "2015-01-01 * \"Initial funds\"\n  Assets:Cash  30.00 USD\n  Equity:Opening\n",
        "pushtag #scope\n",
        "pushmeta project: \"demo\"\n",
        "include \"years/*.beancount\"\n",
        "popmeta project:\n",
        "poptag #scope\n",
        "2015-01-03 balance Assets:Broker 2 VTI\n",
        "2015-01-03 price VTI 12.50 USD\n",
        "2015-01-03 note Assets:Broker \"Statement reconciled\" #tax ^statement\n",
        "2015-01-03 document Assets:Broker \"statement.pdf\" #tax ^statement\n",
        "2015-01-03 event \"city\" \"Chicago\"\n",
        "2015-01-03 query \"Journal\" \"JOURNAL\"\n",
        "2015-01-03 custom \"budget\" Expenses:Food \"monthly\" 300 USD\n",
        "2015-01-03 pad Assets:Legacy Equity:Opening\n",
        "2015-01-04 balance Assets:Legacy 0 USD\n",
        "2015-01-04 close Assets:Legacy\n",
        "2015-01-04 * \"Convert cash\"\n  Assets:Cash  -7 CAD @@ 6 USD\n  Equity:Opening  6 USD\n",
    )).unwrap();
    let ledger = load(path);
    assert_eq!(ledger.manifest.len(), 2);
    assert_eq!(
        ledger.counts,
        EntryCounts {
            transaction: 3,
            balance: 2,
            open: 4,
            close: 1,
            commodity: 1,
            custom: 1,
            document: 1,
            event: 1,
            note: 1,
            pad: 1,
            price: 1,
            query: 1,
            total: 18,
        }
    );
    assert_eq!(ledger.plugins[0].config.as_deref(), Some("demo"));
    let trade = ledger
        .transactions()
        .find(|txn| txn.payee.as_deref() == Some("Broker"))
        .unwrap();
    assert_eq!(trade.span.file, included);
    assert_eq!(
        (
            trade.span.line,
            trade.span.end_line,
            trade.span.raw_text.as_str()
        ),
        (1, 5, raw)
    );
    assert!(trade.tags.iter().any(|tag| tag == "invest"));
    assert_eq!(trade.links, ["contract"]);
    assert!(trade.metadata.iter().any(|(key, _)| key == "invoice"));
    let stock = &trade.postings[0];
    assert_eq!(stock.metadata.len(), 1);
    assert_eq!(stock.flag, Some('!'));
    let cost = stock.cost.as_ref().unwrap();
    assert_eq!(cost.unit_cost.as_ref().unwrap().number, d("10"));
    assert_eq!(
        (cost.date, cost.label.as_deref()),
        (Some(day("2015-01-02")), Some("first"))
    );
    let price = stock.price.as_ref().unwrap();
    assert_eq!((price.amount.number, price.is_total), (d("11"), false));
    let cash = &trade.postings[1];
    assert!(cash.inferred);
    assert_eq!(cash.units.as_ref().unwrap().number, d("-20"));
    assert_eq!(cash.running_balance, Some(d("10")));
    let balance = ledger
        .entries
        .iter()
        .find_map(|entry| match entry {
            Entry::Balance(balance) if balance.account == "Assets:Broker" => Some(balance),
            _ => None,
        })
        .unwrap()
        .status
        .as_ref()
        .unwrap();
    assert!(balance.passed);
    assert_eq!((balance.actual, balance.delta), (d("2"), Decimal::ZERO));
    let holdings = holdings_at(&ledger, day("2015-01-02"));
    let holding = holdings.iter().find(|lot| lot.commodity == "VTI").unwrap();
    assert_eq!(
        holding
            .value(&ledger.prices, "USD", day("2015-01-02"))
            .unwrap(),
        PriceStatus::Missing
    );
    assert_eq!(
        holding
            .value(&ledger.prices, "USD", day("2015-01-03"))
            .unwrap(),
        PriceStatus::Priced(d("25"))
    );
    let conversion = ledger
        .transactions()
        .find(|txn| txn.narration == "Convert cash")
        .unwrap();
    assert!(conversion.postings[0].price.as_ref().unwrap().is_total);
}

#[test]
fn booking_interpolates_by_commodity_and_asserts_start_of_day() {
    let mut ledger = parse_text(
        "fixture.beancount",
        concat!(
            "2015-01-01 open Assets:Cash USD,CAD\n",
            "2015-01-01 open Equity:Opening\n",
            "2015-01-02 * \"Opening balances\"\n  Assets:Cash 100.00 USD\n  Assets:Cash 20.00 CAD\n  Equity:Opening\n",
            "2015-01-03 * \"Tomorrow's balance\"\n  Assets:Cash 5.00 USD\n  Equity:Opening\n",
            "2015-01-03 balance Assets:Cash 101.00 USD\n",
            "2015-01-04 balance Assets:Cash 105.00 USD\n",
            "2015-01-05 * \"Imbalanced\"\n  Assets:Cash 1.00 USD\n  Equity:Opening -0.99 USD\n",
        ),
    );
    book(&mut ledger);
    let opening = ledger.transactions().next().unwrap();
    let mut inferred: Vec<_> = opening
        .postings
        .iter()
        .filter(|p| p.inferred)
        .map(|p| p.units.as_ref().unwrap())
        .map(|a| (a.commodity.as_str(), a.number))
        .collect();
    inferred.sort_unstable();
    assert_eq!(inferred, [("CAD", d("-20")), ("USD", d("-100"))]);
    let assertions: Vec<_> = ledger
        .entries
        .iter()
        .filter_map(|entry| match entry {
            Entry::Balance(balance) => balance.status.as_ref(),
            _ => None,
        })
        .collect();
    assert_eq!(
        (
            assertions[0].actual,
            assertions[0].delta,
            assertions[0].passed
        ),
        (d("100"), d("-1"), false)
    );
    assert!(assertions[1].passed);
    assert_eq!(
        ledger
            .diagnostics
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .count(),
        2,
        "{:?}",
        ledger.diagnostics
    );
}

#[test]
fn full_demo_matches_all_counts_and_executes_saved_queries() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = load(generate_demo(dir.path()).unwrap());
    assert_eq!(ledger.manifest.len(), 17);
    assert_eq!(
        ledger.counts,
        EntryCounts {
            transaction: 24_087,
            balance: 375,
            custom: 313,
            open: 311,
            price: 138,
            note: 95,
            query: 8,
            close: 6,
            total: 25_333,
            ..EntryCounts::default()
        }
    );
    assert_eq!(ledger.entries.first().unwrap().date(), day("2015-01-01"));
    assert_eq!(ledger.entries.last().unwrap().date(), day("2026-12-10"));
    assert!(
        ledger
            .diagnostics
            .iter()
            .all(|d| d.severity != Severity::Error),
        "{:?}",
        ledger.diagnostics.iter().take(12).collect::<Vec<_>>()
    );
    for entry in &ledger.entries {
        match entry {
            Entry::Balance(balance) => assert!(
                balance.status.as_ref().unwrap().passed,
                "{} {}",
                balance.date,
                balance.account
            ),
            Entry::Query(query) => {
                let result = run_query(&ledger, &query.query_string)
                    .unwrap_or_else(|e| panic!("{}: {e}", query.name));
                assert!(!result.rows.is_empty(), "{} produced no rows", query.name);
            }
            _ => {}
        }
    }
}
