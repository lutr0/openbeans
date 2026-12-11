use std::{
    cell::RefCell,
    collections::BTreeMap,
    path::{Path, PathBuf},
    rc::Rc,
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
};

use chrono::Datelike;
use openbeans_core::{Balance, Custom, Diagnostic, Entry, EntryCounts, Note, Severity, SourceSpan};
use openbeans_store::{BudgetReport, BudgetRow, JournalFilter};
use openbeans_update::{Binary, UpdateCheck, check_latest_release};
use rune::{Color, El, GrowthSpec, Waker, col, el, row};

use crate::{
    charts::{fmt_money_value, fmt_percent},
    dataset::display_path,
    icons,
    state::{Beans, Workspace},
    theme::Palette,
    ui::{button, card, count, label, mono, scroll, strong},
};

use super::queries::latency;

const SUMMARY_HEIGHT: f32 = 342.0;
const SOURCE_HEIGHT: f32 = 26.0;
const RULE: [f32; 4] = [0.0, 0.0, 1.0, 0.0];

#[derive(Default)]
pub struct LedgerUi {
    tab: Detail,
    metrics: RefCell<Metrics>,
    budget: RefCell<Option<MonthlyBudgets>>,
    update: UpdateUi,
}

type CheckResult = Result<UpdateCheck, &'static str>;

#[derive(Default)]
struct UpdateUi {
    waker: Option<Waker>,
    pending: Option<Receiver<CheckResult>>,
    result: Option<CheckResult>,
}

impl LedgerUi {
    pub(crate) fn set_waker(&mut self, waker: Waker) {
        self.update.waker = Some(waker);
    }

    pub(crate) fn poll_update(&mut self) -> bool {
        let Some(receiver) = &self.update.pending else {
            return false;
        };
        let result = match receiver.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => Err("Update check stopped. Try again."),
        };
        self.update.pending = None;
        self.update.result = Some(result);
        true
    }

    fn check_updates(&mut self) {
        if self.update.pending.is_some() {
            return;
        }
        let waker = self.update.waker.clone();
        let (send, receive) = mpsc::channel();
        self.update.result = None;
        match thread::Builder::new()
            .name("openbeans-update".into())
            .spawn(move || {
                let result =
                    check_latest_release(None, env!("CARGO_PKG_VERSION"), None, Binary::Desktop)
                        .map_err(
                            |_| "Could not check for updates. Check your connection and try again.",
                        );
                let _ = send.send(result);
                if let Some(waker) = waker {
                    waker();
                }
            }) {
            Ok(_) => self.update.pending = Some(receive),
            Err(_) => {
                self.update.result = Some(Err("Could not start the update check. Try again."))
            }
        }
    }
}

#[derive(Clone, Copy, Default, Hash, PartialEq, Eq)]
enum Detail {
    #[default]
    Custom,
    Balances,
    Notes,
    Diagnostics,
}

impl Detail {
    const ALL: [Self; 4] = [Self::Custom, Self::Balances, Self::Notes, Self::Diagnostics];

    fn label(self) -> &'static str {
        match self {
            Self::Custom => "Budgets & Custom Directives",
            Self::Balances => "Balance Assertions",
            Self::Notes => "Notes",
            Self::Diagnostics => "Diagnostics",
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::Custom => "custom",
            Self::Balances => "balances",
            Self::Notes => "notes",
            Self::Diagnostics => "diagnostics",
        }
    }

    fn count(self, s: &Beans) -> usize {
        match self {
            Self::Custom => s.data.ledger.counts.custom,
            Self::Balances => s.data.ledger.counts.balance,
            Self::Notes => s.data.ledger.counts.note,
            Self::Diagnostics => s.data.ledger.diagnostics.len(),
        }
    }
}

#[derive(Default)]
struct Metrics {
    revision: Option<u64>,
    root: PathBuf,
    warm: Option<Result<u64, String>>,
    custom: Vec<CustomLine>,
    groups: usize,
    balances: Vec<usize>,
    notes: Vec<usize>,
    errors: usize,
}

