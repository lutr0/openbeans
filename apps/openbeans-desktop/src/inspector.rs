use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fmt::Write as _;
use std::fs;
use std::io::{self, IsTerminal};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use std::{env, thread};

use openbeans_core::{
    CostSpec, Decimal, Entry, Posting, SourceSpan, Transaction,
    attachments::{
        AttachmentKind, AttachmentRef, AttachmentStatus, DocumentDirective,
        resolve_transaction_attachments,
    },
};
use rune::{Color, Cursor, El, Image, ImageCache, SurfaceFit, Waker, col, el, row};

use crate::dataset::display_path;
use crate::icons;
use crate::state::Beans;
use crate::theme::Palette;
use crate::ui::{button, icon_btn, label, mono, scroll, strong};

enum PdfPreviewState {
    Loading,
    Ready(Image),
    Unavailable(String),
}

type PdfPendingMap = HashMap<PathBuf, Result<Vec<u8>, String>>;

/// Zero-allocation per-frame cache for decoded receipt images and lazy PDF page-1 previews.
pub struct AttachmentCache {
    image_cache: RefCell<ImageCache>,
    waker: RefCell<Waker>,
    images: RefCell<HashMap<(PathBuf, SystemTime), Image>>,
    pdfs: RefCell<HashMap<PathBuf, PdfPreviewState>>,
    pdf_pending: Arc<Mutex<PdfPendingMap>>,
}

impl Default for AttachmentCache {
    fn default() -> Self {
        let waker: Waker = Arc::new(|| {});
        Self {
            image_cache: RefCell::new(ImageCache::new(waker.clone())),
            waker: RefCell::new(waker),
            images: RefCell::new(HashMap::new()),
            pdfs: RefCell::new(HashMap::new()),
            pdf_pending: Arc::new(Mutex::new(HashMap::new())),
        }
    }
}

impl AttachmentCache {
    /// Installs the live Rune window waker so async image/PDF decodes repaint immediately.
    pub fn set_waker(&self, waker: Waker) {
        *self.waker.borrow_mut() = waker.clone();
        *self.image_cache.borrow_mut() = ImageCache::new(waker);
        self.images.borrow_mut().clear();
        self.pdfs.borrow_mut().clear();
    }

    fn get_image(&self, path: &Path) -> Option<Image> {
        let meta = fs::metadata(path).ok()?;
        let mtime = meta.modified().unwrap_or(UNIX_EPOCH);
        let key = (path.to_path_buf(), mtime);
        if let Some(existing) = self.images.borrow().get(&key) {
            return Some(existing.clone());
        }
        let img = self.image_cache.borrow().file(path, 340.0, 2.0);
        self.images.borrow_mut().insert(key, img.clone());
        Some(img)
    }

    fn drain_pdf_results(&self) {
        let completed: Vec<(PathBuf, Result<Vec<u8>, String>)> = {
            let mut lock = self.pdf_pending.lock().unwrap_or_else(|e| e.into_inner());
            lock.drain().collect()
        };
        if completed.is_empty() {
            return;
        }
        let mut pdfs = self.pdfs.borrow_mut();
        let cache = self.image_cache.borrow();
        for (path, result) in completed {
            match result {
                Ok(png_bytes) => {
                    let img = cache.load(png_bytes);
                    pdfs.insert(path, PdfPreviewState::Ready(img));
                }
                Err(msg) => {
                    pdfs.insert(path, PdfPreviewState::Unavailable(msg));
                }
            }
        }
    }

    fn request_pdf_preview(&self, path: PathBuf) {
        {
            let mut pdfs = self.pdfs.borrow_mut();
            if matches!(
                pdfs.get(&path),
                Some(PdfPreviewState::Loading | PdfPreviewState::Ready(_))
            ) {
                return;
            }
            pdfs.insert(path.clone(), PdfPreviewState::Loading);
        }
        let pending = Arc::clone(&self.pdf_pending);
        let waker = self.waker.borrow().clone();
        thread::spawn(move || {
            let result = render_pdf_first_page(&path);
            pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(path, result);
            waker();
        });
    }
}

