use std::collections::{BTreeMap, BTreeSet};
use std::fs;

use chrono::{Datelike, NaiveDate};
use openbeans_core::{AccountType, Decimal, book, generate_demo, load, parse_text};
use openbeans_store::{
    AccountTimelineItem, ConversionMode, IndexCache, JournalFilter, LedgerStore, OmniboxHit, Store,
};

fn d(input: &str) -> Decimal {
    input.parse().unwrap()
}
fn day(input: &str) -> NaiveDate {
    input.parse().unwrap()
}

#[test]
fn journal_filters_exact_signed_amounts_on_the_same_posting_and_deduplicates() {
    let text = concat!(
        "2015-01-01 open Assets:Cash USD\n",
        "2015-01-01 open Expenses:Food:Groceries USD\n",
        "2015-01-01 open Expenses:Food:Snacks USD\n",
        "2015-01-01 open Expenses:Foodie USD\n",
        "2015-01-02 ! \"Café Market\" \"Split purchase (tagged)\" #family ^receipt\n",
        "  Expenses:Food:Groceries 9007199254740992.01 USD\n",
        "  Expenses:Food:Snacks 9007199254740992.01 USD\n",
        "  Assets:Cash\n",
        "2015-01-02 * \"Café Market\" \"Next cent\"\n",
        "  Expenses:Food:Groceries 9007199254740992.02 USD\n",
        "  Assets:Cash\n",
        "2015-01-03 * \"Tail diner\" \"Different account root\"\n",
        "  Expenses:Foodie 9007199254740992.01 USD\n",
        "  Assets:Cash\n",
    );
    let mut ledger = parse_text("fixture.beancount", text);
    book(&mut ledger);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("index.sqlite");
    let mut store = Store::open(&path).unwrap();
    store.ingest(&ledger).unwrap();
    drop(store);
    let store = Store::open(path).unwrap();
    let mut filter = JournalFilter {
        account_prefix: Some("Expenses:Food".into()),
        commodity: Some("USD".into()),
        amount_min: Some(d("9007199254740992.01")),
        amount_max: Some(d("9007199254740992.01")),
        ..JournalFilter::default()
    };
    let rows = store.query_journal_page(&filter, 20, 0).unwrap().rows;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].narration, "Split purchase (tagged)");
    filter.flag = Some('!');
    filter.date_from = Some(day("2015-01-02"));
    filter.date_to = Some(day("2015-01-02"));
    filter.tag = Some("family".into());
    filter.link = Some("receipt".into());
    filter.payee = Some("Café Market".into());
    filter.search_text = Some("cafe (\"tagged\")".into());
    assert_eq!(store.count_journal(&filter).unwrap().value, 1);
    assert_eq!(store.fetch_txn_ids(&filter).unwrap().value, [rows[0].id]);
    let detail = store
        .get_transaction_detail(rows[0].id)
        .unwrap()
        .value
        .unwrap();
    assert_eq!((detail.span.line, detail.span.end_line), (5, 8));
    assert!(detail.span.raw_text.ends_with("  Assets:Cash\n"));
    assert_eq!(
        detail.postings[2].running_balance,
        Some(d("-18014398509481984.02"))
    );
    assert!(detail.postings[2].inferred);
    filter.amount_min = Some(d("-18014398509481984.02"));
    filter.amount_max = filter.amount_min;
    assert_eq!(store.count_journal(&filter).unwrap().value, 0);
    filter.account_prefix = Some("Assets:Cash".into());
    assert_eq!(store.count_journal(&filter).unwrap().value, 1);
}

#[test]
fn books_and_indexes_high_precision_prices_costs_and_signed_amounts() {
    let mut ledger = parse_text(
        "broker.beancount",
        concat!(
            "2025-01-01 open Assets:US:Cash USD\n",
            "2025-01-01 open Assets:US:Broker VTI\n",
            "2025-01-02 price VTI 55.54838709677419 USD\n",
            "2025-01-02 * \"Unit price\"\n",
            "  Assets:US:Broker 31.000000000001 VTI @ 55.54838709677419 USD\n",
            "  Assets:US:Cash\n",
            "2025-01-03 * \"Unit cost\"\n",
            "  Assets:US:Broker 31.000000000001 VTI {55.54838709677419 USD}\n",
            "  Assets:US:Cash -1722.000000000055438387 USD\n",
            "2025-01-04 * \"Long broker literal\"\n",
            "  Assets:US:Cash 55.54838709677419354838 USD\n",
            "  Assets:US:Cash -55.548387096774193548 USD\n",
            "2025-01-05 * \"Adjacent broker literal\"\n",
            "  Assets:US:Cash 55.548387096774193549 USD\n",
            "  Assets:US:Cash -55.548387096774193549 USD\n",
            "2025-01-06 * \"Close costed position\"\n",
            "  Assets:US:Broker -31.000000000001 VTI {55.54838709677419 USD}\n",
            "  Assets:US:Cash\n",
        ),
    );
    book(&mut ledger);
    assert!(ledger.diagnostics.is_empty(), "{:?}", ledger.diagnostics);
    let mut store = Store::open_in_memory().unwrap();
    store.ingest(&ledger).unwrap();

    let timeline = store
        .account_journal_timeline(
            "Assets:US:Broker",
            day("2025-01-02"),
            day("2025-01-02"),
            "USD",
        )
        .unwrap();
    assert_eq!(
        timeline.summary.closing_balance.value,
        d("1722.000000000055438387")
    );

    for (number, narrations) in [
        ("-1722.000000000055438387", &["Unit cost", "Unit price"][..]),
        ("1722.000000000055438387", &["Close costed position"][..]),
        ("55.548387096774193548", &["Long broker literal"][..]),
        ("-55.548387096774193549", &["Adjacent broker literal"][..]),
    ] {
        let amount = d(number);
        let filter = JournalFilter {
            account_prefix: Some("Assets:US:Cash".into()),
            commodity: Some("USD".into()),
            amount_min: Some(amount),
            amount_max: Some(amount),
            ..JournalFilter::default()
        };
        let rows = store.query_journal_page(&filter, 20, 0).unwrap().rows;
        assert_eq!(
            rows.iter()
                .map(|row| row.narration.as_str())
                .collect::<Vec<_>>(),
            narrations
        );
    }
}