#[derive(Clone, Copy)]
enum CustomLine {
    Group { first: usize, count: usize },
    Directive(usize),
}

impl Metrics {
    fn update(&mut self, s: &Beans) {
        if self.revision == Some(s.data.revision) {
            return;
        }
        let ledger = &s.data.ledger;
        self.revision = Some(s.data.revision);
        self.root = ledger
            .manifest
            .first()
            .map(|file| &file.path)
            .unwrap_or(&s.data.root)
            .parent()
            .unwrap_or_else(|| Path::new(""))
            .to_owned();
        self.errors = ledger
            .diagnostics
            .iter()
            .filter(|item| item.severity == Severity::Error)
            .count();
        self.balances.clear();
        self.notes.clear();
        self.custom.clear();
        let mut groups = BTreeMap::<&str, Vec<usize>>::new();
        for (i, entry) in ledger.entries.iter().enumerate().rev() {
            match entry {
                Entry::Balance(_) => self.balances.push(i),
                Entry::Note(_) => self.notes.push(i),
                Entry::Custom(custom) => groups.entry(&custom.custom_type).or_default().push(i),
                _ => {}
            }
        }
        self.groups = groups.len();
        for group in groups.into_values() {
            self.custom.push(CustomLine::Group {
                first: group[0],
                count: group.len(),
            });
            self.custom
                .extend(group.into_iter().map(CustomLine::Directive));
        }
        let filter = JournalFilter::default();
        let page = || s.data.store.query_journal_page(&filter, 32, 0);
        self.warm = Some(
            page()
                .and_then(|_| page())
                .map(|sample| sample.elapsed_us)
                .map_err(|error| error.to_string()),
        );
    }
}

struct MonthlyBudgets {
    revision: u64,
    month: (i32, u32),
    label: String,
    result: Result<Rc<BudgetReport>, String>,
}

pub fn show_diagnostics(s: &mut Beans) {
    s.go(Workspace::Ledger);
    s.ledger.tab = Detail::Diagnostics;
}

pub fn view(s: &Beans, p: &Palette, width: f32) -> El {
    let mut metrics = s.ledger.metrics.borrow_mut();
    metrics.update(s);
    let inset = if width < 640.0 { 14.0 } else { 22.0 };
    let width = (width - 2.0 * inset).max(0.0);
    let small = width < 620.0;
    let count_width = (width * 0.32).clamp(236.0, 344.0);
    let totals = entry_counts(p, s.data.ledger.counts);
    let summary = if small {
        col()
            .gap(12.0)
            .child(totals)
            .child(performance(s, p, &metrics, width))
    } else {
        let performance_width = width - count_width - 12.0;
        row()
            .gap(12.0)
            .child(totals.w(count_width))
            .child(performance(s, p, &metrics, performance_width).w(performance_width))
    };
    let details = details(s, p, &metrics);
    let body = col()
        .key("ledger-stats-content")
        .min_w(0.0)
        .w_full()
        .padding(inset)
        .gap(14.0)
        .child(
            col()
                .gap(3.0)
                .child(mono("SOURCE / AUDIT", 10.0, p.accent))
                .child(strong("Ledger & Stats", 27.0, p.ink)),
        )
        .child(update_control(s, p))
        .child(summary)
        .child(details);
    scroll(p, "ledger-stats-page", body)
}