fn render_pdf_first_page(path: &Path) -> Result<Vec<u8>, String> {
    let dir = tempfile::tempdir().map_err(|e| format!("tempdir failed: {e}"))?;
    let prefix = dir.path().join("page");
    let status = Command::new("pdftoppm")
        .args(["-png", "-f", "1", "-l", "1", "-r", "120"])
        .arg(path)
        .arg(&prefix)
        .status()
        .map_err(|e| format!("pdftoppm unavailable: {e}"))?;
    if !status.success() {
        return Err(format!("pdftoppm exited with {status}"));
    }
    let rendered = fs::read_dir(dir.path())
        .map_err(|e| format!("read_dir failed: {e}"))?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .find(|p| p.extension().and_then(|e| e.to_str()) == Some("png"))
        .ok_or_else(|| "pdftoppm produced no PNG output".to_owned())?;
    fs::read(&rendered).map_err(|e| format!("failed to read rendered PNG: {e}"))
}

const RULE: [f32; 4] = [0.0, 0.0, 1.0, 0.0];

pub fn view(s: &Beans, p: &Palette, width: f32) -> El {
    let header = row()
        .w_full()
        .min_w(0.0)
        .h(52.0)
        .px(16.0)
        .gap(8.0)
        .center_y()
        .border_sides(RULE, p.hairline)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(strong("TRANSACTION", 9.0, p.accent))
                .child(strong("Inspector", 15.0, p.ink)),
        )
        .child(
            icon_btn(
                p,
                "inspector-close",
                &icons::CLOSE,
                "Close transaction inspector",
                false,
            )
            .on_press(|s: &mut Beans| s.inspector_open = false),
        );
    let panel = col()
        .key("transaction-inspector")
        .w(width)
        .min_w(0.0)
        .min_h(0.0)
        .h_full()
        .fill(p.surface)
        .border_sides([0.0, 0.0, 0.0, 1.0], p.hairline)
        .child(header);
    let Some(transaction) = s.inspector.as_ref() else {
        return panel.child(
            col()
                .padding(18.0)
                .gap(6.0)
                .min_w(0.0)
                .child(strong("No transaction selected", 14.0, p.ink))
                .child(
                    label(
                        "Open a journal row to see its postings and source.",
                        12.0,
                        p.secondary,
                    )
                    .wrap(),
                ),
        );
    };
    let mut details = col()
        .w_full()
        .min_w(0.0)
        .padding(16.0)
        .gap(17.0)
        .child(transaction_header(p, transaction))
        .child(postings(p, &transaction.postings));
    if !transaction.metadata.is_empty() {
        details = details.child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(7.0)
                .child(section_heading(p, "Metadata"))
                .child(metadata(p, &transaction.metadata)),
        );
    }
    let documents: Vec<DocumentDirective> = s
        .data
        .ledger
        .entries
        .iter()
        .filter_map(|entry| match entry {
            Entry::Document(doc) => Some(doc.clone()),
            _ => None,
        })
        .collect();
    let ledger_root = s.data.root.parent().unwrap_or(&s.data.root);
    let resolved = resolve_transaction_attachments(ledger_root, transaction, &documents);
    if !resolved.is_empty() {
        details = details.child(attachments_section(s, p, &resolved));
    }
    details = details.child(source(p, &s.data.root, &transaction.span));
    let scroll_key = format!(
        "inspector-scroll-{}-{}",
        s.data.revision, transaction.entry_order
    );
    panel.child(scroll(p, scroll_key, details))
}

fn transaction_header(p: &Palette, transaction: &Transaction) -> El {
    let (status, color) = match transaction.flag {
        '*' => ("Cleared *".to_owned(), p.green),
        '!' => ("Flagged !".to_owned(), p.amber),
        flag => (format!("Status {flag}"), p.secondary),
    };
    let mut title = col().w_full().min_w(0.0).gap(8.0).child(
        row()
            .w_full()
            .min_w(0.0)
            .gap(8.0)
            .center_y()
            .child(mono(transaction.date.to_string(), 11.0, p.secondary).grow(1.0))
            .child(pill(status, color, color.alpha(0.13))),
    );
    if let Some(payee) = transaction
        .payee
        .as_deref()
        .filter(|payee| !payee.is_empty())
    {
        title = title.child(
            strong(payee, 24.0, p.ink)
                .w_full()
                .min_w(0.0)
                .wrap_anywhere(),
        );
        if !transaction.narration.is_empty() {
            title = title.child(
                label(transaction.narration.as_str(), 13.0, p.secondary)
                    .w_full()
                    .min_w(0.0)
                    .wrap_anywhere(),
            );
        }
    } else {
        let narration = if transaction.narration.is_empty() {
            "Untitled transaction"
        } else {
            &transaction.narration
        };
        title = title.child(
            strong(narration, 24.0, p.ink)
                .w_full()
                .min_w(0.0)
                .wrap_anywhere(),
        );
    }
    if !transaction.tags.is_empty() || !transaction.links.is_empty() {
        let chips = row()
            .w_full()
            .min_w(0.0)
            .gap(5.0)
            .flex_wrap()
            .children(transaction.tags.iter().enumerate().map(|(index, tag)| {
                let tag = tag.clone();
                chip(p, format!("inspector-tag-{index}"), format!("#{tag}"))
                    .on_press(move |s: &mut Beans| s.journal_tag(tag.clone()))
            }))
            .children(transaction.links.iter().enumerate().map(|(index, link)| {
                let link = link.clone();
                chip(p, format!("inspector-link-{index}"), format!("^{link}"))
                    .on_press(move |s: &mut Beans| s.journal_link(link.clone()))
            }));
        title = title.child(chips);
    }
    title
}