#[test]
fn full_index_journal_search_and_statements_tie_to_booked_postings() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = load(generate_demo(dir.path()).unwrap());
    let mut store = Store::open_in_memory().unwrap();
    store.ingest(&ledger).unwrap();
    let filter = JournalFilter::default();
    assert_eq!(store.count_journal(&filter).unwrap().value, 24_087);
    let ids = store.fetch_txn_ids(&filter).unwrap().value;
    assert_eq!(ids.len(), 24_087);
    let head = store.query_journal_page(&filter, 10, 0).unwrap().rows;
    let tail = store.query_journal_page(&filter, 10, 24_086).unwrap().rows;
    assert_eq!(head.iter().map(|row| row.id).collect::<Vec<_>>(), ids[..10]);
    assert_eq!(tail[0].id, ids[24_086]);
    assert_eq!(head[0].date, day("2026-12-10"));
    let early = JournalFilter {
        date_from: Some(day("2015-01-01")),
        date_to: Some(day("2015-01-01")),
        payee: Some("Trader Joe's".into()),
        commodity: Some("USD".into()),
        amount_min: Some(d("42.50")),
        amount_max: Some(d("42.50")),
        ..JournalFilter::default()
    };
    assert_eq!(store.count_journal(&early).unwrap().value, 1);
    let search = |query| store.omnibox_search(query, 20).unwrap().hits;
    assert!(search("cafe receipt").iter().any(
        |hit| matches!(hit, OmniboxHit::Transaction(row) if row.narration.contains("café receipt"))
    ));
    assert!(
        search("42.50")
            .iter()
            .any(|hit| matches!(hit, OmniboxHit::Transaction(_)))
    );
    assert!(
        search(">500")
            .iter()
            .any(|hit| matches!(hit, OmniboxHit::Transaction(_)))
    );
    assert!(
        search("Trader Joe's")
            .iter()
            .any(|hit| matches!(hit, OmniboxHit::Payee(name) if name == "Trader Joe's"))
    );
    assert!(
        search("groceries")
            .iter()
            .any(|hit| matches!(hit, OmniboxHit::Tag(tag) if tag == "groceries"))
    );
    assert!(
        search("Chase")
            .iter()
            .any(|hit| matches!(hit, OmniboxHit::Account(account) if account.contains("Chase")))
    );
    assert!(search("Monthly Spending by Category").iter().any(|hit| matches!(hit, OmniboxHit::SavedQuery { name, .. } if name == "Monthly Spending by Category")));

    let from = day("2024-04-17");
    let to = day("2024-07-03");
    let prior_to = from.pred_opt().unwrap();
    let prior_from = prior_to - (to - from);
    for types in [
        [AccountType::Assets, AccountType::Liabilities],
        [AccountType::Income, AccountType::Expenses],
    ] {
        let cumulative = types[0] == AccountType::Assets;
        let report = store.account_tree(&types, from, to, "USD", false).unwrap();
        for kind in types {
            let root = report
                .roots
                .iter()
                .find(|node| node.account == kind.as_str())
                .unwrap();
            for (start, end, actual) in [
                (from, to, &root.total),
                (prior_from, prior_to, &root.prior_total),
            ] {
                let mut expected = BTreeMap::<String, Decimal>::new();
                let mut dated = BTreeMap::<(NaiveDate, &str), Decimal>::new();
                for txn in ledger
                    .transactions()
                    .filter(|txn| txn.date <= end && (cumulative || txn.date >= start))
                {
                    let pricing_date = if cumulative {
                        end
                    } else {
                        let month = txn.date.month();
                        NaiveDate::from_ymd_opt(
                            txn.date.year() + if month == 12 { 1 } else { 0 },
                            month % 12 + 1,
                            1,
                        )
                        .unwrap()
                        .pred_opt()
                        .unwrap()
                        .min(end)
                    };
                    for posting in txn
                        .postings
                        .iter()
                        .filter(|p| AccountType::from_account(&p.account) == Some(kind))
                    {
                        let Some(amount) = &posting.units else {
                            continue;
                        };
                        let units = expected.entry(amount.commodity.clone()).or_default();
                        *units = units.checked_add(amount.number).unwrap();
                        let bucket = dated
                            .entry((pricing_date, amount.commodity.as_str()))
                            .or_default();
                        *bucket = bucket.checked_add(amount.number).unwrap();
                    }
                }
                expected.retain(|_, units| !units.is_zero());
                let mut valued = Decimal::ZERO;
                let mut missing = BTreeSet::new();
                for ((pricing_date, commodity), amount) in dated {
                    if amount.is_zero() {
                        continue;
                    }
                    if let Some(price) = ledger.prices.get(commodity, "USD", pricing_date) {
                        valued = valued
                            .checked_add(amount.checked_mul(price).unwrap())
                            .unwrap();
                    } else {
                        missing.insert(commodity);
                    }
                }
                assert_eq!(actual.units, expected, "{kind:?} through {end}");
                assert_eq!(actual.value, valued, "{kind:?} through {end}");
                assert_eq!(
                    actual.unpriced_commodities,
                    missing.len(),
                    "{kind:?} through {end}"
                );
            }
        }
    }

    let from = day("2026-01-01");
    let to = day("2026-12-10");
    let statement = store
        .account_tree(
            &[AccountType::Income, AccountType::Expenses],
            from,
            to,
            "USD",
            false,
        )
        .unwrap();
    let expenses = statement
        .roots
        .iter()
        .find(|node| node.account == "Expenses")
        .unwrap();
    let cashflow = store.monthly_cashflow_series(from, to, "USD").unwrap();
    let cashflow_expenses = cashflow
        .points
        .iter()
        .try_fold(Decimal::ZERO, |total, point| {
            total.checked_add(point.expenses)
        })
        .unwrap();
    assert_eq!(expenses.total.value, cashflow_expenses);
}