fn update_control(s: &Beans, p: &Palette) -> El {
    let update = &s.ledger.update;
    let pending = update.pending.is_some();
    let check = row()
        .key("ledger-update")
        .center_y()
        .gap(9.0)
        .child(mono(
            concat!("OpenBeans v", env!("CARGO_PKG_VERSION")),
            11.0,
            p.secondary,
        ))
        .child(
            button(p, "check-for-updates", "Check for updates", false)
                .disabled(pending)
                .on_press(|s: &mut Beans| s.ledger.check_updates()),
        );
    let status = match &update.result {
        _ if pending => label("Checking GitHub...", 12.0, p.secondary),
        Some(Err(message)) => label(*message, 12.0, p.amber).wrap(),
        Some(Ok(release)) => label(release.status(), 12.0, p.ink).wrap(),
        None => return check,
    };
    let mut panel = col().gap(5.0).child(check).child(status.role("status"));
    if let Some(Ok(release)) = &update.result
        && release.update_available
    {
        let actions = row().gap(8.0).center_y().child(
            button(p, "update-release-link", "Release on GitHub", false).on_press_tx(
                |s: &mut Beans, tx| {
                    if let Some(Ok(release)) = &s.ledger.update.result
                        && tx.open_url(&release.release_url).is_err()
                    {
                        s.toast("Could not open the release page");
                    }
                },
            ),
        );
        panel = if release.can_install() {
            panel.child(
                actions.child(
                    button(p, "copy-update-command", "Copy update command", false)
                        .help(Binary::Desktop.update_command())
                        .on_press_tx(|s: &mut Beans, tx| {
                            tx.copy(Binary::Desktop.update_command());
                            s.toast("Update command copied");
                        }),
                ),
            )
        } else {
            panel
                .child(label(release.install_hint(), 12.0, p.secondary).wrap())
                .child(actions)
        };
    }
    panel
}

fn entry_counts(p: &Palette, c: EntryCounts) -> El {
    let counts = [
        ("Balance", c.balance),
        ("Close", c.close),
        ("Commodity", c.commodity),
        ("Custom", c.custom),
        ("Document", c.document),
        ("Event", c.event),
        ("Note", c.note),
        ("Open", c.open),
        ("Pad", c.pad),
        ("Price", c.price),
        ("Query", c.query),
        ("Transaction", c.transaction),
    ];
    card(p)
        .key("entry-counts")
        .h(SUMMARY_HEIGHT)
        .min_w(0.0)
        .padding(12.0)
        .gap(3.0)
        .child(strong("Entries per Type", 15.0, p.ink))
        .child(
            row()
                .h(19.0)
                .center_y()
                .justify_between()
                .border_sides(RULE, p.hairline)
                .child(mono("DIRECTIVE", 10.0, p.muted))
                .child(mono("COUNT", 10.0, p.muted)),
        )
        .child(col().children(counts.into_iter().map(|(kind, n)| {
            row()
                .h(17.0)
                .center_y()
                .justify_between()
                .child(label(kind, 11.0, p.secondary))
                .child(mono(count(n), 11.0, p.ink))
        })))
        .child(
            row()
                .h(28.0)
                .px(6.0)
                .center_y()
                .justify_between()
                .radius(4.0)
                .fill(p.tint)
                .child(strong("Total", 12.0, p.accent))
                .child(mono(count(c.total), 14.0, p.accent)),
        )
}

