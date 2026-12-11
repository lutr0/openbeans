use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use chrono::{Datelike, NaiveDate, Utc};
use openbeans_core::{
    Account, Amount, Balance, CostSpec, Custom, Decimal, Diagnostic, Entry, EntryCounts,
    HoldingLot, IncludePattern, Ledger, LedgerMetrics, LedgerOption, Note, Plugin, Posting, Price,
    PriceMap, PriceSpec, Query, Severity, SourceFile, Transaction, book, parse,
};
use rusqlite::{Connection, OptionalExtension, Transaction as SqlTransaction, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    SCHEMA_VERSION, Store, StoreError, TxnInsertStmts, check_manifest_changed, elapsed_us,
    ingest_in_tx, journal, posting_cost_amount, rebuild_search_names_in_tx, write_directives,
};

pub(crate) const ENGINE_VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), "-cache-v2");

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedLedgerMeta {
    pub root_path: PathBuf,
    pub manifest_hash: String,
    pub cached_at: String,
    pub counts: EntryCounts,
    pub options: Vec<LedgerOption>,
    pub plugins: Vec<Plugin>,
    pub manifest: Vec<SourceFile>,
    pub include_patterns: Vec<IncludePattern>,
    pub diagnostics: Vec<Diagnostic>,
    pub holdings: Vec<HoldingLot>,
    pub unsupported_warnings: Vec<Diagnostic>,
    pub operating_currency: String,
    pub date_from: Option<NaiveDate>,
    pub date_to: Option<NaiveDate>,
}