fn chip(p: &Palette, key: String, title: String) -> El {
    row()
        .key(key)
        .role("button")
        .focusable(true)
        .press_on_return()
        .min_w(0.0)
        .max_w(270.0)
        .h(24.0)
        .px(7.0)
        .center_y()
        .radius(5.0)
        .fill(p.tint)
        .hover_fill(p.surface2)
        .cursor(Cursor::Pointer)
        .focus_ring(2.0, 1.0, p.blue)
        .child(mono(title, 10.0, p.accent).truncate())
}

fn pill(title: impl Into<String>, fg: Color, bg: Color) -> El {
    row()
        .px(7.0)
        .h(21.0)
        .center_y()
        .radius(4.0)
        .fill(bg)
        .child(mono(title, 10.0, fg))
}

fn section_heading(p: &Palette, title: &str) -> El {
    strong(title, 13.0, p.ink)
}

fn postings(p: &Palette, legs: &[Posting]) -> El {
    let heading = row()
        .w_full()
        .min_w(0.0)
        .center_y()
        .gap(6.0)
        .child(section_heading(p, "Posting legs").grow(1.0))
        .child(
            mono(legs.len().to_string(), 10.0, p.secondary)
                .px(6.0)
                .py(2.0)
                .radius(4.0)
                .fill(p.surface2),
        );
    let mut table = col()
        .w_full()
        .min_w(0.0)
        .radius(7.0)
        .border(1.0, p.hairline)
        .child(
            row()
                .w_full()
                .center_y()
                .h(26.0)
                .gap(8.0)
                .px(9.0)
                .fill(p.surface2)
                .border_sides(RULE, p.hairline)
                .child(strong("Account", 10.0, p.secondary).grow(1.0))
                .child(strong("Units", 10.0, p.secondary)),
        );
    if legs.is_empty() {
        table = table.child(label("No postings", 11.0, p.muted).padding(9.0));
    } else {
        table = table.children(
            legs.iter()
                .enumerate()
                .map(|(index, leg)| posting(p, index, leg, index + 1 < legs.len())),
        );
    }
    col()
        .key("inspector-postings")
        .w_full()
        .min_w(0.0)
        .gap(7.0)
        .child(heading)
        .child(table)
}