fn performance(s: &Beans, p: &Palette, metrics: &Metrics, width: f32) -> El {
    let files = s.data.ledger.manifest.len();
    let lm = &s.data.load_metrics;
    let (status_label, status_fg, status_bg) = if lm.cache_hit {
        ("Cache Hit", p.green, p.green.alpha(0.16))
    } else if lm.incremental {
        ("Incremental", p.blue, p.blue.alpha(0.16))
    } else {
        ("Cold Build", p.amber, p.amber.alpha(0.16))
    };
    let status_text = if lm.incremental {
        format!("{status_label} ({} delta)", count(lm.delta_txns))
    } else {
        status_label.to_owned()
    };

    let warm = match metrics
        .warm
        .as_ref()
        .expect("timing collected for this ledger generation")
    {
        Ok(us) => mono(latency(*us), 13.0, p.ink)
            .help("SQLite journal query, first 32 rows after warming"),
        Err(error) => mono("Unavailable", 11.0, p.amber).help(error.clone()),
    };
    let open_total = metric(
        p,
        if lm.cache_hit {
            "Cache Open"
        } else {
            "Load Total"
        },
        mono(latency(s.data.load_elapsed_us), 13.0, p.accent),
    );
    let parse = metric(
        p,
        "Parse",
        mono(
            if lm.cache_hit {
                "0 us (cached)".to_owned()
            } else {
                latency(lm.parse_us)
            },
            13.0,
            if lm.cache_hit { p.muted } else { p.ink },
        ),
    );
    let book = metric(
        p,
        "Book",
        mono(
            if lm.cache_hit {
                "0 us (cached)".to_owned()
            } else {
                latency(lm.book_us)
            },
            13.0,
            if lm.cache_hit { p.muted } else { p.ink },
        ),
    );
    let index = metric(
        p,
        if lm.incremental {
            "Delta Index"
        } else {
            "SQLite + FTS5"
        },
        mono(
            if lm.cache_hit {
                "0 us (cached)".to_owned()
            } else {
                latency(lm.index_us)
            },
            13.0,
            if lm.cache_hit { p.muted } else { p.ink },
        ),
    );
    let warm = metric(p, "Warm journal", warm);
    let timings = if width < 520.0 {
        col()
            .gap(5.0)
            .child(row().gap(5.0).child(open_total).child(parse).child(book))
            .child(row().gap(5.0).child(index).child(warm))
    } else {
        row()
            .gap(6.0)
            .child(open_total)
            .child(parse)
            .child(book)
            .child(index)
            .child(warm)
    };
    let cache_path_bar = lm.cache_path.as_ref().map(|path| {
        let full = display_path(path);
        row()
            .w_full()
            .h(22.0)
            .px(8.0)
            .gap(8.0)
            .center_y()
            .radius(5.0)
            .fill(p.surface2)
            .help(full.clone())
            .child(mono("CACHE DB", 9.5, p.muted))
            .child(
                mono(full, 10.0, p.secondary)
                    .truncate_middle()
                    .grow(1.0)
                    .min_w(0.0),
            )
    });
    let header_bar = row()
        .w_full()
        .center_y()
        .gap(8.0)
        .child(
            strong("Performance & Source Files", 15.0, p.ink)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        )
        .child(crate::ui::badge(status_text, status_fg, status_bg))
        .child(
            button(p, "ledger-rebuild-cache", "Rebuild Cache", false)
                .h(24.0)
                .px(9.0)
                .help("Force a clean parse, book, and SQLite FTS5 index rebuild")
                .on_press(Beans::rebuild_cache),
        );
    let narrow = width < 360.0;
    let pal = *p;
    card(p)
        .key("performance-sources")
        .h(SUMMARY_HEIGHT)
        .min_w(0.0)
        .gap(7.0)
        .child(header_bar)
        .child(timings)
        .children(cache_path_bar)
        .child(
            row()
                .center_y()
                .justify_between()
                .gap(7.0)
                .child(strong("Parsed sources", 12.0, p.ink))
                .child(mono(
                    format!(
                        "{} {}",
                        count(files),
                        if files == 1 { "file" } else { "files" }
                    ),
                    10.0,
                    p.secondary,
                )),
        )
        .children((files > 0).then(|| source_header(p, narrow)))
        .child(if files == 0 {
            label("No files in the parsed source manifest.", 12.0, p.secondary)
        } else {
            scroll(
                p,
                "ledger-source-scroll",
                col()
                    .key("ledger-source-rows")
                    .growth(GrowthSpec::default())
                    .virtual_rows(files, SOURCE_HEIGHT, index_key, move |s: &Beans, i| {
                        source_row(s, &pal, i, narrow)
                    })
                    .virtual_rows_version(s.data.revision),
            )
        })
}

fn metric(p: &Palette, name: &str, value: El) -> El {
    col()
        .grow(1.0)
        .min_w(0.0)
        .px(6.0)
        .py(4.0)
        .gap(2.0)
        .radius(4.0)
        .fill(p.surface2)
        .child(label(name, 10.0, p.secondary).truncate())
        .child(value.truncate())
}

fn source_header(p: &Palette, narrow: bool) -> El {
    row()
        .h(18.0)
        .px(3.0)
        .gap(8.0)
        .center_y()
        .border_sides(RULE, p.hairline)
        .child(mono("PATH", 9.0, p.muted).grow(1.0).min_w(0.0))
        .child(align_end(mono("LINES", 9.0, p.muted), 45.0))
        .child(align_end(
            mono("SHA-256", 9.0, p.muted),
            if narrow { 64.0 } else { 104.0 },
        ))
}