#[test]
fn persistent_cache_hit_invalidation_and_rebuild() {
    let dir = tempfile::tempdir().unwrap();
    let ledger_dir = dir.path().join("ledger");
    let cache_dir = dir.path().join("cache");
    fs::create_dir_all(ledger_dir.join("years")).unwrap();
    let root = ledger_dir.join("main.beancount");
    let year_2025 = ledger_dir.join("years/2025.beancount");
    fs::write(
        &root,
        concat!(
            "option \"operating_currency\" \"USD\"\n",
            "plugin \"beancount.plugins.implicit_prices\"\n",
            "2025-01-01 open Assets:Cash USD\n",
            "2025-01-01 open Expenses:Food USD\n",
            "include \"years/*.beancount\"\n",
        ),
    )
    .unwrap();
    fs::write(
        &year_2025,
        "2025-01-10 * \"Sweetgreen\" \"Lunch\"\n  Expenses:Food 12.50 USD\n  Assets:Cash\n",
    )
    .unwrap();

    // Cold build
    let cold = LedgerStore::open_or_build_cached(&root, Some(&cache_dir)).unwrap();
    assert!(!cold.metrics.cache_hit);
    assert!(cold.ledger.is_some());
    assert_eq!(cold.meta.counts.transaction, 1);
    assert_eq!(cold.meta.operating_currency, "USD");
    assert_eq!(cold.meta.manifest.len(), 2);
    assert!(!cold.meta.unsupported_warnings.is_empty());
    let cold_meta = cold.meta.clone();
    drop(cold);

    // Warm reopen
    let warm = LedgerStore::open_or_build_cached(&root, Some(&cache_dir)).unwrap();
    assert!(warm.metrics.cache_hit);
    assert!(warm.ledger.is_none());
    assert_eq!(warm.metrics.parse_us, 0);
    assert_eq!(warm.metrics.book_us, 0);
    assert_eq!(warm.metrics.index_us, 0);
    assert_eq!(warm.meta, cold_meta);
    assert_eq!(warm.store.read_cache_meta().unwrap().unwrap(), cold_meta);
    assert_eq!(
        warm.store
            .count_journal(&JournalFilter::default())
            .unwrap()
            .value,
        1
    );
    drop(warm);

    // Force rebuild even when unchanged
    let rebuilt = LedgerStore::rebuild_cache(&root, Some(&cache_dir)).unwrap();
    assert!(!rebuilt.metrics.cache_hit);
    assert_eq!(rebuilt.meta.counts.transaction, 1);
    drop(rebuilt);

    // Adding a file matching the include glob invalidates the cache
    let year_2026 = ledger_dir.join("years/2026.beancount");
    fs::write(
        &year_2026,
        "2026-01-15 * \"Corner Bakery\" \"Dinner\"\n  Expenses:Food 25.00 USD\n  Assets:Cash\n",
    )
    .unwrap();
    let invalidated = LedgerStore::open_or_build_cached(&root, Some(&cache_dir)).unwrap();
    assert!(!invalidated.metrics.cache_hit);
    assert_eq!(invalidated.meta.counts.transaction, 2);
    assert_eq!(invalidated.meta.manifest.len(), 3);
    assert_ne!(invalidated.meta.manifest_hash, cold_meta.manifest_hash);
    drop(invalidated);

    // Explicit invalidate + IndexCache API
    let cache = IndexCache::new(&cache_dir);
    cache.invalidate(&root).unwrap();
    let after_invalidate = cache.open_or_build(&root).unwrap();
    assert!(!after_invalidate.metrics.cache_hit);
    assert_eq!(after_invalidate.meta.counts.transaction, 2);
}