impl CachedLedgerMeta {
    pub fn from_ledger(root_path: &Path, ledger: &Ledger) -> Self {
        let manifest_hash =
            compute_manifest_hash(&ledger.manifest, &ledger.include_patterns, &ledger.options);
        let mut dates = ledger.entries.iter().map(Entry::date);
        let date_from = dates.next();
        let date_to = dates.next_back().or(date_from);
        let unsupported_warnings = ledger
            .diagnostics
            .iter()
            .filter(|diag| diag.severity == Severity::Warning)
            .cloned()
            .collect();
        Self {
            root_path: root_path.to_path_buf(),
            manifest_hash,
            cached_at: Utc::now().to_rfc3339(),
            counts: ledger.counts,
            options: ledger.options.clone(),
            plugins: ledger.plugins.clone(),
            manifest: ledger.manifest.clone(),
            include_patterns: ledger.include_patterns.clone(),
            diagnostics: ledger.diagnostics.clone(),
            holdings: ledger.holdings.clone(),
            unsupported_warnings,
            operating_currency: detect_operating_currency(ledger),
            date_from,
            date_to,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadMetrics {
    pub cache_hit: bool,
    pub cache_path: Option<PathBuf>,
    pub parse_us: u64,
    pub book_us: u64,
    pub index_us: u64,
    pub incremental: bool,
    pub delta_txns: usize,
}

pub struct CachedStoreLoad {
    pub store: Store,
    pub meta: CachedLedgerMeta,
    pub ledger: Option<Ledger>,
    pub metrics: LoadMetrics,
    pub elapsed_us: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IncrementalUpdateStats {
    pub elapsed_us: u64,
    pub incremental: bool,
    pub removed_txns: usize,
    pub added_txns: usize,
    pub delta_txns: usize,
    pub affected_months: usize,
    pub transaction_count: usize,
    pub posting_count: usize,
}

#[derive(Clone, Debug)]
pub struct IndexCache {
    cache_dir: PathBuf,
}

impl IndexCache {
    pub fn default_dir() -> PathBuf {
        env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .map(|dir| dir.join("openbeans"))
            .or_else(|| {
                env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache").join("openbeans"))
            })
            .or_else(|| env::var_os("LOCALAPPDATA").map(|dir| PathBuf::from(dir).join("openbeans")))
            .unwrap_or_else(|| env::temp_dir().join("openbeans-cache"))
    }

    pub fn new(cache_dir: impl Into<PathBuf>) -> Self {
        Self {
            cache_dir: cache_dir.into(),
        }
    }

    pub fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }

    pub fn db_path_for_root(&self, root: &Path) -> Result<PathBuf, StoreError> {
        let canonical = resolve_root_path(root)?;
        Ok(self.db_path_for_canonical(&canonical))
    }

    pub fn manifest_hash(ledger: &Ledger) -> String {
        compute_manifest_hash(&ledger.manifest, &ledger.include_patterns, &ledger.options)
    }

    pub fn open_or_build(&self, root: &Path) -> Result<CachedStoreLoad, StoreError> {
        let started = Instant::now();
        let canonical = resolve_root_path(root)?;
        let db_path = self.db_path_for_canonical(&canonical);
        if db_path.is_file() {
            match try_open_cached(&db_path, &canonical) {
                Ok(Some((store, meta))) => {
                    return Ok(CachedStoreLoad {
                        store,
                        meta,
                        ledger: None,
                        metrics: LoadMetrics {
                            cache_hit: true,
                            cache_path: Some(db_path),
                            parse_us: 0,
                            book_us: 0,
                            index_us: 0,
                            incremental: false,
                            delta_txns: 0,
                        },
                        elapsed_us: elapsed_us(started),
                    });
                }
                Ok(None) | Err(_) => {
                    remove_db_files(&db_path);
                }
            }
        }
        self.build_fresh(&canonical, &db_path, started)
    }

    pub fn rebuild(&self, root: &Path) -> Result<CachedStoreLoad, StoreError> {
        let started = Instant::now();
        let canonical = resolve_root_path(root)?;
        let db_path = self.db_path_for_canonical(&canonical);
        remove_db_files(&db_path);
        self.build_fresh(&canonical, &db_path, started)
    }

    pub fn invalidate(&self, root: &Path) -> Result<(), StoreError> {
        let canonical = resolve_root_path(root)?;
        let db_path = self.db_path_for_canonical(&canonical);
        remove_db_files(&db_path);
        Ok(())
    }

    fn db_path_for_canonical(&self, canonical: &Path) -> PathBuf {
        let mut hasher = Sha256::new();
        hasher.update(b"openbeans-root-v2:");
        hasher.update(SCHEMA_VERSION.to_le_bytes());
        hasher.update(ENGINE_VERSION.as_bytes());
        hasher.update([0]);
        hasher.update(journal::source_path_bytes(canonical).as_ref());
        let digest = hasher.finalize();
        let key = hex_encode(&digest[..16]);
        self.cache_dir.join(format!("index-{key}.sqlite3"))
    }

    fn build_fresh(
        &self,
        canonical: &Path,
        db_path: &Path,
        started: Instant,
    ) -> Result<CachedStoreLoad, StoreError> {
        fs::create_dir_all(&self.cache_dir)?;
        let mut ledger = parse(canonical);
        if ledger.manifest.is_empty() {
            let reason = ledger
                .diagnostics
                .first()
                .map_or("could not read ledger", |diag| diag.message.as_str());
            return Err(StoreError::InvalidData(reason.to_owned()));
        }
        book(&mut ledger);
        let meta = CachedLedgerMeta::from_ledger(canonical, &ledger);
        let index_started = Instant::now();
        let mut store = match Store::open(db_path) {
            Ok(store) => store,
            Err(_) => {
                remove_db_files(db_path);
                Store::open(db_path)?
            }
        };
        let (transaction_count, _posting_count) = {
            let db = store
                .conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let counts = ingest_in_tx(&db, &ledger)?;
            write_cache_meta_in_tx(&db, &meta)?;
            db.commit()?;
            counts
        };
        let index_us = elapsed_us(index_started);
        let parse_us = ledger.metrics.parse_us;
        let book_us = ledger.metrics.book_us;
        Ok(CachedStoreLoad {
            store,
            meta,
            ledger: Some(ledger),
            metrics: LoadMetrics {
                cache_hit: false,
                cache_path: Some(db_path.to_path_buf()),
                parse_us,
                book_us,
                index_us,
                incremental: false,
                delta_txns: transaction_count,
            },
            elapsed_us: elapsed_us(started),
        })
    }
}

impl Store {
    pub fn open_or_build_cached(
        root: &Path,
        cache_dir: Option<&Path>,
    ) -> Result<CachedStoreLoad, StoreError> {
        let cache = match cache_dir {
            Some(dir) => IndexCache::new(dir),
            None => IndexCache::new(IndexCache::default_dir()),
        };
        cache.open_or_build(root)
    }

    pub fn rebuild_cache(
        root: &Path,
        cache_dir: Option<&Path>,
    ) -> Result<CachedStoreLoad, StoreError> {
        let cache = match cache_dir {
            Some(dir) => IndexCache::new(dir),
            None => IndexCache::new(IndexCache::default_dir()),
        };
        cache.rebuild(root)
    }

    pub fn read_cache_meta(&self) -> Result<Option<CachedLedgerMeta>, StoreError> {
        let meta_json: Option<String> = self
            .conn
            .query_row("SELECT meta_json FROM cache_meta WHERE id = 1", [], |row| {
                row.get(0)
            })
            .optional()?;
        meta_json
            .map(|json| serde_json::from_str(&json).map_err(StoreError::from))
            .transpose()
    }

    /// Reconstructs a lightweight `Ledger` from `CachedLedgerMeta` plus the small
    /// non-transaction directive tables (`accounts`, `prices`, `balances`, `customs`,
    /// `notes`, `queries`) so desktop workspaces can render immediately on a disk cache hit.
    pub fn hydrate_cached_ledger(&self, meta: &CachedLedgerMeta) -> Result<Ledger, StoreError> {
        let mut accounts = BTreeMap::<String, Account>::new();
        {
            let mut stmt = self
                .conn
                .prepare_cached("SELECT account, data FROM accounts")?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let name: String = row.get(0)?;
                let data: String = row.get(1)?;
                let account: Account = serde_json::from_str(&data)?;
                accounts.insert(name, account);
            }
        }

        let mut entries = Vec::new();
        let mut prices = PriceMap::default();
        {
            let mut stmt = self.conn.prepare_cached("SELECT data FROM prices")?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let data: String = row.get(0)?;
                let price: Price = serde_json::from_str(&data)?;
                prices.insert(price.date, price.commodity.clone(), price.amount.clone());
                entries.push(Entry::Price(price));
            }
        }
        {
            let mut stmt = self.conn.prepare_cached("SELECT data FROM balances")?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let data: String = row.get(0)?;
                let balance: Balance = serde_json::from_str(&data)?;
                entries.push(Entry::Balance(balance));
            }
        }
        {
            let mut stmt = self.conn.prepare_cached("SELECT data FROM customs")?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let data: String = row.get(0)?;
                let custom: Custom = serde_json::from_str(&data)?;
                entries.push(Entry::Custom(custom));
            }
        }
        {
            let mut stmt = self.conn.prepare_cached("SELECT data FROM notes")?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let data: String = row.get(0)?;
                let note: Note = serde_json::from_str(&data)?;
                entries.push(Entry::Note(note));
            }
        }
        {
            let mut stmt = self.conn.prepare_cached("SELECT data FROM queries")?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let data: String = row.get(0)?;
                let query: Query = serde_json::from_str(&data)?;
                entries.push(Entry::Query(query));
            }
        }
        entries.sort_by_key(|entry| (entry.date(), entry.entry_order()));

        Ok(Ledger {
            entries,
            options: meta.options.clone(),
            plugins: meta.plugins.clone(),
            accounts,
            prices,
            holdings: meta.holdings.clone(),
            diagnostics: meta.diagnostics.clone(),
            counts: meta.counts,
            manifest: meta.manifest.clone(),
            include_patterns: meta.include_patterns.clone(),
            metrics: LedgerMetrics::default(),
        })
    }

    pub fn apply_incremental_update(
        &mut self,
        ledger: &Ledger,
    ) -> Result<IncrementalUpdateStats, StoreError> {
        self.apply_incremental_inner(None, ledger)
    }

    pub fn apply_incremental_update_with_root(
        &mut self,
        root_path: &Path,
        ledger: &Ledger,
    ) -> Result<IncrementalUpdateStats, StoreError> {
        self.apply_incremental_inner(Some(root_path), ledger)
    }

    fn apply_incremental_inner(
        &mut self,
        root_override: Option<&Path>,
        ledger: &Ledger,
    ) -> Result<IncrementalUpdateStats, StoreError> {
        let started = Instant::now();
        let db = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;

        let cached_root = match root_override {
            Some(root) => Some(root.to_path_buf()),
            None => read_cached_root_in_tx(&db)?,
        };

        let mut existing_by_fp: HashMap<[u8; 32], Vec<(i64, String)>> = HashMap::new();
        let mut existing_count = 0usize;
        let mut corrupt_fingerprint = false;
        {
            let mut stmt = db.prepare("SELECT id, date, fingerprint FROM txns")?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let id: i64 = row.get(0)?;
                let date: String = row.get(1)?;
                let fp_bytes: Vec<u8> = row.get(2)?;
                let Ok(fp) = <[u8; 32]>::try_from(fp_bytes.as_slice()) else {
                    corrupt_fingerprint = true;
                    break;
                };
                existing_count += 1;
                existing_by_fp.entry(fp).or_default().push((id, date));
            }
        }
        if corrupt_fingerprint {
            let (transaction_count, posting_count) = ingest_in_tx(&db, ledger)?;
            if let Some(root) = &cached_root {
                let meta = CachedLedgerMeta::from_ledger(root, ledger);
                write_cache_meta_in_tx(&db, &meta)?;
            }
            db.commit()?;
            return Ok(IncrementalUpdateStats {
                elapsed_us: elapsed_us(started),
                incremental: false,
                removed_txns: existing_count,
                added_txns: transaction_count,
                delta_txns: transaction_count,
                affected_months: 0,
                transaction_count,
                posting_count,
            });
        }

        let mut new_txns: Vec<(&Transaction, [u8; 32])> = Vec::new();
        let mut new_count = 0usize;
        let mut expected_posting_count = 0usize;
        for txn in ledger.transactions() {
            new_count += 1;
            expected_posting_count += txn.postings.len();
            let fp = txn_fingerprint(txn);
            if let Some(bucket) = existing_by_fp.get_mut(&fp)
                && bucket.pop().is_some()
            {
                if bucket.is_empty() {
                    existing_by_fp.remove(&fp);
                }
                continue;
            }
            new_txns.push((txn, fp));
        }

        let mut removed: Vec<(i64, String)> = Vec::new();
        for bucket in existing_by_fp.into_values() {
            removed.extend(bucket);
        }

        let removed_count = removed.len();
        let added_count = new_txns.len();
        let delta_txns = removed_count.max(added_count);
        let baseline = existing_count.max(new_count);
        let should_fallback = existing_count == 0
            || new_count == 0
            || (baseline > 0 && delta_txns.saturating_mul(4) > baseline);

        if should_fallback {
            let (transaction_count, posting_count) = ingest_in_tx(&db, ledger)?;
            if let Some(root) = &cached_root {
                let meta = CachedLedgerMeta::from_ledger(root, ledger);
                write_cache_meta_in_tx(&db, &meta)?;
            }
            db.commit()?;
            return Ok(IncrementalUpdateStats {
                elapsed_us: elapsed_us(started),
                incremental: false,
                removed_txns: removed_count,
                added_txns: added_count,
                delta_txns,
                affected_months: 0,
                transaction_count,
                posting_count,
            });
        }

        let mut affected_months = BTreeSet::<String>::new();
        if !removed.is_empty() {
            let mut delete_fts = db.prepare(
                "INSERT INTO txn_fts(txn_fts, rowid, payee, narration, accounts_text, tags_text, links_text, meta_text)
                 SELECT 'delete', id, payee, narration, accounts_text, tags_text, links_text, meta_text
                 FROM txns WHERE id = ?1",
            )?;
            let mut delete_txn = db.prepare("DELETE FROM txns WHERE id = ?1")?;
            for (id, date) in &removed {
                if date.len() >= 7 {
                    affected_months.insert(date[..7].to_owned());
                }
                delete_fts.execute([*id])?;
                delete_txn.execute([*id])?;
            }
        }

        if !new_txns.is_empty() {
            let mut stmts = TxnInsertStmts::prepare(&db, true)?;
            for (txn, fp) in &new_txns {
                stmts.insert_txn(txn, fp)?;
                affected_months.insert(format!("{:04}-{:02}", txn.date.year(), txn.date.month()));
            }
        }

        for month in &affected_months {
            recompute_month_flows_in_tx(&db, month)?;
        }

        db.execute_batch(
            "DELETE FROM accounts;
             DELETE FROM prices;
             DELETE FROM balances;
             DELETE FROM customs;
             DELETE FROM notes;
             DELETE FROM queries;
             DELETE FROM diagnostics;",
        )?;
        write_directives(&db, ledger)?;
        rebuild_search_names_in_tx(&db)?;

        // Invariant check: verify txn and posting counts match the newly booked ledger.
        let actual_txns: usize = db.query_row("SELECT count(*) FROM txns", [], |row| row.get(0))?;
        let actual_postings: usize =
            db.query_row("SELECT count(*) FROM postings", [], |row| row.get(0))?;
        if actual_txns != new_count || actual_postings != expected_posting_count {
            let (transaction_count, posting_count) = ingest_in_tx(&db, ledger)?;
            if let Some(root) = &cached_root {
                let meta = CachedLedgerMeta::from_ledger(root, ledger);
                write_cache_meta_in_tx(&db, &meta)?;
            }
            db.commit()?;
            return Ok(IncrementalUpdateStats {
                elapsed_us: elapsed_us(started),
                incremental: false,
                removed_txns: removed_count,
                added_txns: added_count,
                delta_txns,
                affected_months: affected_months.len(),
                transaction_count,
                posting_count,
            });
        }

        if let Some(root) = &cached_root {
            let meta = CachedLedgerMeta::from_ledger(root, ledger);
            write_cache_meta_in_tx(&db, &meta)?;
        }
        db.commit()?;
        Ok(IncrementalUpdateStats {
            elapsed_us: elapsed_us(started),
            incremental: true,
            removed_txns: removed_count,
            added_txns: added_count,
            delta_txns,
            affected_months: affected_months.len(),
            transaction_count: new_count,
            posting_count: expected_posting_count,
        })
    }
}