fn source_row(s: &Beans, p: &Palette, i: usize, narrow: bool) -> El {
    let source = &s.data.ledger.manifest[i];
    let metrics = s.ledger.metrics.borrow();
    let path = relative(&metrics.root, &source.path);
    let hash = hex::encode(&source.sha256[..if narrow { 4 } else { 6 }]);
    row()
        .h(SOURCE_HEIGHT)
        .px(3.0)
        .gap(8.0)
        .center_y()
        .border_sides(RULE, p.hairline)
        .child(
            mono(display_path(path), 10.0, p.ink)
                .truncate_middle()
                .grow(1.0),
        )
        .child(align_end(mono(count(source.lines), 10.0, p.ink), 45.0))
        .child(align_end(
            mono(hash, 10.0, p.secondary),
            if narrow { 64.0 } else { 104.0 },
        ))
}

fn align_end(content: El, width: f32) -> El {
    row().w(width).min_w(width).justify_end().child(content)
}

fn details(s: &Beans, p: &Palette, metrics: &Metrics) -> El {
    let tabs = row()
        .key("ledger-detail-tabs")
        .role("tablist")
        .gap(6.0)
        .children(Detail::ALL.into_iter().map(|tab| {
            let active = tab == s.ledger.tab;
            button(
                p,
                format!("ledger-tab-{}", tab.key()),
                format!("{} · {}", tab.label(), count(tab.count(s))),
                active,
            )
            .role("tab")
            .checked(active)
            .on_press(move |s: &mut Beans| s.ledger.tab = tab)
        }));
    let body = match s.ledger.tab {
        Detail::Custom => customs(s, p, metrics),
        Detail::Balances => balances(s, p, metrics),
        Detail::Notes => notes(s, p, metrics),
        Detail::Diagnostics => diagnostics(s, p, metrics),
    };
    col()
        .gap(9.0)
        .min_w(0.0)
        .child(
            row()
                .key("ledger-detail-tab-strip")
                .w_full()
                .scroll_x()
                .scroll_edge_fade(12.0)
                .child(tabs),
        )
        .child(body.key(s.ledger.tab.key()))
}

fn customs(s: &Beans, p: &Palette, metrics: &Metrics) -> El {
    let t = card(p).gap(9.0).min_w(0.0);
    if metrics.custom.is_empty() {
        return t.child(empty(p, "No custom directives in this ledger."));
    }
    let date = s.window().1;
    let month = (date.year(), date.month());
    let mut cache = s.ledger.budget.borrow_mut();
    if !cache
        .as_ref()
        .is_some_and(|budget| budget.revision == s.data.revision && budget.month == month)
    {
        let label = date.format("%Y-%m").to_string();
        let result = s
            .data
            .store
            .budget_progress(&label, &s.data.currency)
            .map(Rc::new)
            .map_err(|error| error.to_string());
        *cache = Some(MonthlyBudgets {
            revision: s.data.revision,
            month,
            label,
            result,
        });
    }
    let budget = cache.as_ref().expect("monthly budgets were loaded");
    let pal = *p;
    let budget_rows = match &budget.result {
        Ok(result) if result.rows.is_empty() => {
            empty(p, "No monthly budgets are active for this month.")
        }
        Ok(result) => {
            let result = Rc::clone(result);
            virtual_details(
                s,
                "ledger-budget-progress",
                result.rows.len(),
                54.0,
                (month, move |s: &Beans, i| {
                    budget_row(&pal, &result.rows[i], &s.data.currency)
                }),
            )
        }
        Err(message) => mono(message, 11.0, p.amber).wrap_anywhere(),
    };
    t.child(section_heading(p, "Monthly budget progress", &budget.label))
        .child(budget_rows)
        .child(section_heading(
            p,
            "Custom directives by type",
            &format!("{} types", count(metrics.groups)),
        ))
        .child(virtual_details(
            s,
            "ledger-custom-rows",
            metrics.custom.len(),
            54.0,
            ((), move |s: &Beans, i| {
                let metrics = s.ledger.metrics.borrow();
                match metrics.custom[i] {
                    CustomLine::Group { first, count: n } => {
                        section_heading(&pal, &custom(s, first).custom_type, &count(n))
                    }
                    CustomLine::Directive(i) => custom_row(&pal, custom(s, i), &metrics.root),
                }
            }),
        ))
}

