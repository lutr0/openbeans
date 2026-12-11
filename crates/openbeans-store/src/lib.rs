#![forbid(unsafe_code)]

mod cache;
mod journal;
mod rollups;
mod source;

pub use cache::*;
pub use journal::*;
pub use rollups::*;
pub use source::*;

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Instant;

use chrono::Datelike;
use openbeans_core::{Amount, CostSpec, Decimal, DecimalError, Entry, Ledger, Severity};
use rusqlite::{Connection, Statement, Transaction, params};
use thiserror::Error;

pub type LedgerStore = Store;

pub(crate) const SCHEMA_VERSION: i64 = 2;

const SCHEMA: &str = "
    CREATE TABLE txns (
        id INTEGER PRIMARY KEY,
        date TEXT NOT NULL,
        entry_order INTEGER NOT NULL,
        flag TEXT NOT NULL,
        payee TEXT,
        narration TEXT NOT NULL,
        accounts_text TEXT NOT NULL,
        tags_text TEXT NOT NULL,
        links_text TEXT NOT NULL,
        meta_text TEXT NOT NULL,
        accounts_json TEXT NOT NULL,
        tags_json TEXT NOT NULL,
        links_json TEXT NOT NULL,
        metadata_json TEXT NOT NULL,
        source_file BLOB NOT NULL,
        source_line INTEGER NOT NULL,
        source_end_line INTEGER NOT NULL,
        raw_text TEXT NOT NULL,
        fingerprint BLOB NOT NULL
    );
    CREATE INDEX txns_journal ON txns(date DESC, entry_order DESC, id DESC);
    CREATE INDEX txns_payee ON txns(payee, date DESC, entry_order DESC, id DESC);

    CREATE TABLE postings (
        txn_id INTEGER NOT NULL REFERENCES txns(id) ON DELETE CASCADE,
        posting_order INTEGER NOT NULL,
        account TEXT NOT NULL,
        commodity TEXT,
        amount TEXT,
        amount_key BLOB,
        cost_json TEXT,
        price_json TEXT,
        flag TEXT,
        metadata_json TEXT NOT NULL,
        inferred INTEGER NOT NULL,
        running_balance TEXT,
        units_precision INTEGER,
        PRIMARY KEY (txn_id, posting_order)
    ) WITHOUT ROWID;
    CREATE INDEX postings_journal ON postings(txn_id, account, commodity, amount_key);
    CREATE INDEX postings_account ON postings(account, txn_id, posting_order);
    CREATE INDEX postings_amount ON postings(amount_key, txn_id);

    CREATE TABLE txn_tags (
        txn_id INTEGER NOT NULL REFERENCES txns(id) ON DELETE CASCADE,
        tag TEXT NOT NULL,
        PRIMARY KEY (txn_id, tag)
    ) WITHOUT ROWID;
    CREATE INDEX txn_tags_name ON txn_tags(tag);
    CREATE TABLE txn_links (
        txn_id INTEGER NOT NULL REFERENCES txns(id) ON DELETE CASCADE,
        link TEXT NOT NULL,
        PRIMARY KEY (txn_id, link)
    ) WITHOUT ROWID;

    CREATE TABLE accounts (
        account TEXT PRIMARY KEY NOT NULL,
        account_type TEXT,
        open_date TEXT,
        close_date TEXT,
        data TEXT NOT NULL
    ) WITHOUT ROWID;
    CREATE TABLE prices (
        date TEXT NOT NULL,
        commodity TEXT NOT NULL,
        quote TEXT NOT NULL,
        amount TEXT NOT NULL,
        entry_order INTEGER NOT NULL,
        data TEXT NOT NULL
    );
    CREATE INDEX prices_lookup ON prices(commodity, quote, date DESC, entry_order DESC);
    CREATE TABLE balances (
        date TEXT NOT NULL,
        account TEXT NOT NULL,
        commodity TEXT NOT NULL,
        expected TEXT NOT NULL,
        actual TEXT,
        delta TEXT,
        passed INTEGER,
        entry_order INTEGER NOT NULL,
        data TEXT NOT NULL
    );
    CREATE INDEX balances_account_date ON balances(account, date, entry_order);
    CREATE TABLE customs (
        date TEXT NOT NULL,
        custom_type TEXT NOT NULL,
        entry_order INTEGER NOT NULL,
        values_json TEXT NOT NULL,
        data TEXT NOT NULL
    );
    CREATE INDEX customs_lookup ON customs(custom_type, date, entry_order);
    CREATE TABLE notes (
        date TEXT NOT NULL,
        account TEXT NOT NULL,
        comment TEXT NOT NULL,
        entry_order INTEGER NOT NULL,
        data TEXT NOT NULL
    );
    CREATE TABLE queries (
        date TEXT NOT NULL,
        name TEXT NOT NULL,
        query_string TEXT NOT NULL,
        entry_order INTEGER NOT NULL,
        data TEXT NOT NULL
    );
    CREATE TABLE diagnostics (
        severity TEXT NOT NULL,
        message TEXT NOT NULL,
        source_file BLOB NOT NULL,
        source_line INTEGER NOT NULL,
        source_end_line INTEGER NOT NULL,
        raw_text TEXT NOT NULL
    );
    CREATE TABLE monthly_account_flows (
        month TEXT NOT NULL,
        account TEXT NOT NULL,
        commodity TEXT NOT NULL,
        amount TEXT NOT NULL,
        PRIMARY KEY (month, account, commodity)
    ) WITHOUT ROWID;
    CREATE TABLE monthly_account_cost_flows (
        month TEXT NOT NULL,
        account TEXT NOT NULL,
        commodity TEXT NOT NULL,
        amount TEXT NOT NULL,
        PRIMARY KEY (month, account, commodity)
    ) WITHOUT ROWID;

    CREATE TABLE cache_meta (
        id INTEGER PRIMARY KEY CHECK (id = 1),
        schema_version INTEGER NOT NULL,
        engine_version TEXT NOT NULL,
        manifest_hash TEXT NOT NULL,
        root_path BLOB NOT NULL,
        cached_at TEXT NOT NULL,
        meta_json TEXT NOT NULL
    );

    CREATE VIRTUAL TABLE txn_fts USING fts5(
        payee, narration, accounts_text, tags_text, links_text, meta_text,
        content='txns', content_rowid='id', tokenize='unicode61 remove_diacritics 2', prefix='2 3'
    );
    CREATE TABLE search_names (
        id INTEGER PRIMARY KEY,
        kind TEXT NOT NULL,
        name TEXT NOT NULL,
        detail TEXT
    );
    CREATE VIRTUAL TABLE name_fts USING fts5(
        name, content='search_names', content_rowid='id',
        tokenize='unicode61 remove_diacritics 2', prefix='2 3'
    );