fn recompute_month_flows_in_tx(db: &SqlTransaction<'_>, month: &str) -> Result<(), StoreError> {
    db.execute(
        "DELETE FROM monthly_account_flows WHERE month = ?1",
        [month],
    )?;
    db.execute(
        "DELETE FROM monthly_account_cost_flows WHERE month = ?1",
        [month],
    )?;
    let start = format!("{month}-01");
    let end = format!("{month}-31");
    let mut flows = BTreeMap::<(String, String), Decimal>::new();
    let mut cost_flows = BTreeMap::<(String, String), Decimal>::new();
    {
        let mut stmt = db.prepare(
            "SELECT p.account, p.commodity, p.amount, p.cost_json
             FROM txns t JOIN postings p ON p.txn_id = t.id
             WHERE t.date >= ?1 AND t.date <= ?2
               AND p.commodity IS NOT NULL AND p.amount IS NOT NULL",
        )?;
        let mut rows = stmt.query(params![start, end])?;
        while let Some(row) = rows.next()? {
            let account: String = row.get(0)?;
            let commodity: String = row.get(1)?;
            let amount_str: String = row.get(2)?;
            let cost_json: Option<String> = row.get(3)?;
            let number = Decimal::parse_str(&amount_str)?;
            let entry = flows
                .entry((account.clone(), commodity.clone()))
                .or_default();
            *entry = entry.checked_add(number)?;

            let units = Amount { number, commodity };
            let cost: Option<CostSpec> =
                cost_json.as_deref().map(serde_json::from_str).transpose()?;
            let (cost_number, cost_commodity) = posting_cost_amount(&units, cost.as_ref())?;
            let cost_entry = cost_flows
                .entry((account, cost_commodity.to_owned()))
                .or_default();
            *cost_entry = cost_entry.checked_add(cost_number)?;
        }
    }
    let mut insert_flow = db.prepare(
        "INSERT INTO monthly_account_flows(month, account, commodity, amount) VALUES (?1, ?2, ?3, ?4)",
    )?;
    for ((account, commodity), amount) in flows {
        insert_flow.execute(params![month, account, commodity, amount.to_string()])?;
    }
    let mut insert_cost_flow = db.prepare(
        "INSERT INTO monthly_account_cost_flows(month, account, commodity, amount) VALUES (?1, ?2, ?3, ?4)",
    )?;
    for ((account, commodity), amount) in cost_flows {
        insert_cost_flow.execute(params![month, account, commodity, amount.to_string()])?;
    }
    Ok(())
}

