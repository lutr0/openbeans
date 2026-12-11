use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use chrono::{Datelike, Months, NaiveDate};
use openbeans_core::{Decimal, Transaction};
use openbeans_store::{ConversionMode, JournalFilter};
use rune::{FileDialogOptions, TextEdit, Tx, Waker};

pub use crate::dataset::Dataset;
use crate::{
    dataset::{Cause, Outcome, Worker},
    inspector::AttachmentCache,
    overlays::{self, PaletteUi},
    quick_add::QuickAddUi,
    ui::count,
    views::{
        accounts::AccountsUi, holdings::HoldingsUi, import::ImportUi, journal::JournalUi,
        ledger::LedgerUi, overview::OverviewUi, queries::QueriesUi, triage::TriageUi,
    },
};

pub const EXTENSIONS: &[&str] = &["beancount", "bean"];
pub const DROP_EXTENSIONS: &[&str] = &["beancount", "bean", "xml", "mt940", "sta", "csv"];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Workspace {
    #[default]
    Overview,
    Journal,
    Accounts,
    Holdings,
    Queries,
    Ledger,
    Triage,
    Import,
}

impl Workspace {
    pub const ALL: [Self; 8] = [
        Self::Overview,
        Self::Journal,
        Self::Accounts,
        Self::Holdings,
        Self::Queries,
        Self::Ledger,
        Self::Triage,
        Self::Import,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::Journal => "Journal",
            Self::Accounts => "Accounts",
            Self::Holdings => "Holdings",
            Self::Queries => "Queries",
            Self::Ledger => "Ledger & Stats",
            Self::Triage => "Triage",
            Self::Import => "Import",
        }
    }

    pub const fn slug(self) -> &'static str {
        match self {
            Self::Overview => "overview",
            Self::Journal => "journal",
            Self::Accounts => "accounts",
            Self::Holdings => "holdings",
            Self::Queries => "queries",
            Self::Ledger => "ledger",
            Self::Triage => "triage",
            Self::Import => "import",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Period {
    #[default]
    Ytd,
    Year,
    Three,
    Five,
    Ten,
    All,
}

impl Period {
    pub const ALL: [Self; 6] = [
        Self::Ytd,
        Self::Year,
        Self::Three,
        Self::Five,
        Self::Ten,
        Self::All,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Ytd => "YTD",
            Self::Year => "1Y",
            Self::Three => "3Y",
            Self::Five => "5Y",
            Self::Ten => "10Y",
            Self::All => "All",
        }
    }

    pub fn window(self, oldest: NaiveDate, end: NaiveDate) -> (NaiveDate, NaiveDate) {
        let start = match self {
            Self::Ytd => NaiveDate::from_ymd_opt(end.year(), 1, 1)
                .expect("January is valid in the report year"),
            Self::All => oldest,
            _ => {
                let years = match self {
                    Self::Year => 1,
                    Self::Three => 3,
                    Self::Five => 5,
                    Self::Ten => 10,
                    _ => unreachable!(),
                };
                end.checked_sub_months(Months::new(12 * years))
                    .and_then(|date| date.succ_opt())
                    .unwrap_or(NaiveDate::MIN)
            }
        };
        (start, end)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedView {
    pub id: u64,
    pub name: String,
    pub filter: JournalFilter,
    pub builtin: bool,
}

fn default_saved_views() -> Vec<SavedView> {
    vec![
        SavedView {
            id: 1,
            name: "Flagged !".to_owned(),
            filter: JournalFilter {
                flag: Some('!'),
                ..JournalFilter::default()
            },
            builtin: true,
        },
        SavedView {
            id: 2,
            name: "Tax Deductible".to_owned(),
            filter: JournalFilter {
                tag: Some("tax-deductible".to_owned()),
                ..JournalFilter::default()
            },
            builtin: true,
        },
        SavedView {
            id: 3,
            name: "Large > 500".to_owned(),
            filter: JournalFilter {
                amount_min: Some(Decimal::new(500, 0).expect("500 is a valid decimal")),
                amount_min_exclusive: true,
                ..JournalFilter::default()
            },
            builtin: true,
        },
        SavedView {
            id: 4,
            name: "Travel".to_owned(),
            filter: JournalFilter {
                tag: Some("travel".to_owned()),
                ..JournalFilter::default()
            },
            builtin: true,
        },
    ]
}

pub struct Beans {
    pub data: Dataset,
    pub workspace: Workspace,
    pub dark: bool,
    pub period: Period,
    pub conversion: ConversionMode,
    pub saved_views: Vec<SavedView>,
    next_saved_view_id: u64,
    pub journal: JournalUi,
    pub overview: OverviewUi,
    pub accounts: AccountsUi,
    pub holdings: HoldingsUi,
    pub queries: QueriesUi,
    pub ledger: LedgerUi,
    pub triage: TriageUi,
    pub import: ImportUi,
    pub quick_add: QuickAddUi,
    pub attachments: AttachmentCache,
    pub palette: PaletteUi,
    pub inspector: Option<Transaction>,
    pub inspector_open: bool,
    pub path_picker: Option<TextEdit>,
    pub drop_hover: bool,
    pub watch_enabled: bool,
    worker: Option<Worker>,
    open_ticket: u64,
    pending_open: bool,
    reload_error: Option<String>,
    clock: f64,
    notice: Option<(String, f64)>,
}

impl Beans {
    pub fn new(data: Dataset, dark: bool, watch_enabled: bool) -> Self {
        let conversion = ConversionMode::Market(data.currency.clone());
        Self {
            data,
            dark,
            watch_enabled,
            workspace: Workspace::default(),
            period: Period::default(),
            conversion,
            saved_views: default_saved_views(),
            next_saved_view_id: 100,
            journal: JournalUi::default(),
            overview: OverviewUi::default(),
            accounts: AccountsUi::default(),
            holdings: HoldingsUi::default(),
            queries: QueriesUi::default(),
            ledger: LedgerUi::default(),
            triage: TriageUi::default(),
            import: ImportUi::default(),
            quick_add: QuickAddUi::default(),
            attachments: AttachmentCache::default(),
            palette: PaletteUi::default(),
            inspector: None,
            inspector_open: false,
            path_picker: None,
            drop_hover: false,
            worker: None,
            open_ticket: 0,
            pending_open: false,
            reload_error: None,
            clock: 0.0,
            notice: None,
        }
    }

    pub fn setup(&mut self, waker: Waker) {
        self.attachments.set_waker(waker.clone());
        self.ledger.set_waker(waker.clone());
        if self.watch_enabled {
            match Worker::start(&self.data, waker) {
                Ok(worker) => self.worker = Some(worker),
                Err(error) => self.toast(format!("Could not start file watching: {error}")),
            }
        }
    }

    pub fn poll(&mut self, now: f64, tx: &mut Tx) -> bool {
        self.clock = now;
        let mut changed = self.ledger.poll_update();
        while let Some(report) = self
            .worker
            .as_ref()
            .and_then(|worker| worker.results.try_recv().ok())
        {
            changed |= self.apply(report);
        }
        if let Some((_, deadline)) = &self.notice {
            if *deadline <= now {
                self.notice = None;
                changed = true;
            } else {
                tx.wake_after(Duration::from_secs_f64(deadline - now));
            }
        }
        changed
    }

    fn apply(&mut self, report: Outcome) -> bool {
        let (reload, rebuilt) = match report.cause {
            Cause::Open(ticket) if ticket == self.open_ticket && self.pending_open => {
                self.pending_open = false;
                (false, false)
            }
            Cause::Rebuild(ticket) if ticket == self.open_ticket && self.pending_open => {
                self.pending_open = false;
                (true, true)
            }
            Cause::Reload(revision) if revision == self.data.revision => (true, false),
            _ => {
                if let Ok(data) = report.data
                    && let Some(worker) = &self.worker
                {
                    worker.retire(data);
                }
                return false;
            }
        };
        let mut data = match report.data {
            Ok(data) => data,
            Err(error) => {
                let error = format!("{error:#}");
                if reload {
                    if self.reload_error.as_deref() == Some(error.as_str()) {
                        return false;
                    }
                    self.reload_error = Some(error.clone());
                    self.toast(format!("Kept the last good ledger: {error}"));
                } else {
                    self.toast(format!("Could not open ledger: {error}"));
                }
                return true;
            }
        };
        self.reload_error = None;
        data.revision = self.data.revision.wrapping_add(1);
        let old = std::mem::replace(&mut self.data, data);
        if let Some(worker) = &self.worker {
            worker.adopt(&self.data, old);
        }
        // Row IDs belong to a generation. Never use one to display a different posting after a swap.
        self.journal.clear_selection();
        self.inspector = None;
        self.overview.clear_hover();
        if !reload {
            self.conversion = ConversionMode::Market(self.data.currency.clone());
            self.journal = JournalUi::default();
            self.accounts = AccountsUi::default();
            self.holdings = HoldingsUi::default();
            self.queries = QueriesUi::default();
            self.triage = TriageUi::default();
            self.import = ImportUi::default();
            self.inspector_open = false;
        } else if self.workspace == Workspace::Triage {
            crate::views::triage::sync(self);
        }
        if rebuilt {
            self.toast(format!(
                "Rebuilt cache for {} entries in {:.1} ms",
                count(self.data.ledger.counts.total),
                report.elapsed_us as f64 / 1000.0
            ));
        } else if reload {
            let mode = if self.data.load_metrics.incremental {
                format!(
                    "incremental, {} delta",
                    count(self.data.load_metrics.delta_txns)
                )
            } else {
                "full".to_owned()
            };
            self.toast(format!(
                "Reloaded {} entries ({mode}) in {:.1} ms",
                count(self.data.ledger.counts.total),
                report.elapsed_us as f64 / 1000.0
            ));
        } else {
            let tag = if self.data.load_metrics.cache_hit {
                "cache hit"
            } else {
                "indexed"
            };
            self.toast(format!(
                "Opened {} entries ({tag}, {:.1} ms)",
                count(self.data.ledger.counts.total),
                self.data.load_elapsed_us as f64 / 1000.0
            ));
        }
        true
    }

    pub fn toast(&mut self, message: impl Into<String>) {
        self.notice = Some((message.into(), self.clock + 4.5));
    }

    pub fn toast_message(&self) -> Option<&str> {
        self.notice.as_ref().map(|(message, _)| message.as_str())
    }

    pub fn ledger_attention(&self) -> Option<(&str, bool)> {
        self.reload_error
            .as_deref()
            .map(|reason| (reason, true))
            .or_else(|| self.data.attention.as_deref().map(|reason| (reason, false)))
    }

    pub fn go(&mut self, workspace: Workspace) {
        self.quick_add.open = false;
        self.workspace = workspace;
        if workspace == Workspace::Triage {
            crate::views::triage::sync(self);
        }
    }

    /// Immediately reloads the active ledger from disk after an atomic write commit.
    pub fn reload_now(&mut self) {
        match Dataset::load(&self.data.root) {
            Ok(mut data) => {
                self.reload_error = None;
                data.revision = self.data.revision.wrapping_add(1);
                let old = std::mem::replace(&mut self.data, data);
                if let Some(worker) = &self.worker {
                    worker.adopt(&self.data, old);
                }
                self.journal.clear_selection();
                self.inspector = None;
                self.overview.clear_hover();
                if self.workspace == Workspace::Triage {
                    crate::views::triage::sync(self);
                }
            }
            Err(error) => {
                let msg = format!("{error:#}");
                self.reload_error = Some(msg.clone());
                self.toast(format!("Saved, but reload failed: {msg}"));
            }
        }
    }

    pub fn window(&self) -> (NaiveDate, NaiveDate) {
        self.period.window(self.data.from, self.data.to)
    }

    pub fn set_period(&mut self, period: Period) {
        self.period = period;
        self.journal.filter.date_from = None;
        self.journal.filter.date_to = None;
        self.overview.clear_hover();
    }

    pub fn conversion_currencies(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut push_unique = |ccy: &str| {
            if !ccy.is_empty() && !out.iter().any(|existing: &String| existing == ccy) {
                out.push(ccy.to_owned());
            }
        };
        for ccy in ["USD", "EUR", "GBP", "CAD"] {
            push_unique(ccy);
        }
        push_unique(&self.data.currency);
        for ccy in self.data.ledger.operating_currencies() {
            push_unique(ccy);
        }
        out
    }

    pub fn active_currency(&self) -> &str {
        match &self.conversion {
            ConversionMode::Market(ccy) | ConversionMode::AtCost(ccy) if !ccy.is_empty() => {
                ccy.as_str()
            }
            _ => self.data.currency.as_str(),
        }
    }

    pub fn set_conversion(&mut self, mode: ConversionMode) {
        if self.conversion != mode {
            self.conversion = mode;
            self.overview.clear_hover();
        }
    }

    pub fn cycle_market_currency(&mut self) {
        let currencies = self.conversion_currencies();
        match &self.conversion {
            ConversionMode::Market(current) => {
                let idx = currencies
                    .iter()
                    .position(|c| c == current)
                    .map_or(0, |i| (i + 1) % currencies.len().max(1));
                let next = currencies
                    .get(idx)
                    .cloned()
                    .unwrap_or_else(|| self.data.currency.clone());
                self.set_conversion(ConversionMode::Market(next));
            }
            _ => {
                let ccy = self.active_currency().to_owned();
                self.set_conversion(ConversionMode::Market(ccy));
            }
        }
    }

    pub fn apply_saved_view(&mut self, id: u64) {
        if let Some(view) = self.saved_views.iter().find(|v| v.id == id).cloned() {
            self.journal.replace_filter(view.filter);
            self.go(Workspace::Journal);
        }
    }

    pub fn pin_current_journal_filter(&mut self) {
        let filter = self.journal.filter.clone();
        if filter == JournalFilter::default() {
            self.toast("Apply a journal filter first to pin a saved view");
            return;
        }
        if let Some(existing) = self.saved_views.iter().find(|v| v.filter == filter) {
            self.toast(format!("View '{}' is already pinned", existing.name));
            return;
        }
        let name = describe_journal_filter(&filter);
        let id = self.next_saved_view_id;
        self.next_saved_view_id = self.next_saved_view_id.wrapping_add(1);
        self.saved_views.push(SavedView {
            id,
            name: name.clone(),
            filter,
            builtin: false,
        });
        self.toast(format!("Pinned view '{name}'"));
    }

    pub fn unpin_saved_view(&mut self, id: u64) {
        if let Some(pos) = self.saved_views.iter().position(|v| v.id == id) {
            let removed = self.saved_views.remove(pos);
            self.toast(format!("Removed saved view '{}'", removed.name));
        }
    }

    fn drill(&mut self, filter: JournalFilter) {
        self.journal.replace_filter(filter);
        self.go(Workspace::Journal);
    }

    pub fn journal_account(&mut self, account: String) {
        self.drill(JournalFilter {
            account_prefix: Some(account),
            ..JournalFilter::default()
        });
    }

    pub fn journal_tag(&mut self, tag: String) {
        self.drill(JournalFilter {
            tag: Some(tag),
            ..JournalFilter::default()
        });
    }

    pub fn journal_link(&mut self, link: String) {
        self.drill(JournalFilter {
            link: Some(link),
            ..JournalFilter::default()
        });
    }

    pub fn journal_payee(&mut self, payee: String) {
        self.set_period(Period::All);
        self.drill(JournalFilter {
            payee: Some(payee),
            ..JournalFilter::default()
        });
    }

    pub fn journal_month(&mut self, day: NaiveDate) {
        let first = day.with_day(1).expect("the month has a first day");
        let last = first
            .checked_add_months(Months::new(1))
            .and_then(|date| date.pred_opt())
            .unwrap_or(NaiveDate::MAX);
        self.drill(JournalFilter {
            date_from: Some(first),
            date_to: Some(last),
            ..JournalFilter::default()
        });
    }

    pub fn journal_transaction(&mut self, id: i64) {
        self.set_period(Period::All);
        self.drill(JournalFilter::default());
        self.inspect(id);
    }

    pub fn inspect(&mut self, id: i64) {
        match self.data.store.get_transaction_detail(id) {
            Ok(detail) if detail.value.is_some() => {
                self.journal.select(id);
                self.inspector = detail.value;
                self.inspector_open = true;
            }
            Ok(_) => self.toast("Transaction is no longer in this ledger"),
            Err(error) => self.toast(format!("Could not open transaction: {error}")),
        }
    }

    pub fn toggle_palette(&mut self, tx: &mut Tx) {
        if self.palette.open {
            overlays::close(self, tx);
        } else {
            overlays::show(self, tx);
        }
    }

    pub fn open_dialog(&mut self, tx: &mut Tx) {
        let options = FileDialogOptions {
            title: "Open a Beancount ledger".into(),
            directory: self.data.root.parent().map(Path::to_path_buf),
            ..FileDialogOptions::default()
        }
        .filter("Beancount ledgers", EXTENSIONS);
        tx.open_file(options, |s: &mut Self, result, _| match result {
            Ok(Some(path)) => s.open_path(path),
            Ok(None) => {}
            Err(_) => {
                let mut edit = TextEdit::new("");
                edit.focused = true;
                s.path_picker = Some(edit);
            }
        });
    }

    pub fn accept_path_picker(&mut self) {
        if let Some(edit) = &self.path_picker {
            let value = edit.text.trim();
            if !value.is_empty() {
                let root = PathBuf::from(value);
                self.path_picker = None;
                self.open_path(root);
            }
        }
    }

    pub fn accept_drop(&mut self, paths: &[PathBuf]) {
        self.drop_hover = false;
        match paths {
            [path]
                if path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| {
                        EXTENSIONS
                            .iter()
                            .any(|suffix| suffix.eq_ignore_ascii_case(ext))
                    }) =>
            {
                self.open_path(path.clone())
            }
            [path]
                if path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| {
                        crate::views::import::STATEMENT_EXTENSIONS
                            .iter()
                            .any(|suffix| suffix.eq_ignore_ascii_case(ext))
                    }) =>
            {
                self.go(Workspace::Import);
                crate::views::import::load_path(self, path.clone());
            }
            [] => {}
            _ => self.toast("Drop a .beancount ledger or a bank statement (.xml, .mt940, .csv)"),
        }
    }

    pub fn rebuild_cache(&mut self) {
        self.open_ticket = self.open_ticket.wrapping_add(1);
        let root = self.data.root.clone();
        if let Some(worker) = &self.worker
            && worker.rebuild(self.open_ticket, root.clone())
        {
            self.pending_open = true;
            self.toast("Rebuilding persistent index cache...");
            return;
        }
        // Fallback when file watcher worker is disabled (e.g. headless mode).
        match Dataset::rebuild_cache(&root) {
            Ok(mut data) => {
                data.revision = self.data.revision.wrapping_add(1);
                let elapsed = data.load_elapsed_us;
                let total = data.ledger.counts.total;
                self.data = data;
                self.journal.clear_selection();
                self.inspector = None;
                self.overview.clear_hover();
                self.toast(format!(
                    "Rebuilt cache for {} entries in {:.1} ms",
                    count(total),
                    elapsed as f64 / 1000.0
                ));
            }
            Err(error) => self.toast(format!("Cache rebuild failed: {error:#}")),
        }
    }

    fn open_path(&mut self, path: PathBuf) {
        self.open_ticket = self.open_ticket.wrapping_add(1);
        self.pending_open = self
            .worker
            .as_ref()
            .is_some_and(|worker| worker.open(self.open_ticket, path));
        if self.pending_open {
            self.toast("Opening ledger...");
        } else {
            self.toast("The ledger loader is unavailable");
        }
    }
}

