use openbeans_core::{AccountType, Entry};
use openbeans_store::JournalFilter;

use crate::{
    dataset::DEMO_CHECKING,
    overlays, quick_add,
    state::{Beans, Period, Workspace},
    views::{self, overview::OverviewMode},
};

type Scene = (&'static str, fn(&mut Beans));

pub const SCENES: &[Scene] = &[
    ("overview", |s| s.go(Workspace::Overview)),
    ("overview-sankey", |s| {
        s.set_period(Period::Year);
        s.overview.set_mode(OverviewMode::Sankey);
        s.go(Workspace::Overview);
    }),
    ("overview-treemap", |s| {
        s.set_period(Period::Year);
        s.overview.set_mode(OverviewMode::Treemap);
        s.go(Workspace::Overview);
    }),
    ("journal", |s| s.go(Workspace::Journal)),
    ("journal-inspector", journal_inspector),
    ("journal-account", journal_account),
    ("journal-all", |s| {
        s.set_period(Period::All);
        s.go(Workspace::Journal);
    }),
    ("accounts", |s| {
        s.go(Workspace::Accounts);
        s.accounts.scene(false);
    }),
    ("accounts-income", |s| {
        s.go(Workspace::Accounts);
        s.accounts.scene(true);
    }),
    ("accounts-multiyear", accounts_multiyear),
    ("holdings", |s| {
        s.go(Workspace::Holdings);
        s.holdings.select("VTI");
    }),
    ("queries", saved_query),
    ("ledger", |s| s.go(Workspace::Ledger)),
    ("triage", |s| {
        s.go(Workspace::Triage);
        views::triage::sync(s);
    }),
    ("import", |s| {
        s.go(Workspace::Import);
        views::import::load_sample(s);
    }),
    ("quick-add", |s| {
        s.go(Workspace::Journal);
        quick_add::seed_scene(s);
    }),
    ("palette", |s| overlays::scene(s, "Trader")),
];

fn journal_inspector(s: &mut Beans) {
    s.go(Workspace::Journal);
    let (from, to) = s.window();
    let filter = JournalFilter {
        date_from: Some(from),
        date_to: Some(to),
        ..JournalFilter::default()
    };
    let Ok(page) = s.data.store.query_journal_page(&filter, 256, 0) else {
        return;
    };
    let id = page
        .rows
        .iter()
        .find(|row| {
            !row.tags.is_empty()
                && s.data
                    .store
                    .get_transaction_detail(row.id)
                    .ok()
                    .and_then(|result| result.value)
                    .is_some_and(|txn| txn.postings.len() >= 3)
        })
        .or_else(|| page.rows.first())
        .map(|row| row.id);
    if let Some(id) = id {
        s.inspect(id);
    }
}

fn journal_account(s: &mut Beans) {
    s.set_period(Period::Ytd);
    let account = s
        .data
        .ledger
        .accounts
        .keys()
        .find(|acct| acct.as_str() == DEMO_CHECKING)
        .or_else(|| {
            s.data
                .ledger
                .accounts
                .keys()
                .find(|acct| acct.starts_with("Assets:Bank"))
        })
        .or_else(|| {
            s.data
                .ledger
                .accounts
                .keys()
                .find(|acct| acct.starts_with("Assets:"))
        })
        .cloned()
        .unwrap_or_else(|| "Assets".to_owned());
    s.journal_account(account);
}

fn accounts_multiyear(s: &mut Beans) {
    s.go(Workspace::Accounts);
    let roots = [AccountType::Income, AccountType::Expenses];
    if let Ok(report) =
        s.data
            .store
            .multi_year_comparison(&roots, &[], &s.data.currency, &s.conversion)
    {
        let row = report
            .rows
            .iter()
            .find(|r| r.account == "Expenses:Food" && !r.top_driver_payees.is_empty())
            .or_else(|| {
                report
                    .rows
                    .iter()
                    .find(|r| r.depth >= 1 && !r.top_driver_payees.is_empty())
            });
        s.accounts.scene_multi_year(row.map(|r| r.account.as_str()));
    } else {
        s.accounts.scene_multi_year(None);
    }
}

fn saved_query(s: &mut Beans) {
    s.go(Workspace::Queries);
    if let Some(name) = s.data.ledger.entries.iter().find_map(|entry| match entry {
        Entry::Query(query) => Some(query.name.clone()),
        _ => None,
    }) {
        views::queries::open(s, &name);
    }
}