#[test]
fn incremental_update_on_full_demo_matches_full_rebuild_100_percent() {
    let dir = tempfile::tempdir().unwrap();
    let ledger_dir = dir.path().join("demo");
    let cache_dir = dir.path().join("cache");
    fs::create_dir_all(&ledger_dir).unwrap();
    let root = generate_demo(&ledger_dir).unwrap();

    // Build initial cached store
    let mut loaded = LedgerStore::open_or_build_cached(&root, Some(&cache_dir)).unwrap();
    assert!(!loaded.metrics.cache_hit);
    assert_eq!(loaded.meta.counts.transaction, 24_087);

    // Edit years/2026.beancount: append 1 new transaction
    let y2026 = ledger_dir.join("years/2026.beancount");
    let original = fs::read_to_string(&y2026).unwrap();
    let updated = format!(
        "{original}\n2026-12-10 * \"Portland Roasters\" \"Incremental espresso\" #specialty\n  Expenses:Food:Dining 6.50 USD\n  Assets:US:Chase:Checking\n"
    );
    fs::write(&y2026, &updated).unwrap();
    let edited_ledger = load(&root);

    // Apply incremental update to the existing persistent store
    let stats = loaded
        .store
        .apply_incremental_update(&edited_ledger)
        .unwrap();
    assert!(stats.incremental);
    assert_eq!(stats.added_txns, 1);
    assert_eq!(stats.removed_txns, 0);
    assert_eq!(stats.delta_txns, 1);
    assert_eq!(stats.affected_months, 1);
    assert_eq!(stats.transaction_count, 24_088);

    // Build a reference store from scratch via full ingest
    let mut reference = Store::open_in_memory().unwrap();
    reference.ingest(&edited_ledger).unwrap();

    // Verify 100% equivalence across journal pages, FTS5 omnibox, trees, and rollups
    let strip_ids = |rows: Vec<openbeans_store::JournalRow>| {
        rows.into_iter()
            .map(|r| {
                (
                    r.date,
                    r.entry_order,
                    r.flag,
                    r.payee,
                    r.narration,
                    r.accounts,
                    r.tags,
                    r.links,
                )
            })
            .collect::<Vec<_>>()
    };
    let strip_hits = |hits: Vec<OmniboxHit>| {
        hits.into_iter()
            .map(|hit| match hit {
                OmniboxHit::Transaction(r) => format!(
                    "T:{}:{}:{:?}:{}",
                    r.date, r.entry_order, r.payee, r.narration
                ),
                OmniboxHit::Account(a) => format!("A:{a}"),
                OmniboxHit::Payee(p) => format!("P:{p}"),
                OmniboxHit::Tag(t) => format!("G:{t}"),
                OmniboxHit::SavedQuery { name, query_string } => {
                    format!("Q:{name}:{query_string}")
                }
            })
            .collect::<Vec<_>>()
    };

    let filter = JournalFilter::default();
    assert_eq!(
        loaded.store.count_journal(&filter).unwrap().value,
        reference.count_journal(&filter).unwrap().value
    );
    for offset in [0, 50, 12_000, 24_080] {
        assert_eq!(
            strip_ids(
                loaded
                    .store
                    .query_journal_page(&filter, 25, offset)
                    .unwrap()
                    .rows
            ),
            strip_ids(
                reference
                    .query_journal_page(&filter, 25, offset)
                    .unwrap()
                    .rows
            ),
            "journal page mismatch at offset {offset}"
        );
    }

    for q in [
        "Portland Roasters",
        "specialty",
        "cafe receipt",
        "6.50",
        ">500",
        "Trader Joe's",
    ] {
        assert_eq!(
            strip_hits(loaded.store.omnibox_search(q, 20).unwrap().hits),
            strip_hits(reference.omnibox_search(q, 20).unwrap().hits),
            "omnibox mismatch for query {q:?}"
        );
    }

    let from = day("2026-01-01");
    let to = day("2026-12-10");
    assert_eq!(
        loaded
            .store
            .account_tree(&AccountType::ALL, from, to, "USD", false)
            .unwrap()
            .roots,
        reference
            .account_tree(&AccountType::ALL, from, to, "USD", false)
            .unwrap()
            .roots
    );
    assert_eq!(
        loaded
            .store
            .account_tree_with_mode(
                &[AccountType::Assets, AccountType::Liabilities],
                from,
                to,
                &ConversionMode::AtCost("USD".into()),
                false
            )
            .unwrap()
            .roots,
        reference
            .account_tree_with_mode(
                &[AccountType::Assets, AccountType::Liabilities],
                from,
                to,
                &ConversionMode::AtCost("USD".into()),
                false
            )
            .unwrap()
            .roots
    );
    assert_eq!(
        loaded
            .store
            .monthly_cashflow_series(from, to, "USD")
            .unwrap()
            .points,
        reference
            .monthly_cashflow_series(from, to, "USD")
            .unwrap()
            .points
    );
    assert_eq!(
        loaded
            .store
            .net_worth_series(from, to, "USD")
            .unwrap()
            .points,
        reference.net_worth_series(from, to, "USD").unwrap().points
    );
    assert_eq!(
        loaded
            .store
            .cashflow_sankey(from, to, "USD")
            .unwrap()
            .total_expenses,
        reference
            .cashflow_sankey(from, to, "USD")
            .unwrap()
            .total_expenses
    );
    assert_eq!(
        loaded.store.expense_treemap(from, to, "USD", 3).unwrap(),
        reference.expense_treemap(from, to, "USD", 3).unwrap()
    );
    assert_eq!(
        loaded
            .store
            .multi_year_comparison(
                &[AccountType::Income, AccountType::Expenses],
                &[],
                "USD",
                &ConversionMode::Market("USD".into()),
            )
            .unwrap()
            .rows,
        reference
            .multi_year_comparison(
                &[AccountType::Income, AccountType::Expenses],
                &[],
                "USD",
                &ConversionMode::Market("USD".into()),
            )
            .unwrap()
            .rows
    );

    // Reopening from persistent cache immediately hits cache with the updated ledger!
    drop(loaded);
    let reopened = LedgerStore::open_or_build_cached(&root, Some(&cache_dir)).unwrap();
    assert!(reopened.metrics.cache_hit);
    assert_eq!(reopened.meta.counts.transaction, 24_088);

    // Zero-txn edit (directive-only) stays incremental with delta_txns == 0
    let mut store = reopened.store;
    let zero_stats = store.apply_incremental_update(&edited_ledger).unwrap();
    assert!(zero_stats.incremental);
    assert_eq!(zero_stats.delta_txns, 0);
    assert_eq!(zero_stats.affected_months, 0);
}