fn describe_journal_filter(filter: &JournalFilter) -> String {
    let mut parts = Vec::new();
    if let Some(acct) = &filter.account_prefix {
        let short = acct.rsplit(':').next().unwrap_or(acct.as_str());
        parts.push(short.to_owned());
    }
    if let Some(tag) = &filter.tag {
        parts.push(format!("#{tag}"));
    }
    if let Some(link) = &filter.link {
        parts.push(format!("^{link}"));
    }
    if let Some(payee) = &filter.payee {
        parts.push(payee.clone());
    }
    if let Some(flag) = filter.flag {
        parts.push(if flag == '!' {
            "Flagged !".to_owned()
        } else {
            format!("Flag {flag}")
        });
    }
    if let Some(ccy) = &filter.commodity {
        parts.push(ccy.clone());
    }
    if let Some(min) = filter.amount_min {
        let op = if filter.amount_min_exclusive {
            ">"
        } else {
            ">="
        };
        parts.push(format!("{op}{min}"));
    } else if let Some(max) = filter.amount_max {
        let op = if filter.amount_max_exclusive {
            "<"
        } else {
            "<="
        };
        parts.push(format!("{op}{max}"));
    }
    if let Some(q) = &filter.search_text {
        parts.push(format!("\"{q}\""));
    }
    if parts.is_empty() {
        "Filtered View".to_owned()
    } else {
        parts.join(" ")
    }
}