";

#[derive(Debug, Error)]
pub enum StoreError {
    #[error(transparent)]
    Sql(#[from] rusqlite::Error),
    #[error(transparent)]
    Decimal(#[from] DecimalError),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("invalid store data: {0}")]
    InvalidData(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Timed<T> {
    pub value: T,
    pub elapsed_us: u64,
}

impl<T> Timed<T> {
    fn new(value: T, started: Instant) -> Self {
        Self {
            value,
            elapsed_us: elapsed_us(started),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IngestStats {
    pub elapsed_us: u64,
    pub transaction_count: usize,
    pub posting_count: usize,
}

pub struct Store {
    pub(crate) conn: Connection,
}

impl Store {
    pub fn open_in_memory() -> Result<Self, StoreError> {
        Self::initialize(Connection::open_in_memory()?)
    }

    pub fn open(path: impl AsRef<Path>) -> Result<Self, StoreError> {
        Self::initialize(Connection::open(path)?)
    }

    /// Pin a read-only WAL snapshot and return its cache generation. All queries
    /// through the returned handle see that generation until the handle drops.
    pub fn open_readonly_snapshot(path: impl AsRef<Path>) -> Result<(Self, String), StoreError> {
        let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        conn.execute_batch("BEGIN DEFERRED")?;
        let hash = conn.query_row(
            "SELECT manifest_hash FROM cache_meta WHERE id = 1",
            [],
            |row| row.get(0),
        )?;
        Ok((Self { conn }, hash))
    }

    pub(crate) fn initialize(mut conn: Connection) -> Result<Self, StoreError> {
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "cache_size", -64_000)?;
        conn.pragma_update(None, "temp_store", "MEMORY")?;
        conn.pragma_update(None, "foreign_keys", true)?;
        let version: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version != SCHEMA_VERSION {
            let db = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            // Read again once the write lock is held, in case another opener initialized it.
            let version: i64 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
            match version {
                0 => {
                    db.execute_batch(SCHEMA)?;
                    db.pragma_update(None, "user_version", SCHEMA_VERSION)?;
                }
                SCHEMA_VERSION => {}
                _ => {
                    return Err(StoreError::InvalidData(format!(
                        "unsupported schema version {version}; expected {SCHEMA_VERSION}"
                    )));
                }
            }
            db.commit()?;
        }
        Ok(Self { conn })
    }

    pub fn ingest(&mut self, ledger: &Ledger) -> Result<IngestStats, StoreError> {
        let started = Instant::now();
        let db = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let existing_root = cache::read_cached_root_in_tx(&db)?;
        let (transaction_count, posting_count) = ingest_in_tx(&db, ledger)?;
        if let Some(root_path) = existing_root {
            let meta = CachedLedgerMeta::from_ledger(&root_path, ledger);
            cache::write_cache_meta_in_tx(&db, &meta)?;
        }
        db.commit()?;
        Ok(IngestStats {
            elapsed_us: elapsed_us(started),
            transaction_count,
            posting_count,
        })
    }
}

pub(crate) fn ingest_in_tx(
    db: &Transaction<'_>,
    ledger: &Ledger,
) -> Result<(usize, usize), StoreError> {
    db.execute_batch(
        "DELETE FROM txns;
         DELETE FROM accounts;
         DELETE FROM prices;
         DELETE FROM balances;
         DELETE FROM customs;
         DELETE FROM notes;
         DELETE FROM queries;
         DELETE FROM diagnostics;
         DELETE FROM monthly_account_flows;
         DELETE FROM monthly_account_cost_flows;
         DELETE FROM search_names;",
    )?;
    let (transaction_count, posting_count) = write_transactions(db, ledger)?;
    write_directives(db, ledger)?;
    rebuild_search_names_in_tx(db)?;
    db.execute_batch("INSERT INTO txn_fts(txn_fts) VALUES ('rebuild');")?;
    Ok((transaction_count, posting_count))
}

pub(crate) fn rebuild_search_names_in_tx(db: &Transaction<'_>) -> Result<(), StoreError> {
    db.execute_batch(
        "DELETE FROM search_names;
         INSERT INTO search_names(kind, name)
             SELECT 'account', account FROM accounts;
         INSERT INTO search_names(kind, name)
             SELECT DISTINCT 'payee', payee FROM txns WHERE payee IS NOT NULL AND payee <> '';
         INSERT INTO search_names(kind, name)
             SELECT DISTINCT 'tag', tag FROM txn_tags WHERE tag <> '';
         INSERT INTO search_names(kind, name, detail)
             SELECT DISTINCT 'query', name, query_string FROM queries WHERE name <> '';
         INSERT INTO name_fts(name_fts) VALUES ('rebuild');",
    )?;
    Ok(())
}

pub(crate) struct TxnInsertStmts<'a> {
    insert_txn: Statement<'a>,
    insert_posting: Statement<'a>,
    insert_tag: Statement<'a>,
    insert_link: Statement<'a>,
    insert_fts: Option<Statement<'a>>,
    accounts: Vec<&'a str>,
    meta_text: String,
}

impl<'a> TxnInsertStmts<'a> {
    pub(crate) fn prepare(db: &'a Transaction<'_>, update_fts: bool) -> Result<Self, StoreError> {
        let insert_txn = db.prepare(
            "INSERT INTO txns(date, entry_order, flag, payee, narration, accounts_text,
                tags_text, links_text, meta_text, accounts_json, tags_json, links_json,
                metadata_json, source_file, source_line, source_end_line, raw_text, fingerprint)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)",
        )?;
        let insert_posting = db.prepare(
            "INSERT INTO postings(txn_id, posting_order, account, commodity, amount, amount_key,
                cost_json, price_json, flag, metadata_json, inferred, running_balance, units_precision)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        )?;
        let insert_tag =
            db.prepare("INSERT OR IGNORE INTO txn_tags(txn_id, tag) VALUES (?1, ?2)")?;
        let insert_link =
            db.prepare("INSERT OR IGNORE INTO txn_links(txn_id, link) VALUES (?1, ?2)")?;
        let insert_fts = if update_fts {
            Some(db.prepare(
                "INSERT INTO txn_fts(rowid, payee, narration, accounts_text, tags_text, links_text, meta_text)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )?)
        } else {
            None
        };
        Ok(Self {
            insert_txn,
            insert_posting,
            insert_tag,
            insert_link,
            insert_fts,
            accounts: Vec::new(),
            meta_text: String::new(),
        })
    }

    pub(crate) fn insert_txn(
        &mut self,
        txn: &'a openbeans_core::Transaction,
        fingerprint: &[u8; 32],
    ) -> Result<i64, StoreError> {
        self.accounts.clear();
        self.meta_text.clear();
        for (key, value) in txn
            .metadata
            .iter()
            .chain(txn.postings.iter().flat_map(|p| &p.metadata))
        {
            self.meta_text.push_str(key);
            self.meta_text.push(' ');
            self.meta_text.push_str(value);
            self.meta_text.push(' ');
        }
        for posting in &txn.postings {
            let account = posting.account.as_str();
            if !self.accounts.contains(&account) {
                self.accounts.push(account);
            }
        }
        let accounts_text = self.accounts.join(" ");
        let tags_text = txn.tags.join(" ");
        let links_text = txn.links.join(" ");
        let id = self.insert_txn.insert(params![
            txn.date,
            txn.entry_order,
            txn.flag.to_string(),
            txn.payee,
            txn.narration,
            accounts_text,
            tags_text,
            links_text,
            self.meta_text,
            serde_json::to_string(&self.accounts)?,
            serde_json::to_string(&txn.tags)?,
            serde_json::to_string(&txn.links)?,
            serde_json::to_string(&txn.metadata)?,
            journal::source_path_bytes(&txn.span.file).as_ref(),
            txn.span.line,
            txn.span.end_line,
            txn.span.raw_text,
            fingerprint.as_slice(),
        ])?;
        if let Some(insert_fts) = &mut self.insert_fts {
            insert_fts.execute(params![
                id,
                txn.payee,
                txn.narration,
                accounts_text,
                tags_text,
                links_text,
                self.meta_text,
            ])?;
        }
        for tag in &txn.tags {
            self.insert_tag.execute(params![id, tag])?;
        }
        for link in &txn.links {
            self.insert_link.execute(params![id, link])?;
        }
        for (order, posting) in txn.postings.iter().enumerate() {
            let mut key = None;
            let mut number = None;
            let mut commodity = None;
            if let Some(units) = &posting.units {
                key = Some(journal::amount_key(units.number));
                number = Some(units.number.to_string());
                commodity = Some(units.commodity.as_str());
            }
            self.insert_posting.execute(params![
                id,
                order,
                posting.account,
                commodity,
                number,
                key.as_ref().map(|key| key.as_slice()),
                posting
                    .cost
                    .as_ref()
                    .map(serde_json::to_string)
                    .transpose()?,
                posting
                    .price
                    .as_ref()
                    .map(serde_json::to_string)
                    .transpose()?,
                posting.flag.map(|flag| flag.to_string()),
                serde_json::to_string(&posting.metadata)?,
                posting.inferred,
                posting.running_balance.map(|amount| amount.to_string()),
                posting.units_precision,
            ])?;
        }
        Ok(id)
    }
}

fn write_transactions(db: &Transaction<'_>, ledger: &Ledger) -> Result<(usize, usize), StoreError> {
    let mut stmts = TxnInsertStmts::prepare(db, false)?;
    let mut flows = BTreeMap::<(i32, u32), BTreeMap<(&str, &str), Decimal>>::new();
    let mut cost_flows = BTreeMap::<(i32, u32), BTreeMap<(&str, &str), Decimal>>::new();
    let (mut transaction_count, mut posting_count) = (0, 0);
    for txn in ledger.transactions() {
        transaction_count += 1;
        posting_count += txn.postings.len();
        let fingerprint = cache::txn_fingerprint(txn);
        stmts.insert_txn(txn, &fingerprint)?;
        let ym = (txn.date.year(), txn.date.month());
        let month_flows = flows.entry(ym).or_default();
        let month_cost_flows = cost_flows.entry(ym).or_default();
        for posting in &txn.postings {
            if let Some(units) = &posting.units {
                let balance = month_flows
                    .entry((posting.account.as_str(), units.commodity.as_str()))
                    .or_default();
                *balance = balance.checked_add(units.number)?;
                let (cost_amount, cost_commodity) =
                    posting_cost_amount(units, posting.cost.as_ref())?;
                let cost_balance = month_cost_flows
                    .entry((posting.account.as_str(), cost_commodity))
                    .or_default();
                *cost_balance = cost_balance.checked_add(cost_amount)?;
            }
        }
    }
    drop(stmts);
    let mut insert_flow = db.prepare(
        "INSERT INTO monthly_account_flows(month, account, commodity, amount) VALUES (?1, ?2, ?3, ?4)",
    )?;
    for ((year, month), amounts) in flows {
        let bucket = format!("{year:04}-{month:02}");
        for ((account, commodity), amount) in amounts {
            insert_flow.execute(params![bucket, account, commodity, amount.to_string()])?;
        }
    }
    let mut insert_cost_flow = db.prepare(
        "INSERT INTO monthly_account_cost_flows(month, account, commodity, amount) VALUES (?1, ?2, ?3, ?4)",
    )?;
    for ((year, month), amounts) in cost_flows {
        let bucket = format!("{year:04}-{month:02}");
        for ((account, commodity), amount) in amounts {
            insert_cost_flow.execute(params![bucket, account, commodity, amount.to_string()])?;
        }
    }
    Ok((transaction_count, posting_count))
}

pub(crate) fn write_directives(db: &Transaction<'_>, ledger: &Ledger) -> Result<(), StoreError> {
    let mut insert_account = db.prepare(
        "INSERT INTO accounts(account, account_type, open_date, close_date, data) VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    for (name, account) in &ledger.accounts {
        insert_account.execute(params![
            name,
            account.account_type.map(|kind| kind.as_str()),
            account.opened,
            account.closed,
            serde_json::to_string(account)?,
        ])?;
    }
    let mut insert_price = db.prepare(
        "INSERT INTO prices(date, commodity, quote, amount, entry_order, data) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?;
    let mut insert_balance = db.prepare(
        "INSERT INTO balances(date, account, commodity, expected, actual, delta, passed, entry_order, data)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
    )?;
    let mut insert_custom = db.prepare(
        "INSERT INTO customs(date, custom_type, entry_order, data, values_json) VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    let mut insert_note = db.prepare(
        "INSERT INTO notes(date, account, comment, entry_order, data) VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    let mut insert_query = db.prepare(
        "INSERT INTO queries(date, name, query_string, entry_order, data) VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    for entry in &ledger.entries {
        match entry {
            Entry::Price(price) => insert_price.execute(params![
                price.date,
                price.commodity,
                price.amount.commodity,
                price.amount.number.to_string(),
                price.entry_order,
                serde_json::to_string(price)?,
            ])?,
            Entry::Balance(balance) => {
                let status = balance.status.as_ref();
                insert_balance.execute(params![
                    balance.date,
                    balance.account,
                    balance.amount.commodity,
                    balance.amount.number.to_string(),
                    status.map(|s| s.actual.to_string()),
                    status.map(|s| s.delta.to_string()),
                    status.map(|s| s.passed),
                    balance.entry_order,
                    serde_json::to_string(balance)?,
                ])?
            }
            Entry::Custom(custom) => insert_custom.execute(params![
                custom.date,
                custom.custom_type,
                custom.entry_order,
                serde_json::to_string(custom)?,
                serde_json::to_string(&custom.values)?,
            ])?,
            Entry::Note(note) => insert_note.execute(params![
                note.date,
                note.account,
                note.comment,
                note.entry_order,
                serde_json::to_string(note)?,
            ])?,
            Entry::Query(query) => insert_query.execute(params![
                query.date,
                query.name,
                query.query_string,
                query.entry_order,
                serde_json::to_string(query)?,
            ])?,
            _ => continue,
        };
    }
    let mut insert_diagnostic = db.prepare(
        "INSERT INTO diagnostics(severity, message, source_file, source_line, source_end_line, raw_text)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?;
    for diagnostic in &ledger.diagnostics {
        let severity = match diagnostic.severity {
            Severity::Warning => "warning",
            Severity::Error => "error",
        };
        insert_diagnostic.execute(params![
            severity,
            diagnostic.message,
            journal::source_path_bytes(&diagnostic.span.file).as_ref(),
            diagnostic.span.line,
            diagnostic.span.end_line,
            diagnostic.span.raw_text,
        ])?;
    }
    Ok(())
}

pub(crate) fn posting_cost_amount<'a>(
    units: &'a Amount,
    cost: Option<&'a CostSpec>,
) -> Result<(Decimal, &'a str), StoreError> {
    let Some(spec) = cost else {
        return Ok((units.number, units.commodity.as_str()));
    };
    let unit = spec.unit_cost.as_ref();
    let total = spec.total_cost.as_ref();
    let Some(base) = unit.or(total) else {
        return Ok((units.number, units.commodity.as_str()));
    };
    let mut number = match unit {
        Some(unit) => units.number.mul_rounded_to_max_scale(unit.number)?,
        None => Decimal::ZERO,
    };
    if let Some(total) = total {
        if total.commodity != base.commodity {
            return Err(StoreError::InvalidData(
                "posting has conflicting cost currencies".into(),
            ));
        }
        let weighted_total = match units.number.cmp(&Decimal::ZERO) {
            std::cmp::Ordering::Less => total.number.checked_neg()?,
            std::cmp::Ordering::Equal => Decimal::ZERO,
            std::cmp::Ordering::Greater => total.number,
        };
        number = number.checked_add(weighted_total)?;
    }
    Ok((number, base.commodity.as_str()))
}

fn elapsed_us(started: Instant) -> u64 {
    started.elapsed().as_micros().try_into().unwrap_or(u64::MAX)
}