fn try_open_cached(
    db_path: &Path,
    canonical_root: &Path,
) -> Result<Option<(Store, CachedLedgerMeta)>, StoreError> {
    let conn = Connection::open(db_path)?;
    let version: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version != SCHEMA_VERSION {
        return Ok(None);
    }
    let store = Store::initialize(conn)?;
    let row: Option<(i64, String, String, Vec<u8>, String)> = store
        .conn
        .query_row(
            "SELECT schema_version, engine_version, manifest_hash, root_path, meta_json
             FROM cache_meta WHERE id = 1",
            [],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )
        .optional()?;
    let Some((schema_version, engine_version, manifest_hash, stored_root_bytes, meta_json)) = row
    else {
        return Ok(None);
    };
    if schema_version != SCHEMA_VERSION || engine_version != ENGINE_VERSION {
        return Ok(None);
    }
    if stored_root_bytes.as_slice() != journal::source_path_bytes(canonical_root).as_ref() {
        return Ok(None);
    }
    let meta: CachedLedgerMeta = serde_json::from_str(&meta_json)?;
    if meta.manifest_hash != manifest_hash {
        return Ok(None);
    }
    let expected_hash =
        compute_manifest_hash(&meta.manifest, &meta.include_patterns, &meta.options);
    if expected_hash != manifest_hash {
        return Ok(None);
    }
    if check_manifest_changed(&meta.manifest, &meta.include_patterns)? {
        return Ok(None);
    }
    Ok(Some((store, meta)))
}

