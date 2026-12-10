use std::{
    hint::black_box,
    time::{Duration, Instant},
};

use chrono::{Datelike, NaiveDate};
use openbeans_core::{AccountType, Amount, Decimal, Entry, Posting, SourceSpan, Transaction, book};
use openbeans_store::{ConversionMode, JournalFilter, LedgerStore};

use crate::dataset::{DEMO_CHECKING, Dataset, display_path, micros};

fn warm<T, E>(mut run: impl FnMut() -> Result<T, E>) -> Result<u64, E> {
    for _ in 0..3 {
        black_box(run()?);
    }
    let mut samples = [Duration::ZERO; 31];
    for sample in &mut samples {
        let start = Instant::now();
        black_box(run()?);
        *sample = start.elapsed();
    }
    samples.sort_unstable();
    Ok(micros(samples[samples.len() / 2]))
}

pub fn print(data: &mut Dataset) -> anyhow::Result<()> {
    data.ensure_full_ledger();
    let store = &data.store;
    let filter = JournalFilter::default();
    let from = data.from;
    let to = data.to;
    let ytd_from = NaiveDate::from_ymd_opt(to.year(), 1, 1)
        .unwrap_or(from)
        .max(from);
    let quote = data.currency.as_str();
    let search = data
        .ledger
        .transactions()
        .filter_map(|txn| txn.payee.as_deref())
        .find(|payee| payee.chars().any(char::is_alphabetic))
        .unwrap_or("Assets");
    let running_account = data
        .ledger
        .accounts
        .keys()
        .find(|acct| acct.as_str() == DEMO_CHECKING)
        .or_else(|| {
            data.ledger
                .accounts
                .keys()
                .find(|acct| acct.starts_with("Assets:Bank"))
        })
        .or_else(|| {
            data.ledger
                .accounts
                .keys()
                .find(|acct| acct.starts_with("Assets:"))
        })
        .map(String::as_str)
        .unwrap_or("Assets");
    let expense_account = data
        .ledger
        .accounts
        .keys()
        .find(|acct| acct.starts_with("Expenses:"))
        .map(String::as_str)
        .unwrap_or("Expenses:Misc");

    // Measure persistent cache cold build, warm cached reopen, and 1-txn incremental save.
    let cache_dir = tempfile::Builder::new()
        .prefix("openbeans-bench-cache-")
        .tempdir()?;
    let cold_cached = LedgerStore::open_or_build_cached(&data.root, Some(cache_dir.path()))?;
    let cold_total_us = cold_cached.elapsed_us;
    let cold_metrics = cold_cached.metrics;
    let mut cached_store = cold_cached.store;
    let warm_reopen_us = warm(|| {
        let loaded = LedgerStore::open_or_build_cached(&data.root, Some(cache_dir.path()))?;
        anyhow::ensure!(loaded.metrics.cache_hit, "expected warm cache hit");
        Ok::<_, anyhow::Error>(loaded.meta.counts.total)
    })?;

    let mut edited_ledger = data.ledger.clone();
    let next_order = edited_ledger
        .entries
        .iter()
        .map(Entry::entry_order)
        .max()
        .unwrap_or(0)
        + 1;
    edited_ledger.entries.push(Entry::Transaction(Transaction {
        date: to,
        span: SourceSpan {
            file: data.root.clone(),
            line: 999_999,
            end_line: 1_000_001,
            raw_text: format!(
                "{to} * \"Benchmark\" \"Incremental 1-txn edit\"\n  {expense_account} 1.00 {quote}\n  {running_account} -1.00 {quote}\n"
            ),
        },
        entry_order: next_order,
        metadata: Vec::new(),
        flag: '*',
        payee: Some("Benchmark".to_owned()),
        narration: "Incremental 1-txn edit".to_owned(),
        tags: Vec::new(),
        links: Vec::new(),
        postings: vec![
            Posting {
                account: expense_account.to_owned(),
                units: Some(Amount {
                    number: Decimal::ONE,
                    commodity: quote.to_owned(),
                }),
                ..Posting::default()
            },
            Posting {
                account: running_account.to_owned(),
                units: Some(Amount {
                    number: Decimal::ONE.checked_neg()?,
                    commodity: quote.to_owned(),
                }),
                ..Posting::default()
            },
        ],
    }));
    book(&mut edited_ledger);
    let mut toggle = false;
    let incremental_save_us = warm(|| {
        toggle = !toggle;
        let target = if toggle { &edited_ledger } else { &data.ledger };
        let stats = cached_store.apply_incremental_update(target)?;
        anyhow::ensure!(stats.incremental, "expected incremental save");
        Ok::<_, anyhow::Error>(stats.delta_txns)
    })?;

    let ids = store.fetch_txn_ids(&filter)?.value;
    let window = &ids[..ids.len().min(64)];
    let market_mode = ConversionMode::Market(quote.to_owned());
    let rows = [
        ("Parse", cold_metrics.parse_us),
        ("Book and validate", cold_metrics.book_us),
        ("SQLite + FTS5 index", cold_metrics.index_us),
        ("Cold cached build (total)", cold_total_us),
        ("Warm cached reopen", warm_reopen_us),
        ("Incremental save (1-txn edit)", incremental_save_us),
        (
            "Warm journal page (50 rows)",
            warm(|| store.query_journal_page(&filter, 50, 0))?,
        ),
        (
            "Warm virtual row page (64 IDs)",
            warm(|| store.journal_display_rows(window, &filter))?,
        ),
        (
            "Warm omnibox (limit 20)",
            warm(|| store.omnibox_search(search, 20))?,
        ),
        (
            "Warm account tree",
            warm(|| store.account_tree(&AccountType::ALL, from, to, quote, false))?,
        ),
        (
            "Warm monthly cashflow",
            warm(|| store.monthly_cashflow_series(from, to, quote))?,
        ),
        (
            "Warm net worth",
            warm(|| store.net_worth_series(from, to, quote))?,
        ),
        (
            "Warm account running balance",
            warm(|| store.account_journal_timeline(running_account, ytd_from, to, quote))?,
        ),
        (
            "Warm multi-year comparison (4y)",
            warm(|| {
                store.multi_year_comparison(
                    &[AccountType::Income, AccountType::Expenses],
                    &[],
                    quote,
                    &market_mode,
                )
            })?,
        ),
        (
            "Warm cashflow Sankey (YTD)",
            warm(|| store.cashflow_sankey(ytd_from, to, quote))?,
        ),
        (
            "Warm expense treemap (YTD)",
            warm(|| store.expense_treemap(ytd_from, to, quote, 3))?,
        ),
    ];
    println!(
        "{}: {} entries | {} transactions | file-backed WAL | 31-sample warm medians",
        display_path(&data.root),
        data.ledger.counts.total,
        data.ledger.counts.transaction
    );
    println!("Omnibox search: {search:?} | Running balance account: {running_account}");
    println!("{:<34} {:>12}", "Operation", "Time (us)");
    for (label, elapsed) in rows {
        println!("{label:<34} {elapsed:>12}");
    }
    Ok(())
}