fn posting(p: &Palette, index: usize, leg: &Posting, separator: bool) -> El {
    let account = leg.account.clone();
    let account_link = row()
        .key(format!("inspector-account-{index}"))
        .role("button")
        .label(format!("Filter journal to {}", leg.account))
        .focusable(true)
        .press_on_return()
        .grow(1.0)
        .min_w(0.0)
        .radius(3.0)
        .cursor(Cursor::Pointer)
        .focus_ring(2.0, 1.0, p.blue)
        .hover_fill(p.tint)
        .child(
            strong(leg.account.as_str(), 11.0, p.accent)
                .w_full()
                .min_w(0.0)
                .wrap_anywhere(),
        )
        .on_press(move |s: &mut Beans| s.journal_account(account.clone()));
    let units = match &leg.units {
        Some(units) => {
            let precision = leg.units_precision.unwrap_or(units.number.scale());
            let color = signed_color(p, units.number);
            mono(
                format!(
                    "{} {}",
                    units.number.format_display(precision),
                    units.commodity
                ),
                11.0,
                color,
            )
            .max_w(168.0)
            .min_w(0.0)
            .wrap_anywhere()
            .selectable(true)
        }
        None => mono("No units", 10.0, p.muted),
    };
    let mut detail = col()
        .key(format!("inspector-leg-{index}"))
        .w_full()
        .min_w(0.0)
        .px(9.0)
        .py(8.0)
        .gap(5.0)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(7.0)
                .items_start()
                .child(account_link)
                .child(units),
        );
    if leg.inferred || leg.flag.is_some() {
        let mut badges = row().w_full().min_w(0.0).gap(5.0).center_y().flex_wrap();
        if leg.inferred {
            badges = badges.child(pill("inferred", p.blue, p.blue.alpha(0.13)));
        }
        if let Some(flag) = leg.flag {
            badges = badges.child(pill(format!("flag {flag}"), p.amber, p.amber.alpha(0.13)));
        }
        detail = detail.child(badges);
    }
    if let Some(cost) = &leg.cost {
        detail = detail.child(annotation(p, "Cost", cost_text(cost)));
    }
    if let Some(price) = &leg.price {
        detail = detail.child(annotation(
            p,
            "Price",
            format!(
                "{} {} {}",
                if price.is_total { "@@" } else { "@" },
                price.amount.number,
                price.amount.commodity
            ),
        ));
    }
    if !leg.metadata.is_empty() {
        detail = detail.child(metadata_rows(p, &leg.metadata));
    }
    if separator {
        detail.border_sides(RULE, p.hairline)
    } else {
        detail
    }
}

fn signed_color(p: &Palette, value: Decimal) -> Color {
    match value.cmp(&Decimal::ZERO) {
        std::cmp::Ordering::Greater => p.green,
        std::cmp::Ordering::Less => p.red,
        std::cmp::Ordering::Equal => p.secondary,
    }
}

fn cost_text(cost: &CostSpec) -> String {
    let mut result = String::from("{");
    match (&cost.unit_cost, &cost.total_cost) {
        (Some(unit), Some(total)) if unit.commodity == total.commodity => {
            let _ = write!(
                result,
                "{} # {} {}",
                unit.number, total.number, unit.commodity
            );
        }
        (unit, total) => {
            if let Some(unit) = unit {
                let _ = write!(result, "{} {}", unit.number, unit.commodity);
            }
            if let Some(total) = total {
                if unit.is_some() {
                    result.push_str(", ");
                }
                let _ = write!(result, "# {} {}", total.number, total.commodity);
            }
        }
    }
    if let Some(date) = cost.date {
        if result.len() > 1 {
            result.push_str(", ");
        }
        let _ = write!(result, "{date}");
    }
    if let Some(label) = &cost.label {
        if result.len() > 1 {
            result.push_str(", ");
        }
        result.push('"');
        for ch in label.chars() {
            if matches!(ch, '"' | '\\') {
                result.push('\\');
            }
            result.push(ch);
        }
        result.push('"');
    }
    result.push('}');
    result
}

fn annotation(p: &Palette, title: &str, value: String) -> El {
    row()
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .items_start()
        .child(label(title, 10.0, p.muted).w(32.0))
        .child(
            mono(value, 10.0, p.secondary)
                .grow(1.0)
                .min_w(0.0)
                .wrap_anywhere()
                .selectable(true),
        )
}

fn metadata(p: &Palette, pairs: &[(String, String)]) -> El {
    metadata_rows(p, pairs)
        .padding(9.0)
        .radius(6.0)
        .fill(p.surface2)
}

fn metadata_rows(p: &Palette, pairs: &[(String, String)]) -> El {
    col()
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .children(pairs.iter().map(|(key, value)| {
            row()
                .w_full()
                .min_w(0.0)
                .gap(7.0)
                .items_start()
                .child(
                    mono(key.as_str(), 10.0, p.muted)
                        .w(87.0)
                        .min_w(0.0)
                        .wrap_anywhere(),
                )
                .child(
                    mono(value.as_str(), 11.0, p.ink)
                        .grow(1.0)
                        .min_w(0.0)
                        .wrap_anywhere()
                        .selectable(true),
                )
        }))
}