pub(crate) fn read_cached_root_in_tx(
    db: &SqlTransaction<'_>,
) -> Result<Option<PathBuf>, StoreError> {
    db.query_row("SELECT root_path FROM cache_meta WHERE id = 1", [], |row| {
        journal::read_source_path(row, 0)
    })
    .optional()
    .map_err(StoreError::from)
}

pub(crate) fn write_cache_meta_in_tx(
    db: &SqlTransaction<'_>,
    meta: &CachedLedgerMeta,
) -> Result<(), StoreError> {
    let meta_json = serde_json::to_string(meta)?;
    db.execute(
        "INSERT OR REPLACE INTO cache_meta(id, schema_version, engine_version, manifest_hash, root_path, cached_at, meta_json)
         VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            SCHEMA_VERSION,
            ENGINE_VERSION,
            meta.manifest_hash,
            journal::source_path_bytes(&meta.root_path).as_ref(),
            meta.cached_at,
            meta_json,
        ],
    )?;
    Ok(())
}

fn resolve_root_path(root: &Path) -> Result<PathBuf, StoreError> {
    let meta = fs::metadata(root)?;
    if !meta.is_file() {
        return Err(StoreError::InvalidData(format!(
            "{} is not a ledger file",
            root.display()
        )));
    }
    Ok(fs::canonicalize(root)
        .unwrap_or_else(|_| std::path::absolute(root).unwrap_or_else(|_| root.to_path_buf())))
}