fn custom(s: &Beans, i: usize) -> &Custom {
    let Entry::Custom(value) = &s.data.ledger.entries[i] else {
        unreachable!("custom entry index")
    };
    value
}

fn budget_row(p: &Palette, budget: &BudgetRow, currency: &str) -> El {
    let target = budget
        .target_value
        .filter(|&value| value > openbeans_core::Decimal::ZERO)
        .filter(|_| budget.unpriced_commodities == 0);
    let ratio_label = if budget.unpriced_commodities > 0 {
        "Unpriced".into()
    } else {
        target
            .and_then(|value| fmt_percent(budget.actual.value, value, 0))
            .unwrap_or_else(|| "No percentage".into())
    };
    let over = budget
        .remaining
        .is_some_and(|remaining| remaining < openbeans_core::Decimal::ZERO);
    let tint = if budget.unpriced_commodities > 0 {
        p.amber
    } else if over {
        p.red
    } else {
        p.green
    };
    let used = target.map_or(0.0, |target| {
        (budget.actual.value.to_f64() / target.to_f64()).clamp(0.0, 1.0) as f32
    });
    let bar = row()
        .h(4.0)
        .w_full()
        .radius(2.0)
        .fill(p.surface2)
        .children((used > 0.0).then(|| el().min_w(0.0).h_full().grow(used).radius(2.0).fill(tint)))
        .children((used < 1.0).then(|| el().min_w(0.0).h_full().grow(1.0 - used)));
    let actual_label = if budget.actual.unpriced_commodities > 0 {
        "priced spend"
    } else {
        "spent"
    };
    let amounts = format!(
        "{} {currency} {actual_label}  /  {} {} limit",
        fmt_money_value(budget.actual.value, currency),
        fmt_money_value(budget.target.number, &budget.target.commodity),
        budget.target.commodity
    );
    detail_line(p)
        .child(
            row()
                .justify_between()
                .center_y()
                .gap(8.0)
                .child(strong(&budget.account, 12.0, p.ink).truncate())
                .child(mono(ratio_label, 10.0, tint)),
        )
        .child(mono(amounts, 10.0, p.secondary).truncate())
        .child(bar)
}

fn custom_row(p: &Palette, custom: &Custom, root: &Path) -> El {
    detail_line(p)
        .child(
            row()
                .center_y()
                .gap(8.0)
                .justify_between()
                .child(mono(custom.date.to_string(), 10.0, p.secondary))
                .child(source_ref(p, root, &custom.span)),
        )
        .child(mono(custom.values.join("  "), 11.0, p.ink).wrap_anywhere())
}

fn balances(s: &Beans, p: &Palette, metrics: &Metrics) -> El {
    let pal = *p;
    let body = if metrics.balances.is_empty() {
        empty(p, "No balance assertions in this ledger.")
    } else {
        virtual_details(
            s,
            "ledger-balance-rows",
            metrics.balances.len(),
            57.0,
            ((), move |s: &Beans, i| {
                let metrics = s.ledger.metrics.borrow();
                let Entry::Balance(balance) = &s.data.ledger.entries[metrics.balances[i]] else {
                    unreachable!("balance entry index");
                };
                balance_row(&pal, balance, &metrics.root)
            }),
        )
    };
    card(p)
        .gap(7.0)
        .min_w(0.0)
        .child(section_heading(p, "Balance assertions", "Booked amounts"))
        .child(body)
}