fn attachments_section(s: &Beans, p: &Palette, items: &[AttachmentRef]) -> El {
    s.attachments.drain_pdf_results();
    let heading = row()
        .w_full()
        .min_w(0.0)
        .center_y()
        .gap(6.0)
        .child(section_heading(p, "Attachments").grow(1.0))
        .child(
            mono(items.len().to_string(), 10.0, p.secondary)
                .px(6.0)
                .py(2.0)
                .radius(4.0)
                .fill(p.surface2),
        );

    let mut list = col().w_full().min_w(0.0).gap(8.0);
    for (idx, att) in items.iter().enumerate() {
        let kind_label = match att.kind {
            AttachmentKind::Image => "Image",
            AttachmentKind::Pdf => "PDF",
            AttachmentKind::Other => "File",
        };
        let (status_label, status_fg, status_bg) = match att.status {
            AttachmentStatus::Found => ("Found", p.green, p.green.alpha(0.14)),
            AttachmentStatus::Missing => ("Missing", p.amber, p.amber.alpha(0.15)),
            AttachmentStatus::BlockedOutsideRoot => {
                ("Blocked outside ledger root", p.red, p.red.alpha(0.15))
            }
        };

        let open_path = att.resolved_path.clone();
        let can_open = att.status == AttachmentStatus::Found;
        let mut pill_row = row()
            .key(format!("inspector-att-{idx}"))
            .role("button")
            .focusable(can_open)
            .press_on_return()
            .w_full()
            .min_w(0.0)
            .px(9.0)
            .py(7.0)
            .gap(7.0)
            .center_y()
            .radius(6.0)
            .fill(p.surface2)
            .border(1.0, p.hairline)
            .child(
                rune::icon(&icons::PAPERCLIP, 13.0)
                    .color(p.accent)
                    .a11y_hidden(),
            )
            .child(pill(kind_label, p.accent, p.tint))
            .child(
                mono(att.label.as_str(), 11.0, p.ink)
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate_middle(),
            )
            .child(pill(status_label, status_fg, status_bg));

        if can_open {
            pill_row = pill_row
                .cursor(Cursor::Pointer)
                .hover_fill(p.tint)
                .help(format!(
                    "Click to open {}",
                    display_path(&att.resolved_path)
                ))
                .on_press(move |st: &mut Beans| {
                    if let Err(err) = open_attachment_externally(&open_path) {
                        st.toast(format!("Could not open attachment: {err}"));
                    }
                });
        } else {
            pill_row = pill_row.help(format!("{} ({})", att.raw_path, att.source));
        }

        let mut card = col().w_full().min_w(0.0).gap(6.0).child(pill_row);

        if att.status == AttachmentStatus::Found {
            match att.kind {
                AttachmentKind::Image => {
                    if let Some(img) = s.attachments.get_image(&att.resolved_path) {
                        card = card.child(
                            el().key(format!("inspector-att-img-{idx}"))
                                .w_full()
                                .h(164.0)
                                .radius(6.0)
                                .fill(p.canvas)
                                .border(1.0, p.hairline)
                                .pixels_fit(img.pixels(), SurfaceFit::Fit),
                        );
                    }
                }
                AttachmentKind::Pdf => {
                    let pdf_path = att.resolved_path.clone();
                    let pdf_state = s.attachments.pdfs.borrow();
                    match pdf_state.get(&att.resolved_path) {
                        Some(PdfPreviewState::Ready(img)) => {
                            card = card.child(
                                el().key(format!("inspector-att-pdf-{idx}"))
                                    .w_full()
                                    .h(184.0)
                                    .radius(6.0)
                                    .fill(p.canvas)
                                    .border(1.0, p.hairline)
                                    .pixels_fit(img.pixels(), SurfaceFit::Fit),
                            );
                        }
                        Some(PdfPreviewState::Loading) => {
                            card = card.child(
                                label("Rendering PDF page 1 preview...", 11.0, p.secondary).px(6.0),
                            );
                        }
                        Some(PdfPreviewState::Unavailable(reason)) => {
                            card = card.child(
                                label("PDF attached - click to open", 11.0, p.secondary)
                                    .px(6.0)
                                    .help(reason.clone()),
                            );
                        }
                        None => {
                            card = card.child(
                                row()
                                    .w_full()
                                    .px(4.0)
                                    .gap(8.0)
                                    .center_y()
                                    .child(
                                        label("PDF attached - click to open", 11.0, p.secondary)
                                            .grow(1.0)
                                            .min_w(0.0)
                                            .truncate(),
                                    )
                                    .child(
                                        button(
                                            p,
                                            format!("inspector-pdf-prev-{idx}"),
                                            "Preview",
                                            false,
                                        )
                                        .h(24.0)
                                        .px(8.0)
                                        .on_press(
                                            move |st: &mut Beans| {
                                                st.attachments
                                                    .request_pdf_preview(pdf_path.clone());
                                            },
                                        ),
                                    ),
                            );
                        }
                    }
                }
                AttachmentKind::Other => {}
            }
        }

        list = list.child(card);
    }

    col()
        .key("inspector-attachments")
        .w_full()
        .min_w(0.0)
        .gap(7.0)
        .child(heading)
        .child(list)
}

