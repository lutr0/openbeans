use std::{
    fs,
    hint::black_box,
    time::{Duration, Instant},
};

use chrono::{Datelike, NaiveDate};
use openbeans_core::{AccountType, book, generate_demo, parse};
use openbeans_store::{ConversionMode, JournalFilter, LedgerStore};

fn warm_median(mut run: impl FnMut()) -> Duration {
    for _ in 0..3 {
        run();
    }
    let mut samples = [Duration::ZERO; 31];
    for duration in &mut samples {
        let start = Instant::now();
        run();
        *duration = start.elapsed();
    }
    samples.sort_unstable();
    samples[samples.len() / 2]
}

fn main() {
    let dir = tempfile::tempdir().unwrap();
    let ledger_dir = dir.path().join("ledger");
    let cache_dir = dir.path().join("cache");
    fs::create_dir_all(&ledger_dir).unwrap();

    let root = generate_demo(&ledger_dir).unwrap();
    let cold = LedgerStore::open_or_build_cached(&root, Some(&cache_dir)).unwrap();
    assert!(!cold.metrics.cache_hit);
    assert_eq!(cold.meta.counts.total, 25_333);
    assert_eq!(cold.meta.counts.transaction, 24_087);
    let cold_parse_us = cold.metrics.parse_us;
    let cold_book_us = cold.metrics.book_us;
    let cold_index_us = cold.metrics.index_us;
    let cold_total_us = cold.elapsed_us;
    let base_ledger = cold.ledger.expect("cold build returns ledger");
    drop(cold.store);

    // Warm cached reopen (< 20 ms target)
    let warm_reopen = warm_median(|| {
        let loaded = LedgerStore::open_or_build_cached(&root, Some(&cache_dir)).unwrap();
        assert!(loaded.metrics.cache_hit);
        black_box(loaded.meta.counts.total);
    });

    // Prepare 1-transaction edit in the 25,333-entry ledger for incremental save benchmark
    let last_year_file = ledger_dir.join("years/2026.beancount");
    let original_2026 = fs::read_to_string(&last_year_file).unwrap();
    let edited_2026 = format!(
        "{original_2026}\n2026-12-10 * \"Blue Bottle Coffee\" \"Incremental benchmark coffee\"\n  Expenses:Food:Dining 4.80 USD\n  Assets:US:Chase:Checking\n"
    );
    fs::write(&last_year_file, &edited_2026).unwrap();
    let mut edited_ledger = parse(&root);
    book(&mut edited_ledger);
    fs::write(&last_year_file, &original_2026).unwrap();

    let mut store = LedgerStore::open_or_build_cached(&root, Some(&cache_dir))
        .unwrap()
        .store;
    // Measure incremental save (applying 1-txn delta and reverting back)
    let mut toggle = false;
    let incremental_save = warm_median(|| {
        toggle = !toggle;
        let target = if toggle { &edited_ledger } else { &base_ledger };
        let stats = store.apply_incremental_update(target).unwrap();
        assert!(stats.incremental);
        assert_eq!(stats.delta_txns, 1);
        black_box(stats);
    });
    // Ensure store is back to base_ledger state
    if toggle {
        store.apply_incremental_update(&base_ledger).unwrap();
    }

    let filter = JournalFilter::default();
    let from: NaiveDate = "2015-01-01".parse().unwrap();
    let to: NaiveDate = "2026-12-10".parse().unwrap();
    let ytd_from = NaiveDate::from_ymd_opt(to.year(), 1, 1).unwrap();
    let running_account = base_ledger
        .accounts
        .keys()
        .find(|acct| acct.as_str() == "Assets:US:Chase:Checking")
        .or_else(|| {
            base_ledger
                .accounts
                .keys()
                .find(|acct| acct.starts_with("Assets:"))
        })
        .map(String::as_str)
        .unwrap_or("Assets");

    let journal = warm_median(|| {
        black_box(store.query_journal_page(&filter, 50, 0).unwrap());
    });
    let omnibox = warm_median(|| {
        black_box(store.omnibox_search("cafe receipt", 20).unwrap());
    });
    let tree = warm_median(|| {
        black_box(
            store
                .account_tree(&AccountType::ALL, from, to, "USD", false)
                .unwrap(),
        );
    });
    let cashflow = warm_median(|| {
        black_box(store.monthly_cashflow_series(from, to, "USD").unwrap());
    });
    let running_balance = warm_median(|| {
        black_box(
            store
                .account_journal_timeline(running_account, ytd_from, to, "USD")
                .unwrap(),
        );
    });
    let multi_year = warm_median(|| {
        black_box(
            store
                .multi_year_comparison(
                    &[AccountType::Income, AccountType::Expenses],
                    &[],
                    "USD",
                    &ConversionMode::Market("USD".to_owned()),
                )
                .unwrap(),
        );
    });
    let sankey = warm_median(|| {
        black_box(store.cashflow_sankey(ytd_from, to, "USD").unwrap());
    });
    let treemap = warm_median(|| {
        black_box(store.expense_treemap(ytd_from, to, "USD", 3).unwrap());
    });

    println!("25,333 entries (24,087 transactions); file-backed WAL; warm medians of 31 calls");
    println!(
        "Cold parse + book + index: {} us (parse {} us, book {} us, index {} us)",
        cold_total_us, cold_parse_us, cold_book_us, cold_index_us
    );
    println!("Warm cached reopen: {} us", warm_reopen.as_micros());
    println!(
        "Incremental save (1-txn edit): {} us",
        incremental_save.as_micros()
    );
    println!("Warm journal page (50 rows): {} us", journal.as_micros());
    println!("Warm FTS5 omnibox (20 hits): {} us", omnibox.as_micros());
    println!("Warm account tree (all roots): {} us", tree.as_micros());
    println!(
        "Warm monthly cashflow (full history): {} us",
        cashflow.as_micros()
    );
    println!(
        "Warm account running balance ({running_account}, YTD): {} us",
        running_balance.as_micros()
    );
    println!(
        "Warm multi-year comparison (4y P&L): {} us",
        multi_year.as_micros()
    );
    println!("Warm cashflow Sankey (YTD): {} us", sankey.as_micros());
    println!(
        "Warm expense treemap (YTD, depth 3): {} us",
        treemap.as_micros()
    );
}