fn balance_row(p: &Palette, balance: &Balance, root: &Path) -> El {
    let (status, color, symbol) = match &balance.status {
        Some(status) if status.passed => ("PASS", p.green, &icons::CHECK),
        Some(_) => ("FAIL", p.red, &icons::WARNING),
        None => ("NOT CHECKED", p.amber, &icons::WARNING),
    };
    let commodity = &balance.amount.commodity;
    let values = match &balance.status {
        Some(status) => format!(
            "Expected {} {commodity}  ·  Actual {} {commodity}  ·  Δ {} {commodity}",
            balance.amount.number, status.actual, status.delta
        ),
        None => format!("Expected {} {commodity}", balance.amount.number),
    };
    detail_line(p)
        .child(
            row()
                .center_y()
                .gap(8.0)
                .child(mono(balance.date.to_string(), 10.0, p.secondary))
                .child(strong(&balance.account, 12.0, p.ink).truncate())
                .child(el().grow(1.0))
                .child(rune::icon(symbol, 13.0).color(color).a11y_hidden())
                .child(badge(p, status, color)),
        )
        .child(
            row()
                .flex_wrap()
                .center_y()
                .justify_between()
                .gap(6.0)
                .child(mono(values, 11.0, p.ink).wrap_anywhere())
                .child(source_ref(p, root, &balance.span)),
        )
}

fn notes(s: &Beans, p: &Palette, metrics: &Metrics) -> El {
    let pal = *p;
    let body = if metrics.notes.is_empty() {
        empty(p, "No notes in this ledger.")
    } else {
        virtual_details(
            s,
            "ledger-note-rows",
            metrics.notes.len(),
            57.0,
            ((), move |s: &Beans, i| {
                let metrics = s.ledger.metrics.borrow();
                let Entry::Note(note) = &s.data.ledger.entries[metrics.notes[i]] else {
                    unreachable!("note entry index");
                };
                note_row(&pal, note, &metrics.root)
            }),
        )
    };
    card(p)
        .gap(7.0)
        .min_w(0.0)
        .child(section_heading(p, "Ledger notes", "Newest first"))
        .child(body)
}

fn note_row(p: &Palette, note: &Note, root: &Path) -> El {
    let tag_cloud = row()
        .gap(5.0)
        .flex_wrap()
        .children(
            note.tags
                .iter()
                .map(|tag| badge(p, &format!("#{tag}"), p.accent)),
        )
        .children(
            note.links
                .iter()
                .map(|link| badge(p, &format!("^{link}"), p.blue)),
        );
    detail_line(p)
        .child(
            row()
                .center_y()
                .gap(8.0)
                .child(mono(note.date.to_string(), 10.0, p.secondary))
                .child(strong(&note.account, 12.0, p.ink).truncate().grow(1.0))
                .child(source_ref(p, root, &note.span)),
        )
        .child(
            label(&note.comment, 12.0, p.ink)
                .wrap_anywhere()
                .selectable(true),
        )
        .children((!note.tags.is_empty() || !note.links.is_empty()).then_some(tag_cloud))
}

fn diagnostics(s: &Beans, p: &Palette, metrics: &Metrics) -> El {
    let pal = *p;
    let total = s.data.ledger.diagnostics.len();
    let warnings = total - metrics.errors;
    let body = if total == 0 {
        col()
            .gap(3.0)
            .padding(12.0)
            .fill(p.surface2)
            .radius(5.0)
            .child(strong("No diagnostics", 13.0, p.green))
            .child(
                label(
                    "The parser and booker reported no warnings or errors.",
                    12.0,
                    p.secondary,
                )
                .wrap(),
            )
    } else {
        virtual_details(
            s,
            "ledger-diagnostic-rows",
            total,
            57.0,
            ((), move |s: &Beans, i| {
                let metrics = s.ledger.metrics.borrow();
                diagnostic_row(&pal, &s.data.ledger.diagnostics[i], &metrics.root)
            }),
        )
    };
    card(p)
        .gap(7.0)
        .min_w(0.0)
        .child(section_heading(
            p,
            "Parse & booking diagnostics",
            &format!(
                "{} errors · {} warnings",
                count(metrics.errors),
                count(warnings)
            ),
        ))
        .child(body)
}

