use std::{
    hint::black_box,
    path::Path,
    time::{Duration, Instant},
};

use anyhow::Context;
use chrono::{Datelike, Local, NaiveDate};
use openbeans_core::{AccountType, Amount, Decimal, Entry, Posting, SourceSpan, Transaction, book};
use openbeans_store::{ConversionMode, JournalFilter, LedgerStore};

const DEMO_CHECKING: &str = "Assets:US:Chase:Checking";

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
    Ok(samples[samples.len() / 2]
        .as_micros()
        .try_into()
        .unwrap_or(u64::MAX))
}

pub fn bench(path: &Path) -> anyhow::Result<()> {
    // Keep the measured cache and synthetic edits separate from the user's cache.
    let cache_dir = tempfile::Builder::new()
        .prefix("openbeans-bench-cache-")
        .tempdir()?;
    let cold = LedgerStore::open_or_build_cached(path, Some(cache_dir.path()))?;
    let ledger = cold
        .ledger
        .context("Cold cache build did not return the ledger")?;
    let mut store = cold.store;
    let root = &cold.meta.root_path;
    let filter = JournalFilter::default();
    let from = cold
        .meta
        .date_from
        .unwrap_or_else(|| Local::now().date_naive());
    let to = cold.meta.date_to.unwrap_or(from);
    let ytd_from = NaiveDate::from_ymd_opt(to.year(), 1, 1)
        .unwrap_or(from)
        .max(from);
    let quote = if cold.meta.operating_currency.is_empty() {
        "USD"
    } else {
        cold.meta.operating_currency.as_str()
    };
    let search = ledger
        .transactions()
        .filter_map(|txn| txn.payee.as_deref())
        .find(|payee| payee.chars().any(char::is_alphabetic))
        .unwrap_or("Assets");
    let running_account = ledger
        .accounts
        .keys()
        .find(|acct| acct.as_str() == DEMO_CHECKING)
        .or_else(|| {
            ledger
                .accounts
                .keys()
                .find(|acct| acct.starts_with("Assets:Bank"))
        })
        .or_else(|| {
            ledger
                .accounts
                .keys()
                .find(|acct| acct.starts_with("Assets:"))
        })
        .map(String::as_str)
        .unwrap_or("Assets");
    let expense_account = ledger
        .accounts
        .keys()
        .find(|acct| acct.starts_with("Expenses:"))
        .map(String::as_str)
        .unwrap_or("Expenses:Misc");

    let warm_reopen_us = warm(|| {
        let loaded = LedgerStore::open_or_build_cached(root, Some(cache_dir.path()))?;
        anyhow::ensure!(loaded.metrics.cache_hit, "expected warm cache hit");
        Ok::<_, anyhow::Error>(loaded.meta.counts.total)
    })?;

    let mut edited_ledger = ledger.clone();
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
            file: root.clone(),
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
        let target = if toggle { &edited_ledger } else { &ledger };
        let stats = store.apply_incremental_update(target)?;
        anyhow::ensure!(stats.incremental, "expected incremental save");
        Ok::<_, anyhow::Error>(stats.delta_txns)
    })?;
    if toggle {
        store.apply_incremental_update(&ledger)?;
    }

    let ids = store.fetch_txn_ids(&filter)?.value;
    let window = &ids[..ids.len().min(64)];
    let market_mode = ConversionMode::Market(quote.to_owned());
    let rows = [
        ("Parse", cold.metrics.parse_us),
        ("Book and validate", cold.metrics.book_us),
        ("SQLite + FTS5 index", cold.metrics.index_us),
        ("Cold cached build (total)", cold.elapsed_us),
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
        path.file_name().unwrap_or_default().to_string_lossy(),
        ledger.counts.total,
        ledger.counts.transaction
    );
    println!("Omnibox search: {search:?} | Running balance account: {running_account}");
    println!("{:<34} {:>12}", "Operation", "Time (us)");
    for (label, elapsed) in rows {
        println!("{label:<34} {elapsed:>12}");
    }
    Ok(())
}