#[test]
fn account_journal_timeline_tracks_running_balance_assertions_and_summary() {
    let text = concat!(
        "option \"operating_currency\" \"USD\"\n",
        "2024-01-01 open Assets:Bank:Checking\n",
        "2024-01-01 open Assets:Bank:Savings\n",
        "2024-01-01 open Income:Salary\n",
        "2024-01-01 open Expenses:Food\n",
        "2024-12-01 price EUR 1.10 USD\n",
        "2024-12-15 * \"Employer\" \"Opening salary\"\n",
        "  Assets:Bank:Checking 1000 USD\n",
        "  Income:Salary -1000 USD\n",
        "2024-12-20 * \"Deposit\" \"Euro savings\"\n",
        "  Assets:Bank:Savings 100 EUR\n",
        "  Income:Salary -100 EUR\n",
        "2025-01-01 balance Assets:Bank:Checking 1000 USD\n",
        "2025-01-05 price EUR 1.20 USD\n",
        "2025-01-10 * \"Whole Foods Market\" \"Groceries\"\n",
        "  Expenses:Food 150 USD\n",
        "  Assets:Bank:Checking -150 USD\n",
        "2025-01-20 * \"Employer\" \"Jan salary\"\n",
        "  Assets:Bank:Checking 500 USD\n",
        "  Income:Salary -500 USD\n",
        "2025-02-01 balance Assets:Bank:Checking 1350 USD\n",
        "2025-02-05 * \"FailCheck\" \"Extra spend\"\n",
        "  Expenses:Food 50 USD\n",
        "  Assets:Bank:Checking -50 USD\n",
        "2025-02-10 balance Assets:Bank:Checking 999 USD\n",
    );
    let mut ledger = parse_text("timeline.beancount", text);
    book(&mut ledger);
    let mut store = Store::open_in_memory().unwrap();
    store.ingest(&ledger).unwrap();

    // Exact account check
    let timeline = store
        .account_journal_timeline(
            "Assets:Bank:Checking",
            day("2025-01-01"),
            day("2025-02-28"),
            "USD",
        )
        .unwrap();
    assert_eq!(timeline.summary.opening_balance.value, d("1000"));
    assert_eq!(timeline.summary.closing_balance.value, d("1300"));
    assert_eq!(timeline.summary.net_change.value, d("300"));
    assert_eq!(timeline.summary.value_delta, Some(d("300")));
    assert_eq!(timeline.summary.monthly_buckets.len(), 2);
    assert_eq!(timeline.summary.monthly_buckets[0].inflow, d("500"));
    assert_eq!(timeline.summary.monthly_buckets[0].outflow, d("150"));
    assert_eq!(timeline.summary.monthly_buckets[0].net, d("350"));
    assert_eq!(
        timeline.summary.monthly_buckets[0].closing_balance,
        d("1350")
    );
    assert_eq!(timeline.summary.monthly_buckets[1].inflow, d("0"));
    assert_eq!(timeline.summary.monthly_buckets[1].outflow, d("50"));
    assert_eq!(
        timeline.summary.monthly_buckets[1].closing_balance,
        d("1300")
    );
    assert_eq!(
        timeline.summary.sparkline.last().unwrap().balance,
        timeline.summary.closing_balance.value
    );

    // Check chronological order: Balance(Jan 1), Txn(Jan 10 -> 850), Txn(Jan 20 -> 1350), Balance(Feb 1 passed), Txn(Feb 5 -> 1300), Balance(Feb 10 failed)
    assert_eq!(timeline.items.len(), 6);
    match &timeline.items[0] {
        AccountTimelineItem::Balance(b) => {
            assert_eq!(b.date, day("2025-01-01"));
            assert_eq!(b.expected.number, d("1000"));
            assert_eq!(b.passed, Some(true));
            assert!(b.source_span.line > 0);
        }
        other => panic!("expected balance checkpoint first, got {other:?}"),
    }
    match &timeline.items[1] {
        AccountTimelineItem::Transaction(t) => {
            assert_eq!(t.delta.value, d("-150"));
            assert_eq!(t.running_balance.value, d("850"));
            assert_eq!(t.running_balance.units["USD"], d("850"));
        }
        other => panic!("expected Jan 10 txn, got {other:?}"),
    }
    match &timeline.items[2] {
        AccountTimelineItem::Transaction(t) => {
            assert_eq!(t.running_balance.value, d("1350"));
        }
        other => panic!("expected Jan 20 txn, got {other:?}"),
    }
    match &timeline.items[5] {
        AccountTimelineItem::Balance(b) => {
            assert_eq!(b.date, day("2025-02-10"));
            assert_eq!(b.expected.number, d("999"));
            assert_eq!(b.actual, Some(d("1300")));
            assert_eq!(b.passed, Some(false));
        }
        other => panic!("expected failing balance checkpoint last, got {other:?}"),
    }

    // Prefix account check (`Assets:Bank` covers Checking + Savings multi-commodity)
    let parent_timeline = store
        .account_journal_timeline("Assets:Bank", day("2025-01-01"), day("2025-02-28"), "USD")
        .unwrap();
    // Opening: 1000 USD + 100 EUR @ 1.10 = 1110 USD
    assert_eq!(parent_timeline.summary.opening_balance.value, d("1110"));
    assert_eq!(
        parent_timeline.summary.opening_balance.units["EUR"],
        d("100")
    );
    // Closing: 1300 USD + 100 EUR @ 1.20 = 1420 USD
    assert_eq!(parent_timeline.summary.closing_balance.value, d("1420"));
}