fn diagnostic_row(p: &Palette, diagnostic: &Diagnostic, root: &Path) -> El {
    let (name, color) = match diagnostic.severity {
        Severity::Warning => ("WARNING", p.amber),
        Severity::Error => ("ERROR", p.red),
    };
    detail_line(p)
        .child(
            row()
                .gap(8.0)
                .center_y()
                .justify_between()
                .child(badge(p, name, color))
                .child(source_ref(p, root, &diagnostic.span)),
        )
        .child(
            label(&diagnostic.message, 12.0, p.ink)
                .wrap_anywhere()
                .selectable(true),
        )
}

fn virtual_details(
    s: &Beans,
    key: &str,
    len: usize,
    height: f32,
    (version, build): (impl std::hash::Hash, impl Fn(&Beans, usize) -> El + 'static),
) -> El {
    col()
        .key(key)
        .min_w(0.0)
        .growth(GrowthSpec::default())
        .virtual_rows(len, height, index_key, build)
        .virtual_rows_version((s.data.revision, s.ledger.tab, version))
}

fn index_key(_: &Beans, i: usize) -> std::borrow::Cow<'_, str> {
    i.to_string().into()
}

fn detail_line(p: &Palette) -> El {
    col()
        .min_w(0.0)
        .gap(4.0)
        .px(5.0)
        .py(7.0)
        .border_sides(RULE, p.hairline)
}

fn section_heading(p: &Palette, title: &str, subtitle: &str) -> El {
    row()
        .px(6.0)
        .py(5.0)
        .radius(4.0)
        .fill(p.surface2)
        .center_y()
        .justify_between()
        .gap(8.0)
        .child(strong(title, 12.0, p.ink).truncate())
        .child(mono(subtitle, 10.0, p.secondary).truncate())
}

fn badge(p: &Palette, value: &str, color: Color) -> El {
    row()
        .px(5.0)
        .py(2.0)
        .radius(4.0)
        .fill(p.surface2)
        .child(mono(value, 9.0, color))
}

fn empty(p: &Palette, message: &str) -> El {
    col()
        .padding(10.0)
        .child(label(message, 12.0, p.secondary).wrap())
}

fn source_ref(p: &Palette, root: &Path, span: &SourceSpan) -> El {
    let path = relative(root, &span.file);
    mono(
        format!("{}:{}", display_path(path), span.line),
        10.0,
        p.muted,
    )
    .truncate_middle()
    .selectable(true)
}

fn relative<'a>(root: &Path, path: &'a Path) -> &'a Path {
    path.strip_prefix(root).unwrap_or(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use openbeans_core::{Amount, Decimal};
    use openbeans_store::Balances;
    use rune::{Env, Runtime};

    #[test]
    fn budget_row_rounds_fiat_without_rounding_a_fund_used_as_operating_commodity() {
        let budget = BudgetRow {
            account: "Expenses:Food".into(),
            target: Amount {
                number: Decimal::from(780),
                commodity: "EUR".into(),
            },
            target_value: Some(Decimal::from(700)),
            actual: Balances {
                units: BTreeMap::new(),
                value: "219.695".parse().unwrap(),
                unpriced_commodities: 0,
            },
            remaining: Some("480.305".parse().unwrap()),
            unpriced_commodities: 0,
        };
        for (currency, expected) in [
            ("USD", "219.70 USD spent  /  780.00 EUR limit"),
            ("VTSAX", "219.695 VTSAX spent  /  780.00 EUR limit"),
        ] {
            let mut runtime = Runtime::new(
                (budget.clone(), currency),
                |(budget, currency), _| budget_row(&Palette::new(true), budget, currency),
                (500.0, 100.0),
                Env::new(true, 1.0),
            );
            runtime.frame(0.0);
            assert!(
                runtime
                    .elements()
                    .iter()
                    .any(|el| el.text.as_deref() == Some(expected)),
                "expected {expected}"
            );
        }
    }
}