fn open_attachment_externally(path: &Path) -> io::Result<()> {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let mut child = Command::new(opener).arg(path).spawn()?;
    thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

fn source(p: &Palette, root: &Path, span: &SourceSpan) -> El {
    let section = col()
        .key("inspector-source")
        .w_full()
        .min_w(0.0)
        .gap(7.0)
        .child(section_heading(p, "Beancount source"));
    if span.file.as_os_str().is_empty() {
        return section.child(label("Source is not available.", 11.0, p.muted));
    }
    let relative = relative_to(&span.file, root.parent().unwrap_or_else(|| Path::new("")));
    let reference = format!("{}:{}", display_path(&relative), span.line);
    let header = row()
        .w_full()
        .min_w(0.0)
        .h(28.0)
        .px(9.0)
        .center_y()
        .fill(p.surface2)
        .border_sides(RULE, p.hairline)
        .child(
            mono(reference.as_str(), 10.0, p.secondary)
                .grow(1.0)
                .min_w(0.0)
                .truncate_middle()
                .selectable(true),
        );
    let line_w = (span.end_line.to_string().len() as f32 * 7.0).max(22.0);
    let lines = col().w_full().min_w(0.0).px(8.0).py(7.0).gap(3.0).children(
        span.raw_text.lines().enumerate().map(|(index, line)| {
            row()
                .w_full()
                .min_w(0.0)
                .min_h(14.0)
                .gap(7.0)
                .items_start()
                .child(row().w(line_w).justify_end().child(mono(
                    (span.line + index).to_string(),
                    10.0,
                    p.muted,
                )))
                .child(
                    mono(line, 10.0, p.ink)
                        .grow(1.0)
                        .min_w(0.0)
                        .wrap_anywhere()
                        .selectable(true),
                )
        }),
    );
    let path = span.file.clone();
    let line = span.line;
    let actions = row()
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .center_y()
        .flex_wrap()
        .child(
            button(p, "inspector-open-editor", "Open in $EDITOR", false)
                .gap(5.0)
                .child(
                    rune::icon(&icons::EXTERNAL, 12.0)
                        .color(p.secondary)
                        .a11y_hidden(),
                )
                .on_press(move |s: &mut Beans| {
                    if let Err(error) = open_in_editor(&path, line) {
                        s.toast(format!("Could not open source: {error}"));
                    }
                }),
        )
        .child(
            button(p, "inspector-copy-ref", "Copy Ref", false)
                .gap(5.0)
                .child(
                    rune::icon(&icons::COPY, 12.0)
                        .color(p.secondary)
                        .a11y_hidden(),
                )
                .on_press_tx(move |s: &mut Beans, tx| {
                    tx.copy(reference.clone());
                    s.toast("Source reference copied");
                }),
        );
    section
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .radius(7.0)
                .fill(p.canvas)
                .border(1.0, p.hairline)
                .child(header)
                .child(lines),
        )
        .child(actions)
}

fn relative_to(path: &Path, base: &Path) -> PathBuf {
    if let Ok(relative) = path.strip_prefix(base) {
        return relative.to_path_buf();
    }
    let mut path_parts = path.components().peekable();
    let mut base_parts = base.components().peekable();
    let mut shared = false;
    while let (Some(path_part), Some(base_part)) = (path_parts.peek(), base_parts.peek()) {
        if path_part != base_part {
            break;
        }
        shared = true;
        path_parts.next();
        base_parts.next();
    }
    if !shared {
        return path.to_path_buf();
    }
    std::iter::repeat_n(OsStr::new(".."), base_parts.count())
        .chain(path_parts.map(|part| part.as_os_str()))
        .collect()
}