fn remove_db_files(db_path: &Path) {
    let _ = fs::remove_file(db_path);
    let mut wal = db_path.as_os_str().to_os_string();
    wal.push("-wal");
    let _ = fs::remove_file(wal);
    let mut shm = db_path.as_os_str().to_os_string();
    shm.push("-shm");
    let _ = fs::remove_file(shm);
}

pub(crate) fn compute_manifest_hash(
    manifest: &[SourceFile],
    include_patterns: &[IncludePattern],
    options: &[LedgerOption],
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"openbeans-manifest-v2:");
    hasher.update(SCHEMA_VERSION.to_le_bytes());
    hash_str(&mut hasher, ENGINE_VERSION);

    hasher.update((manifest.len() as u64).to_le_bytes());
    for file in manifest {
        let canonical = fs::canonicalize(&file.path).unwrap_or_else(|_| file.path.clone());
        hash_bytes(&mut hasher, journal::source_path_bytes(&canonical).as_ref());
        hasher.update(file.sha256);
        hasher.update(file.len.to_le_bytes());
        hasher.update((file.lines as u64).to_le_bytes());
    }

    hasher.update((include_patterns.len() as u64).to_le_bytes());
    for include in include_patterns {
        hash_str(&mut hasher, &include.pattern);
        hasher.update((include.paths.len() as u64).to_le_bytes());
        for path in &include.paths {
            hash_bytes(&mut hasher, journal::source_path_bytes(path).as_ref());
        }
    }

    hasher.update((options.len() as u64).to_le_bytes());
    for option in options {
        hash_str(&mut hasher, &option.key);
        hash_str(&mut hasher, &option.value);
    }

    hex_encode(&hasher.finalize())
}

pub(crate) fn txn_fingerprint(txn: &Transaction) -> [u8; 32] {
    let postings_hash = hash_postings(&txn.postings);
    let mut hasher = Sha256::new();
    hasher.update(txn.date.year().to_le_bytes());
    hasher.update(txn.date.month().to_le_bytes());
    hasher.update(txn.date.day().to_le_bytes());
    hasher.update(txn.entry_order.to_le_bytes());
    hasher.update((txn.flag as u32).to_le_bytes());
    hash_opt_str(&mut hasher, txn.payee.as_deref());
    hash_str(&mut hasher, &txn.narration);

    hasher.update((txn.tags.len() as u64).to_le_bytes());
    for tag in &txn.tags {
        hash_str(&mut hasher, tag);
    }
    hasher.update((txn.links.len() as u64).to_le_bytes());
    for link in &txn.links {
        hash_str(&mut hasher, link);
    }
    hasher.update((txn.metadata.len() as u64).to_le_bytes());
    for (k, v) in &txn.metadata {
        hash_str(&mut hasher, k);
        hash_str(&mut hasher, v);
    }
    hash_bytes(
        &mut hasher,
        journal::source_path_bytes(&txn.span.file).as_ref(),
    );
    hasher.update((txn.span.line as u64).to_le_bytes());
    hasher.update((txn.span.end_line as u64).to_le_bytes());
    hash_str(&mut hasher, &txn.span.raw_text);
    hasher.update(postings_hash);
    hasher.finalize().into()
}

