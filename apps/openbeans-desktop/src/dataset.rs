use std::{
    env, fs,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, ensure};
use chrono::{Local, NaiveDate};
use openbeans_core::{
    Diagnostic, IncludePattern, Ledger, Severity, SourceFile, book, generate_demo, parse,
    parser::include_matches,
};
use openbeans_store::{
    CachedStoreLoad, IndexCache, JournalFilter, LedgerStore, LoadMetrics, Store,
    check_source_changed,
};
use rune::Waker;

pub(crate) const DEMO_CHECKING: &str = "Assets:US:Chase:Checking";

pub struct Dataset {
    pub root: PathBuf,
    pub ledger: Ledger,
    pub store: Store,
    pub from: NaiveDate,
    pub to: NaiveDate,
    pub currency: String,
    pub index_us: u64,
    pub load_elapsed_us: u64,
    pub load_metrics: LoadMetrics,
    pub ledger_full: bool,
    pub flagged_count: usize,
    pub revision: u64,
    pub attention: Option<String>,
}

impl Dataset {
    pub fn load(path: &Path) -> Result<Self> {
        let root =
            std::path::absolute(path).with_context(|| format!("Resolve {}", display_path(path)))?;
        let meta = fs::metadata(&root).with_context(|| format!("Read {}", display_path(&root)))?;
        ensure!(
            meta.is_file(),
            "{} is not a ledger file",
            display_path(&root)
        );
        let cached = LedgerStore::open_or_build_cached(&root, None)
            .with_context(|| format!("Open or build cached index for {}", display_path(&root)))?;
        Self::from_cached_load(root, cached)
    }

    pub fn rebuild_cache(path: &Path) -> Result<Self> {
        let root =
            std::path::absolute(path).with_context(|| format!("Resolve {}", display_path(path)))?;
        let meta = fs::metadata(&root).with_context(|| format!("Read {}", display_path(&root)))?;
        ensure!(
            meta.is_file(),
            "{} is not a ledger file",
            display_path(&root)
        );
        let cached = LedgerStore::rebuild_cache(&root, None)
            .with_context(|| format!("Rebuild cached index for {}", display_path(&root)))?;
        Self::from_cached_load(root, cached)
    }

    pub fn ensure_full_ledger(&mut self) {
        if self.ledger_full {
            return;
        }
        let mut ledger = parse(&self.root);
        if !ledger.manifest.is_empty() {
            book(&mut ledger);
            self.ledger = ledger;
            self.ledger_full = true;
            self.revision = self.revision.wrapping_add(1);
        }
    }

    fn from_cached_load(root: PathBuf, load: CachedStoreLoad) -> Result<Self> {
        let CachedStoreLoad {
            store,
            meta,
            ledger,
            metrics,
            elapsed_us,
        } = load;
        let (ledger, ledger_full) = match ledger {
            Some(full) => (full, true),
            None => (store.hydrate_cached_ledger(&meta)?, false),
        };
        let attention = attention_message(&root, &ledger.diagnostics);
        let today = Local::now().date_naive();
        let from = meta.date_from.unwrap_or(today);
        let to = meta.date_to.unwrap_or(from);
        let currency = if meta.operating_currency.is_empty() {
            "USD".to_owned()
        } else {
            meta.operating_currency
        };
        let index_us = if metrics.cache_hit {
            elapsed_us
        } else {
            metrics.index_us
        };
        let flagged_count = store
            .count_journal(&JournalFilter {
                flag: Some('!'),
                ..JournalFilter::default()
            })
            .map(|t| t.value)
            .unwrap_or(0);
        Ok(Self {
            root,
            ledger,
            store,
            from,
            to,
            currency,
            index_us,
            load_elapsed_us: elapsed_us,
            load_metrics: metrics,
            ledger_full,
            flagged_count,
            revision: 0,
            attention,
        })
    }

    fn watch(&self) -> Watch {
        Watch::capture(&self.root, &self.ledger, self.revision)
    }
}

