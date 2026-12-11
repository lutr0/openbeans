use std::{
    fs::{self, File, OpenOptions},
    path::PathBuf,
    sync::{
        Arc, Mutex, MutexGuard, RwLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

use anyhow::{Context, Result, ensure};
use openbeans_core::{Ledger, Severity};
use openbeans_store::{CachedLedgerMeta, IndexCache, LoadMetrics, Store, check_manifest_changed};
use serde::Serialize;

use crate::{
    http::{ApiError, ApiResult},
    mutations::MutationState,
};

#[derive(Clone, Copy, Serialize)]
pub(crate) struct PublicMetrics {
    pub cache_hit: bool,
    pub incremental: bool,
    pub delta_txns: usize,
    pub elapsed_us: u64,
    pub parse_us: u64,
    pub book_us: u64,
    pub index_us: u64,
}

impl PublicMetrics {
    fn initial(metrics: &LoadMetrics, ledger: &Ledger, started: Instant) -> Self {
        Self {
            cache_hit: metrics.cache_hit,
            incremental: metrics.incremental,
            delta_txns: metrics.delta_txns,
            elapsed_us: micros(started),
            parse_us: ledger.metrics.parse_us,
            book_us: ledger.metrics.book_us,
            index_us: metrics.index_us,
        }
    }
}

struct SharedLedger {
    meta: Arc<CachedLedgerMeta>,
    ledger: Arc<Ledger>,
    metrics: PublicMetrics,
    revision: u64,
}

pub(crate) struct View {
    pub store: Store,
    pub meta: Arc<CachedLedgerMeta>,
    pub ledger: Arc<Ledger>,
    pub metrics: PublicMetrics,
    pub revision: u64,
    pub attention: bool,
}

pub(crate) struct LedgerState {
    pub root: PathBuf,
    pub read_only: bool,
    pub mutations: MutationState,
    db_path: PathBuf,
    generation: RwLock<SharedLedger>,
    writer: Mutex<Store>,
    edit_gate: Mutex<()>,
    stale: AtomicBool,
    // The desktop uses a different index directory. Another server must not
    // remove or rebuild this same database while its WAL is open here.
    _cache_lock: File,
}

impl LedgerState {
    pub fn open(root: PathBuf, read_only: bool) -> Result<Self> {
        let started = Instant::now();
        let cache = IndexCache::new(IndexCache::default_dir().join("serve"));
        fs::create_dir_all(cache.cache_dir())?;
        let db_path = cache.db_path_for_root(&root)?;
        let cache_lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(db_path.with_extension("lock"))?;
        cache_lock
            .try_lock()
            .context("This ledger's server cache is already in use")?;
        let loaded = cache.open_or_build(&root)?;
        // On an index hit the non-SQL editing and BQL engines still need the
        // booked directives. Only reuse the index if both views agree.
        let (ledger, meta, metrics) = if let Some(ledger) = loaded.ledger {
            let metrics = PublicMetrics::initial(&loaded.metrics, &ledger, started);
            (ledger, loaded.meta, metrics)
        } else {
            let ledger = openbeans_core::load(&root);
            ensure!(
                IndexCache::manifest_hash(&ledger) == loaded.meta.manifest_hash,
                "Ledger changed during startup; try again"
            );
            let metrics = PublicMetrics::initial(&loaded.metrics, &ledger, started);
            (ledger, loaded.meta, metrics)
        };
        Ok(Self {
            root,
            read_only,
            mutations: MutationState::default(),
            db_path,
            generation: RwLock::new(SharedLedger {
                meta: Arc::new(meta),
                ledger: Arc::new(ledger),
                metrics,
                revision: 1,
            }),
            writer: Mutex::new(loaded.store),
            edit_gate: Mutex::new(()),
            stale: AtomicBool::new(false),
            _cache_lock: cache_lock,
        })
    }

    pub fn view(&self) -> ApiResult<View> {
        if let Some(view) = self.pin()? {
            return Ok(view);
        }
        // Only needed in the interval after SQLite committed and before the
        // writer published matching in-memory metadata. Ordinary reads do not
        // acquire the writer lock, even when a full index rebuild is underway.
        let _writer = self.writer.lock().map_err(|_| ApiError::internal())?;
        self.pin()?.ok_or_else(ApiError::internal)
    }

    fn pin(&self) -> ApiResult<Option<View>> {
        let generation = self.generation.read().map_err(|_| ApiError::internal())?;
        let (store, manifest_hash) =
            Store::open_readonly_snapshot(&self.db_path).map_err(|_| ApiError::internal())?;
        Ok(
            (manifest_hash == generation.meta.manifest_hash).then(|| View {
                store,
                meta: Arc::clone(&generation.meta),
                ledger: Arc::clone(&generation.ledger),
                metrics: generation.metrics,
                revision: generation.revision,
                attention: self.stale.load(Ordering::Relaxed)
                    || !generation.meta.diagnostics.is_empty(),
            }),
        )
    }

    pub fn mutation_guard(&self) -> ApiResult<MutexGuard<'_, ()>> {
        self.edit_gate.lock().map_err(|_| ApiError::internal())
    }

    // Caller holds edit_gate across a source write and reload.
    pub fn reload(&self) -> ApiResult<()> {
        self.refresh(false)
    }

    pub fn rebuild(&self) -> ApiResult<()> {
        let _edit = self.mutation_guard()?;
        self.refresh(true)
    }

    pub fn watch_once(&self) {
        let Ok(_edit) = self.edit_gate.try_lock() else {
            return;
        };
        let Ok(generation) = self.generation.read() else {
            return;
        };
        let changed =
            check_manifest_changed(&generation.meta.manifest, &generation.meta.include_patterns);
        drop(generation);
        let stale = match changed {
            Ok(false) => false,
            Ok(true) => self.reload().is_err(),
            Err(_) => true,
        };
        self.stale.store(stale, Ordering::Relaxed);
    }

    fn refresh(&self, rebuild: bool) -> ApiResult<()> {
        let started = Instant::now();
        let mut ledger = openbeans_core::parse(&self.root);
        if ledger.manifest.is_empty()
            || ledger
                .diagnostics
                .iter()
                .any(|diag| diag.severity == Severity::Error)
        {
            self.stale.store(true, Ordering::Relaxed);
            return Err(ApiError::conflict(
                "Ledger contains errors; the last valid index is still active",
            ));
        }
        // A failed assertion is information to publish, not a parse failure.
        openbeans_core::book(&mut ledger);
        let meta = CachedLedgerMeta::from_ledger(&self.root, &ledger);
        if check_manifest_changed(&meta.manifest, &meta.include_patterns)
            .map_err(|_| ApiError::internal())?
        {
            return Err(ApiError::conflict(
                "Ledger changed while it was being read; retry",
            ));
        }
        let mut writer = self.writer.lock().map_err(|_| ApiError::internal())?;
        let current = self.generation.read().map_err(|_| ApiError::internal())?;
        if !rebuild && current.meta.manifest_hash == meta.manifest_hash {
            self.stale.store(false, Ordering::Relaxed);
            return Ok(());
        }
        let revision = current.revision + 1;
        drop(current);
        let (incremental, delta_txns, index_us) = if rebuild {
            let stats = writer.ingest(&ledger).map_err(|_| ApiError::internal())?;
            (false, stats.transaction_count, stats.elapsed_us)
        } else {
            let stats = writer
                .apply_incremental_update_with_root(&self.root, &ledger)
                .map_err(|_| ApiError::internal())?;
            (stats.incremental, stats.delta_txns, stats.elapsed_us)
        };
        let metrics = PublicMetrics {
            cache_hit: false,
            incremental,
            delta_txns,
            elapsed_us: micros(started),
            parse_us: ledger.metrics.parse_us,
            book_us: ledger.metrics.book_us,
            index_us,
        };
        *self.generation.write().map_err(|_| ApiError::internal())? = SharedLedger {
            meta: Arc::new(meta),
            ledger: Arc::new(ledger),
            metrics,
            revision,
        };
        self.stale.store(false, Ordering::Relaxed);
        Ok(())
    }
}

fn micros(started: Instant) -> u64 {
    started.elapsed().as_micros().try_into().unwrap_or(u64::MAX)
}