fn hash_postings(postings: &[Posting]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update((postings.len() as u64).to_le_bytes());
    for posting in postings {
        hash_str(&mut hasher, &posting.account);
        hash_opt_amount(&mut hasher, posting.units.as_ref());
        hash_opt_cost(&mut hasher, posting.cost.as_ref());
        hash_opt_price(&mut hasher, posting.price.as_ref());
        match posting.flag {
            Some(ch) => {
                hasher.update([1]);
                hasher.update((ch as u32).to_le_bytes());
            }
            None => hasher.update([0]),
        }
        hasher.update((posting.metadata.len() as u64).to_le_bytes());
        for (k, v) in &posting.metadata {
            hash_str(&mut hasher, k);
            hash_str(&mut hasher, v);
        }
        hasher.update([u8::from(posting.inferred)]);
        match posting.running_balance {
            Some(bal) => {
                hasher.update([1]);
                hash_decimal(&mut hasher, bal);
            }
            None => hasher.update([0]),
        }
        match posting.units_precision {
            Some(prec) => hasher.update([1, prec]),
            None => hasher.update([0]),
        }
    }
    hasher.finalize().into()
}

fn hash_decimal(hasher: &mut Sha256, value: Decimal) {
    hasher.update(value.mantissa().to_le_bytes());
    hasher.update([value.scale()]);
}

fn hash_opt_amount(hasher: &mut Sha256, amount: Option<&Amount>) {
    match amount {
        Some(amount) => {
            hasher.update([1]);
            hash_decimal(hasher, amount.number);
            hash_str(hasher, &amount.commodity);
        }
        None => hasher.update([0]),
    }
}

fn hash_opt_cost(hasher: &mut Sha256, cost: Option<&CostSpec>) {
    match cost {
        Some(cost) => {
            hasher.update([1]);
            hash_opt_amount(hasher, cost.unit_cost.as_ref());
            hash_opt_amount(hasher, cost.total_cost.as_ref());
            match cost.date {
                Some(date) => {
                    hasher.update([1]);
                    hasher.update(date.year().to_le_bytes());
                    hasher.update(date.month().to_le_bytes());
                    hasher.update(date.day().to_le_bytes());
                }
                None => hasher.update([0]),
            }
            hash_opt_str(hasher, cost.label.as_deref());
        }
        None => hasher.update([0]),
    }
}

fn hash_opt_price(hasher: &mut Sha256, price: Option<&PriceSpec>) {
    match price {
        Some(price) => {
            hasher.update([1]);
            hash_decimal(hasher, price.amount.number);
            hash_str(hasher, &price.amount.commodity);
            hasher.update([u8::from(price.is_total)]);
        }
        None => hasher.update([0]),
    }
}

fn hash_opt_str(hasher: &mut Sha256, value: Option<&str>) {
    match value {
        Some(text) => {
            hasher.update([1]);
            hash_str(hasher, text);
        }
        None => hasher.update([0]),
    }
}

fn hash_str(hasher: &mut Sha256, value: &str) {
    hash_bytes(hasher, value.as_bytes());
}