fn editor_words(value: &OsStr) -> io::Result<Vec<OsString>> {
    if Path::new(value).is_file() {
        return Ok(vec![value.to_owned()]);
    }
    let Some(value) = value.to_str() else {
        return Ok(vec![value.to_owned()]);
    };
    let mut words = Vec::new();
    let mut current = String::new();
    let mut quote = None;
    let mut escaped = false;
    let mut in_word = false;
    // Shell-like quoting for argv only. No shell, expansion, or pipelines.
    for ch in value.chars() {
        if escaped {
            current.push(ch);
            escaped = false;
        } else if ch == '\\' && quote != Some('\'') {
            escaped = true;
        } else if let Some(delimiter) = quote {
            if ch == delimiter {
                quote = None;
            } else {
                current.push(ch);
            }
        } else if matches!(ch, '\'' | '"') {
            quote = Some(ch);
            in_word = true;
        } else if ch.is_whitespace() {
            if in_word {
                words.push(OsString::from(std::mem::take(&mut current)));
                in_word = false;
            }
        } else {
            current.push(ch);
            in_word = true;
        }
        if escaped || !current.is_empty() {
            in_word = true;
        }
    }
    if escaped || quote.is_some() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Unclosed quote or escape in the editor command",
        ));
    }
    if in_word {
        words.push(current.into());
    }
    Ok(words)
}

pub(crate) fn open_in_editor(path: &Path, line: usize) -> io::Result<()> {
    let mut path = std::path::absolute(path)?.into_os_string();
    // Preserve the path as a single OS argument, even if it contains spaces, metacharacters,
    // or non-UTF-8 bytes. Its absolute form can't be mistaken for an editor option.
    let mut configured = None;
    for variable in ["VISUAL", "EDITOR"] {
        if let Some(value) = env::var_os(variable) {
            let words = editor_words(&value)?;
            if !words.is_empty() {
                configured = Some(words);
                break;
            }
        }
    }
    let child = if let Some(words) = configured {
        let (program, arguments) = words
            .split_first()
            .expect("configured editor has a program");
        let mut arguments = arguments.to_vec();
        let name = Path::new(program)
            .file_name()
            .and_then(OsStr::to_str)
            .unwrap_or("");
        match name {
            "code" | "code-insiders" | "codium" | "cursor" => {
                arguments.push("--goto".into());
                path.push(format!(":{line}"));
            }
            "hx" | "helix" => path.push(format!(":{line}")),
            "vi" | "vim" | "nvim" | "gvim" | "nano" | "emacs" | "emacsclient" => {
                arguments.push(format!("+{line}").into());
            }
            _ => {}
        }
        arguments.push(path);
        let terminal = matches!(
            name,
            "vi" | "vim" | "nvim" | "nano" | "hx" | "helix" | "micro" | "kak"
        );
        if terminal && !io::stdin().is_terminal() && cfg!(target_os = "linux") {
            launch_terminal(program, &arguments)?
        } else {
            Command::new(program).args(arguments).spawn()?
        }
    } else {
        let opener = if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        Command::new(opener).arg(path).spawn()?
    };
    thread::spawn(move || {
        let mut child = child;
        let _ = child.wait();
    });
    Ok(())
}

fn launch_terminal(program: &OsStr, arguments: &[OsString]) -> io::Result<Child> {
    for (terminal, separator) in [
        ("xdg-terminal-exec", None),
        ("gnome-terminal", Some("--")),
        ("konsole", Some("-e")),
        ("xterm", Some("-e")),
    ] {
        match Command::new(terminal)
            .args(separator)
            .arg(program)
            .args(arguments)
            .spawn()
        {
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            result => return result,
        }
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "No terminal emulator found for the configured editor",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editor_command_splits_quoted_arguments_without_interpretation() {
        let words = editor_words(OsStr::new(
            r#""/opt/Editor Suite/editor" --wait '$(literal)' escaped\ space """#,
        ))
        .unwrap();
        assert_eq!(
            words,
            [
                "/opt/Editor Suite/editor",
                "--wait",
                "$(literal)",
                "escaped space",
                ""
            ]
        );
        assert!(editor_words(OsStr::new("editor 'unterminated")).is_err());
    }

    #[test]
    fn source_reference_for_an_include_outside_the_root_directory_is_relative() {
        assert_eq!(
            relative_to(
                Path::new("/ledger/shared/transaction.bean"),
                Path::new("/ledger/2026/book")
            ),
            Path::new("../../shared/transaction.bean")
        );
    }
}