#[test]
fn conversion_modes_market_at_cost_and_units_work_in_tree_and_multi_year() {
    let text = concat!(
        "option \"operating_currency\" \"USD\"\n",
        "2024-01-01 open Assets:Cash\n",
        "2024-01-01 open Assets:Broker:VTI\n",
        "2024-01-01 open Income:CapitalGains\n",
        "2024-01-01 open Equity:Opening\n",
        "2024-01-01 price CAD 0.90 USD\n",
        "2024-01-01 price VTI 100 CAD\n",
        "2024-01-01 price VTI 90 USD\n",
        "2024-01-02 * \"Init\" \"Seed cash\"\n",
        "  Assets:Cash 2000 CAD\n",
        "  Equity:Opening -2000 CAD\n",
        "2024-02-01 * \"Broker\" \"Buy 10 VTI at 100 CAD\"\n",
        "  Assets:Broker:VTI 10 VTI {100 CAD}\n",
        "  Assets:Cash -1000 CAD\n",
        "2024-12-31 price VTI 120 USD\n",
        "2025-06-01 * \"Broker\" \"Sell 4 VTI\"\n",
        "  Assets:Broker:VTI -4 VTI {100 CAD}\n",
        "  Assets:Cash 600 CAD\n",
        "  Income:CapitalGains -200 CAD\n",
        "2025-12-31 price VTI 150 USD\n",
    );
    let mut ledger = parse_text("modes.beancount", text);
    book(&mut ledger);
    let mut store = Store::open_in_memory().unwrap();
    store.ingest(&ledger).unwrap();

    let from = day("2025-01-01");
    let to = day("2025-12-31");

    // Market(USD): 6 VTI @ 150 USD = 900 USD
    let market_tree = store
        .account_tree_with_mode(
            &[AccountType::Assets],
            from,
            to,
            &ConversionMode::Market("USD".into()),
            true,
        )
        .unwrap();
    let vti_market = find_node(&market_tree.roots, "Assets:Broker:VTI").unwrap();
    assert_eq!(vti_market.total.units["VTI"], d("6"));
    assert_eq!(vti_market.total.value, d("900"));

    // AtCost(USD): remaining cost basis is 6 * 100 CAD = 600 CAD -> 600 * 0.90 = 540 USD (NOT 900 USD!)
    let cost_tree = store
        .account_tree_with_mode(
            &[AccountType::Assets],
            from,
            to,
            &ConversionMode::AtCost("USD".into()),
            true,
        )
        .unwrap();
    let vti_cost = find_node(&cost_tree.roots, "Assets:Broker:VTI").unwrap();
    assert_eq!(vti_cost.total.units["CAD"], d("600"));
    assert_eq!(vti_cost.total.value, d("540"));
    assert_eq!(vti_cost.prior_total.units["CAD"], d("1000"));
    assert_eq!(vti_cost.prior_total.value, d("900"));

    // Units: native 6 VTI without FX conversion!
    let units_tree = store
        .account_tree_with_mode(
            &[AccountType::Assets],
            from,
            to,
            &ConversionMode::Units,
            true,
        )
        .unwrap();
    let vti_units = find_node(&units_tree.roots, "Assets:Broker:VTI").unwrap();
    assert_eq!(vti_units.total.units["VTI"], d("6"));
    assert_eq!(vti_units.total.value, d("6"));
    assert_eq!(vti_units.prior_total.value, d("10"));
    assert_eq!(vti_units.delta, Some(d("-4")));

    // Multi-year comparison across all 3 modes (2024 vs 2025)
    let my_market = store
        .multi_year_comparison(
            &[AccountType::Assets],
            &[2024, 2025],
            "USD",
            &ConversionMode::Market("USD".into()),
        )
        .unwrap();
    let row_m = my_market
        .rows
        .iter()
        .find(|r| r.account == "Assets:Broker:VTI")
        .unwrap();
    assert_eq!(row_m.values_by_year, vec![d("1200"), d("900")]);
    assert_eq!(row_m.latest_delta, d("-300"));

    let my_cost = store
        .multi_year_comparison(
            &[AccountType::Assets],
            &[2024, 2025],
            "USD",
            &ConversionMode::AtCost("USD".into()),
        )
        .unwrap();
    let row_c = my_cost
        .rows
        .iter()
        .find(|r| r.account == "Assets:Broker:VTI")
        .unwrap();
    assert_eq!(row_c.values_by_year, vec![d("900"), d("540")]);
    assert_eq!(row_c.latest_delta, d("-360"));

    let my_units = store
        .multi_year_comparison(
            &[AccountType::Assets],
            &[2024, 2025],
            "USD",
            &ConversionMode::Units,
        )
        .unwrap();
    let row_u = my_units
        .rows
        .iter()
        .find(|r| r.account == "Assets:Broker:VTI")
        .unwrap();
    assert_eq!(row_u.values_by_year, vec![d("10"), d("6")]);
    assert_eq!(row_u.latest_delta, d("-4"));
}