/// Shortens home paths and omits absolute parent directories outside the home.
pub(crate) fn display_path(path: &Path) -> String {
    if !path.is_absolute() {
        return path.display().to_string();
    }
    if let Some(home) = env::home_dir()
        && let Ok(relative) = path.strip_prefix(home)
    {
        if relative.as_os_str().is_empty() {
            return "~".into();
        }
        return format!("~{}{}", std::path::MAIN_SEPARATOR, relative.display());
    }
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

fn format_diagnostic(root: &Path, diagnostic: &Diagnostic) -> String {
    let file = &diagnostic.span.file;
    let file = root
        .parent()
        .and_then(|base| file.strip_prefix(base).ok())
        .unwrap_or(file);
    format!(
        "{}:{}: {}",
        display_path(file),
        diagnostic.span.line,
        diagnostic.message
    )
}

fn attention_message(root: &Path, diagnostics: &[Diagnostic]) -> Option<String> {
    diagnostics
        .iter()
        .find(|diag| diag.severity == Severity::Error)
        .or_else(|| diagnostics.first())
        .map(|diag| {
            let mut attention = format_diagnostic(root, diag);
            let other = diagnostics.len().saturating_sub(1);
            if other > 0 {
                attention.push_str(&format!(" (+{other} more)"));
            }
            attention
        })
}

struct BookSource {
    root: PathBuf,
    ledger: Ledger,
}

impl BookSource {
    fn read(path: &Path) -> Result<Self> {
        let root =
            std::path::absolute(path).with_context(|| format!("Resolve {}", display_path(path)))?;
        let meta = fs::metadata(&root).with_context(|| format!("Read {}", display_path(&root)))?;
        ensure!(
            meta.is_file(),
            "{} is not a ledger file",
            display_path(&root)
        );
        let mut ledger = parse(&root);
        if ledger.manifest.is_empty() {
            return Err(anyhow!(
                "{}",
                ledger
                    .diagnostics
                    .first()
                    .map_or("Could not read the ledger", |d| d.message.as_str())
            ));
        }
        book(&mut ledger);
        Ok(Self { root, ledger })
    }

    fn first_error(&self) -> Option<&Diagnostic> {
        self.ledger
            .diagnostics
            .iter()
            .find(|diag| diag.severity == Severity::Error)
    }

    fn message(&self, diagnostic: &Diagnostic) -> String {
        format_diagnostic(&self.root, diagnostic)
    }

    fn index_incremental(self, started: Instant) -> Result<Dataset> {
        let attention = attention_message(&self.root, &self.ledger.diagnostics);
        let Self { root, ledger } = self;
        let mut dates = ledger.entries.iter().map(openbeans_core::Entry::date);
        let from = dates.next().unwrap_or_else(|| Local::now().date_naive());
        let to = dates.next_back().unwrap_or(from);
        let currency = ledger
            .operating_currencies()
            .next()
            .or_else(|| {
                ledger.entries.iter().find_map(|entry| {
                    if let openbeans_core::Entry::Price(price) = entry {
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
            .to_owned();

        let cache = IndexCache::new(IndexCache::default_dir());
        fs::create_dir_all(cache.cache_dir())?;
        let db_path = cache.db_path_for_root(&root)?;
        let parse_us = ledger.metrics.parse_us;
        let book_us = ledger.metrics.book_us;

        if db_path.is_file()
            && let Ok(mut store) = Store::open(&db_path)
            && let Ok(stats) = store.apply_incremental_update_with_root(&root, &ledger)
        {
            let load_elapsed_us = micros(started.elapsed());
            let flagged_count = store
                .count_journal(&JournalFilter {
                    flag: Some('!'),
                    ..JournalFilter::default()
                })
                .map(|t| t.value)
                .unwrap_or(0);
            return Ok(Dataset {
                root,
                ledger,
                store,
                from,
                to,
                currency,
                index_us: stats.elapsed_us,
                load_elapsed_us,
                load_metrics: LoadMetrics {
                    cache_hit: false,
                    cache_path: Some(db_path),
                    parse_us,
                    book_us,
                    index_us: stats.elapsed_us,
                    incremental: stats.incremental,
                    delta_txns: stats.delta_txns,
                },
                ledger_full: true,
                flagged_count,
                revision: 0,
                attention,
            });
        }

        // Fallback to rebuilding the persistent cache DB cleanly.
        let cached = LedgerStore::rebuild_cache(&root, None)?;
        Dataset::from_cached_load(root, cached)
    }
}

pub fn micros(duration: Duration) -> u64 {
    duration.as_micros().try_into().unwrap_or(u64::MAX)
}

pub fn demo_path() -> Result<PathBuf> {
    let cache = env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))
        .or_else(|| env::var_os("LOCALAPPDATA").map(PathBuf::from))
        .ok_or_else(|| anyhow!("No user cache directory is configured; open a file with --file"))?;
    demo_in(&cache)
}

fn demo_in(cache: &Path) -> Result<PathBuf> {
    // A new demo edition must not reuse or overwrite an existing user's sample files.
    let demo_root = cache.join("openbeans-demo");
    let destination = demo_root.join("us-v1");
    let main = destination.join("main.beancount");
    if !main.is_file() {
        fs::create_dir_all(&demo_root)?;
        let stage = tempfile::Builder::new()
            .prefix(".openbeans-demo-")
            .tempdir_in(&demo_root)?;
        generate_demo(stage.path())?;
        // Only a complete include tree becomes discoverable, even during concurrent launches.
        match fs::rename(stage.path(), &destination) {
            Ok(()) => {}
            Err(_) if main.is_file() => {}
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("Install demo in {}", display_path(&destination)));
            }
        }
    }
    Ok(main)
}

struct Watch {
    root: PathBuf,
    revision: u64,
    files: Vec<SourceFile>,
    includes: Vec<IncludePattern>,
}

impl Watch {
    fn capture(root: &Path, ledger: &Ledger, revision: u64) -> Self {
        Self {
            root: root.to_owned(),
            revision,
            files: ledger.manifest.clone(),
            includes: ledger.include_patterns.clone(),
        }
    }

    fn reload(&self, started: Instant) -> (Result<Dataset>, Option<Self>) {
        let source = match BookSource::read(&self.root) {
            Ok(source) => source,
            Err(error) => return (Err(error), None),
        };
        if let Some(error) = source.first_error() {
            let message = source.message(error);
            // If any matched file was unreadable, keep probing: its recovery might not
            // change the set of include paths. Otherwise watch the rejected bytes so a
            // stable invalid edit does not rebuild, and an exact revert is noticed.
            let files: std::collections::HashSet<_> = source
                .ledger
                .manifest
                .iter()
                .map(|file| &file.path)
                .collect();
            let complete = files.contains(&source.root)
                && source
                    .ledger
                    .include_patterns
                    .iter()
                    .all(|include| include.paths.iter().all(|path| files.contains(path)));
            return (
                Err(anyhow!(message)),
                complete.then(|| Self::capture(&source.root, &source.ledger, self.revision)),
            );
        }
        (source.index_incremental(started), None)
    }

    fn changed(&self) -> Result<bool> {
        if check_source_changed(&self.files)? {
            return Ok(true);
        }
        for include in &self.includes {
            if include_matches(&include.pattern).map_err(|error| anyhow!(error))? != include.paths {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

enum Request {
    Open { ticket: u64, root: PathBuf },
    Rebuild { ticket: u64, root: PathBuf },
    Adopt { watch: Watch, retired: Box<Dataset> },
    Retire(Box<Dataset>),
}

#[derive(Clone, Copy)]
pub enum Cause {
    Open(u64),
    Rebuild(u64),
    Reload(u64),
}

pub struct Outcome {
    pub cause: Cause,
    pub data: Result<Dataset>,
    pub elapsed_us: u64,
}

pub struct Worker {
    requests: Sender<Request>,
    pub results: Receiver<Outcome>,
}

impl Worker {
    pub fn start(data: &Dataset, waker: Waker) -> Result<Self> {
        let (requests, jobs) = mpsc::channel();
        let (reports, results) = mpsc::channel();
        let mut watch = data.watch();
        thread::Builder::new()
            .name("openbeans-ledger".into())
            .spawn(move || {
                let interval = Duration::from_millis(1200);
                let mut rejected: Option<Watch> = None;
                let mut retry = false;
                loop {
                    let (cause, data, start) = match jobs.recv_timeout(interval) {
                        Ok(Request::Adopt {
                            watch: next,
                            retired,
                        }) => {
                            watch = next;
                            rejected = None;
                            retry = false;
                            drop(retired);
                            continue;
                        }
                        Ok(Request::Retire(retired)) => {
                            drop(retired);
                            continue;
                        }
                        Ok(Request::Open { ticket, root }) => {
                            let start = Instant::now();
                            (Cause::Open(ticket), Dataset::load(&root), start)
                        }
                        Ok(Request::Rebuild { ticket, root }) => {
                            let start = Instant::now();
                            (Cause::Rebuild(ticket), Dataset::rebuild_cache(&root), start)
                        }
                        Err(RecvTimeoutError::Timeout) => {
                            let start = Instant::now();
                            let data = match rejected.as_ref().unwrap_or(&watch).changed() {
                                Ok(false) if !retry => continue,
                                Ok(_) => {
                                    let (data, attempted) = watch.reload(start);
                                    retry = data.is_err() && attempted.is_none();
                                    rejected = attempted;
                                    data
                                }
                                Err(error) => {
                                    retry = true;
                                    Err(error)
                                }
                            };
                            (Cause::Reload(watch.revision), data, start)
                        }
                        Err(RecvTimeoutError::Disconnected) => break,
                    };
                    if reports
                        .send(Outcome {
                            cause,
                            data,
                            elapsed_us: micros(start.elapsed()),
                        })
                        .is_err()
                    {
                        break;
                    }
                    waker();
                }
            })
            .context("Start ledger loader")?;
        Ok(Self { requests, results })
    }

    pub fn open(&self, ticket: u64, root: PathBuf) -> bool {
        self.requests.send(Request::Open { ticket, root }).is_ok()
    }

    pub fn rebuild(&self, ticket: u64, root: PathBuf) -> bool {
        self.requests
            .send(Request::Rebuild { ticket, root })
            .is_ok()
    }

    pub fn adopt(&self, data: &Dataset, old: Dataset) {
        let _ = self.requests.send(Request::Adopt {
            watch: data.watch(),
            retired: Box::new(old),
        });
    }

    pub fn retire(&self, old: Dataset) {
        let _ = self.requests.send(Request::Retire(Box::new(old)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_is_a_complete_reusable_include_tree() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("openbeans-demo/main.beancount");
        fs::create_dir_all(old.parent().unwrap()).unwrap();
        fs::write(&old, "; an existing demo with local edits\n").unwrap();
        let main = demo_in(dir.path()).unwrap();
        assert_ne!(main, old);
        assert_eq!(
            fs::read_to_string(&old).unwrap(),
            "; an existing demo with local edits\n"
        );
        use std::io::Write;
        let notes = main.parent().unwrap().join("queries.beancount");
        let mut file = fs::OpenOptions::new().append(true).open(&notes).unwrap();
        writeln!(file, "; local edit").unwrap();
        assert_eq!(demo_in(dir.path()).unwrap(), main);
        assert!(
            fs::read_to_string(notes)
                .unwrap()
                .ends_with("; local edit\n")
        );
        let ledger = parse(&main);
        assert_eq!(ledger.counts.total, 25_333);
        assert_eq!(ledger.manifest.len(), 17);
    }
}