fn hash_bytes(hasher: &mut Sha256, bytes: &[u8]) {
    hasher.update((bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

fn detect_operating_currency(ledger: &Ledger) -> String {
    ledger
        .operating_currencies()
        .next()
        .or_else(|| {
            ledger.entries.iter().find_map(|entry| {
                if let Entry::Price(price) = entry {
                    Some(price.amount.commodity.as_str())
                } else {
                    None
                }
            })
        })
        .or_else(|| {
            ledger
                .transactions()
                .flat_map(|txn| &txn.postings)
                .find_map(|posting| {
                    posting
                        .units
                        .as_ref()
                        .map(|amount| amount.commodity.as_str())
                })
        })
        .unwrap_or("USD")
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use openbeans_core::parse_text;

    #[test]
    fn incremental_update_maintains_fts5_integrity_and_handles_fallback() {
        let base_text = concat!(
            "2025-01-01 open Assets:Cash USD\n",
            "2025-01-01 open Expenses:Food USD\n",
            "2025-01-01 open Expenses:Travel USD\n",
            "2025-01-02 * \"Trader Joe's\" \"Apples\"\n  Expenses:Food 10 USD\n  Assets:Cash\n",
            "2025-01-03 * \"Whole Foods Market\" \"Bread\"\n  Expenses:Food 5 USD\n  Assets:Cash\n",
            "2025-01-04 * \"Amtrak\" \"Ticket\"\n  Expenses:Travel 20 USD\n  Assets:Cash\n",
            "2025-01-05 * \"Target\" \"Water\"\n  Expenses:Food 3 USD\n  Assets:Cash\n",
            "2025-01-06 * \"Blue Bottle Coffee\" \"Coffee\"\n  Expenses:Food 4 USD\n  Assets:Cash\n",
        );
        let mut base = parse_text("inc.beancount", base_text);
        book(&mut base);
        let mut store = Store::open_in_memory().unwrap();
        store.ingest(&base).unwrap();

        // Append 1 txn (1/6 = 16.6% <= 25%): incremental path
        let appended_text = format!(
            "{base_text}2025-02-01 * \"Bakery\" \"Croissant\"\n  Expenses:Food 6 USD\n  Assets:Cash\n"
        );
        let mut appended = parse_text("inc.beancount", &appended_text);
        book(&mut appended);
        let stats = store.apply_incremental_update(&appended).unwrap();
        assert!(stats.incremental);
        assert_eq!(stats.added_txns, 1);
        assert_eq!(stats.removed_txns, 0);
        assert_eq!(stats.delta_txns, 1);
        assert_eq!(stats.affected_months, 1);
        store
            .conn
            .execute_batch("INSERT INTO txn_fts(txn_fts) VALUES ('integrity-check');")
            .unwrap();
        store
            .conn
            .execute_batch("INSERT INTO name_fts(name_fts) VALUES ('integrity-check');")
            .unwrap();

        // Modify > 25% of txns: clean fallback to full rebuild
        let rewritten_text = concat!(
            "2025-01-01 open Assets:Cash USD\n",
            "2025-01-01 open Expenses:Food USD\n",
            "2025-01-02 * \"Alpha\" \"One\"\n  Expenses:Food 11 USD\n  Assets:Cash\n",
            "2025-01-03 * \"Beta\" \"Two\"\n  Expenses:Food 12 USD\n  Assets:Cash\n",
            "2025-01-04 * \"Gamma\" \"Three\"\n  Expenses:Food 13 USD\n  Assets:Cash\n",
        );
        let mut rewritten = parse_text("inc.beancount", rewritten_text);
        book(&mut rewritten);
        let stats = store.apply_incremental_update(&rewritten).unwrap();
        assert!(!stats.incremental);
        assert_eq!(stats.transaction_count, 3);
        store
            .conn
            .execute_batch("INSERT INTO txn_fts(txn_fts) VALUES ('integrity-check');")
            .unwrap();
    }

    #[test]
    fn corrupt_cache_db_and_schema_mismatch_auto_recover() {
        let dir = tempfile::tempdir().unwrap();
        let ledger_path = dir.path().join("main.beancount");
        let cache_dir = dir.path().join("cache");
        fs::write(
            &ledger_path,
            concat!(
                "option \"operating_currency\" \"USD\"\n",
                "2025-01-01 open Assets:Cash USD\n",
                "2025-01-01 open Expenses:Food USD\n",
                "2025-01-02 * \"Sweetgreen\" \"Lunch\"\n  Expenses:Food 15 USD\n  Assets:Cash\n",
            ),
        )
        .unwrap();

        let first = Store::open_or_build_cached(&ledger_path, Some(&cache_dir)).unwrap();
        assert!(!first.metrics.cache_hit);
        let db_path = first.metrics.cache_path.clone().unwrap();
        drop(first);

        // Warm hit
        let warm = Store::open_or_build_cached(&ledger_path, Some(&cache_dir)).unwrap();
        assert!(warm.metrics.cache_hit);
        assert_eq!(warm.metrics.parse_us, 0);
        assert_eq!(warm.metrics.book_us, 0);
        assert_eq!(warm.metrics.index_us, 0);
        drop(warm);

        // Case 1: Schema version mismatch
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.pragma_update(None, "user_version", 999).unwrap();
        }
        let recovered = Store::open_or_build_cached(&ledger_path, Some(&cache_dir)).unwrap();
        assert!(!recovered.metrics.cache_hit);
        assert_eq!(recovered.meta.counts.transaction, 1);
        drop(recovered);

        // Case 2: Corrupt meta_json
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute(
                "UPDATE cache_meta SET meta_json = '{corrupt' WHERE id = 1",
                [],
            )
            .unwrap();
        }
        let recovered = Store::open_or_build_cached(&ledger_path, Some(&cache_dir)).unwrap();
        assert!(!recovered.metrics.cache_hit);
        assert_eq!(recovered.meta.counts.transaction, 1);
        drop(recovered);

        // Case 3: Corrupt SQLite file (garbage bytes)
        fs::write(&db_path, b"not a valid sqlite database file at all").unwrap();
        let recovered = Store::open_or_build_cached(&ledger_path, Some(&cache_dir)).unwrap();
        assert!(!recovered.metrics.cache_hit);
        assert_eq!(recovered.meta.counts.transaction, 1);
    }
}