#[test]
fn multi_year_comparison_driver_payees_sankey_and_treemap_consistency() {
    let text = concat!(
        "option \"operating_currency\" \"USD\"\n",
        "2023-01-01 open Assets:Cash USD\n",
        "2023-01-01 open Income:Salary USD\n",
        "2023-01-01 open Income:Dividends USD\n",
        "2023-01-01 open Expenses:Food:Groceries USD\n",
        "2023-01-01 open Expenses:Food:Dining USD\n",
        "2023-01-01 open Expenses:Housing:Rent USD\n",
        "2024-03-01 * \"Employer\" \"Salary 2024\"\n  Assets:Cash 5000 USD\n  Income:Salary -5000 USD\n",
        "2024-04-01 * \"Trader Joe's\" \"Groceries 2024\"\n  Expenses:Food:Groceries 300 USD\n  Assets:Cash\n",
        "2024-05-01 * \"Costco\" \"Groceries 2024\"\n  Expenses:Food:Groceries 200 USD\n  Assets:Cash\n",
        "2024-06-01 * \"Landlord\" \"Rent 2024\"\n  Expenses:Housing:Rent 1500 USD\n  Assets:Cash\n",
        "2025-03-01 * \"Employer\" \"Salary 2025\"\n  Assets:Cash 6000 USD\n  Income:Salary -6000 USD\n",
        "2025-03-15 * \"Vanguard\" \"Dividends 2025\"\n  Assets:Cash 400 USD\n  Income:Dividends -400 USD\n",
        "2025-04-01 * \"Trader Joe's\" \"Groceries 2025\"\n  Expenses:Food:Groceries 550 USD\n  Assets:Cash\n",
        "2025-05-01 * \"Costco\" \"Groceries 2025\"\n  Expenses:Food:Groceries 150 USD\n  Assets:Cash\n",
        "2025-05-10 * \"Sweetgreen\" \"Dinner 2025\"\n  Expenses:Food:Dining 100 USD\n  Assets:Cash\n",
        "2025-06-01 * \"Landlord\" \"Rent 2025\"\n  Expenses:Housing:Rent 1600 USD\n  Assets:Cash\n",
    );
    let mut ledger = parse_text("analytics.beancount", text);
    book(&mut ledger);
    let mut store = Store::open_in_memory().unwrap();
    store.ingest(&ledger).unwrap();

    // Multi-year P&L comparison (default active years = [2024, 2025])
    let comparison = store
        .multi_year_comparison(
            &[AccountType::Income, AccountType::Expenses],
            &[],
            "USD",
            &ConversionMode::Market("USD".into()),
        )
        .unwrap();
    assert_eq!(comparison.years, vec![2024, 2025]);
    let groceries = comparison
        .rows
        .iter()
        .find(|r| r.account == "Expenses:Food:Groceries")
        .unwrap();
    assert_eq!(groceries.depth, 2);
    assert_eq!(groceries.values_by_year, vec![d("500"), d("700")]);
    assert_eq!(groceries.latest_delta, d("200"));
    // Trader Joe's: 550 - 300 = +250, Costco: 150 - 200 = -50; sum = +200 == latest_delta!
    assert_eq!(
        groceries.top_driver_payees,
        vec![
            ("Trader Joe's".into(), d("250")),
            ("Costco".into(), d("-50"))
        ]
    );

    // Sankey cashflow for 2025
    let sankey = store
        .cashflow_sankey(day("2025-01-01"), day("2025-12-31"), "USD")
        .unwrap();
    assert_eq!(sankey.total_income, d("6400"));
    assert_eq!(sankey.total_expenses, d("2400"));
    assert_eq!(sankey.net_savings, d("4000"));
    assert_eq!(
        sankey.income_sources,
        vec![
            ("Income:Salary".into(), d("6000")),
            ("Income:Dividends".into(), d("400")),
        ]
    );
    assert_eq!(
        sankey.expense_groups,
        vec![
            ("Expenses:Housing".into(), d("1600")),
            ("Expenses:Food".into(), d("800")),
        ]
    );

    // Expense treemap for 2025 at depth 1 and depth 2
    let tm1 = store
        .expense_treemap(day("2025-01-01"), day("2025-12-31"), "USD", 1)
        .unwrap();
    assert_eq!(tm1.account, "Expenses");
    assert_eq!(tm1.value, d("2400"));
    assert!((tm1.pct - 100.0).abs() < 1e-6);
    assert_eq!(tm1.children.len(), 2);
    assert_eq!(tm1.children[0].account, "Expenses:Housing");
    assert_eq!(tm1.children[0].label, "Housing");
    assert_eq!(tm1.children[0].value, d("1600"));
    assert!(tm1.children[0].children.is_empty());

    let tm2 = store
        .expense_treemap(day("2025-01-01"), day("2025-12-31"), "USD", 2)
        .unwrap();
    let food = tm2
        .children
        .iter()
        .find(|n| n.account == "Expenses:Food")
        .unwrap();
    assert_eq!(food.value, d("800"));
    assert_eq!(food.children.len(), 2);
    assert_eq!(food.children[0].account, "Expenses:Food:Groceries");
    assert_eq!(food.children[0].value, d("700"));
    assert_eq!(food.children[1].account, "Expenses:Food:Dining");
    assert_eq!(food.children[1].value, d("100"));

    // Verify Sankey & Treemap consistency with monthly_cashflow_series on full demo ledger!
    let demo_dir = tempfile::tempdir().unwrap();
    let demo_ledger = load(generate_demo(demo_dir.path()).unwrap());
    let mut demo_store = Store::open_in_memory().unwrap();
    demo_store.ingest(&demo_ledger).unwrap();
    let ytd_from = day("2026-01-01");
    let ytd_to = day("2026-12-10");
    let cf = demo_store
        .monthly_cashflow_series(ytd_from, ytd_to, "USD")
        .unwrap();
    let cf_income = cf
        .points
        .iter()
        .try_fold(Decimal::ZERO, |acc, p| acc.checked_add(p.income))
        .unwrap();
    let cf_expenses = cf
        .points
        .iter()
        .try_fold(Decimal::ZERO, |acc, p| acc.checked_add(p.expenses))
        .unwrap();
    let demo_sankey = demo_store.cashflow_sankey(ytd_from, ytd_to, "USD").unwrap();
    assert_eq!(demo_sankey.total_income, cf_income);
    assert_eq!(demo_sankey.total_expenses, cf_expenses);
    assert_eq!(
        demo_sankey.net_savings,
        cf_income.checked_sub(cf_expenses).unwrap()
    );
    let demo_treemap = demo_store
        .expense_treemap(ytd_from, ytd_to, "USD", 3)
        .unwrap();
    assert_eq!(demo_treemap.value, cf_expenses);
    let demo_multi = demo_store
        .multi_year_comparison(
            &[AccountType::Income, AccountType::Expenses],
            &[],
            "USD",
            &ConversionMode::Market("USD".into()),
        )
        .unwrap();
    assert_eq!(demo_multi.years, vec![2023, 2024, 2025, 2026]);
}

fn find_node<'a>(
    nodes: &'a [openbeans_store::AccountNode],
    account: &str,
) -> Option<&'a openbeans_store::AccountNode> {
    for node in nodes {
        if node.account == account {
            return Some(node);
        }
        if let Some(found) = find_node(&node.children, account) {
            return Some(found);
        }
    }
    None
}
