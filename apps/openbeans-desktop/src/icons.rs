//! Crisp custom SVG icon set for OpenBeans.
//!
//! All interface glyphs share a 16x16 coordinate grid with 1.35px round-capped strokes
//! tinted via `currentColor` so `.color(...)` applies theme tokens directly.

use rune::Icon;

use crate::state::Workspace;

/// OpenBeans roasted coffee bean emblem on a 20x20 master grid.
pub static BEAN_MARK: Icon = Icon {
    name: "ob-bean-mark",
    view: 20.0,
    body: r#"<path d="M15.09 4.91C17.08 6.90 16.42 10.80 13.61 13.61C10.80 16.42 6.90 17.08 4.91 15.09C2.92 13.10 3.58 9.20 6.39 6.39C9.20 3.58 13.10 2.92 15.09 4.91Z" fill="currentColor" fill-opacity="0.16" stroke="currentColor" stroke-width="1.65" stroke-linejoin="round"/><path d="M14.7 5.3C11.9 6.9 11.4 8.6 10 10C8.6 11.4 8.1 13.1 5.3 14.7" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/>"#,
};

// Workspace icons

/// Overview workspace: pulse trajectory inside ledger axes.
pub static OVERVIEW: Icon = Icon {
    name: "ob-overview",
    view: 16.0,
    body: r#"<path d="M2.5 2.75V13.25H13.5M4.5 10.25L7.1 7.25L9.4 9.15L12.8 4.75" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// Journal workspace: structured double-entry transaction lines.
pub static JOURNAL: Icon = Icon {
    name: "ob-journal",
    view: 16.0,
    body: r#"<path d="M2.75 4.25H3.75M6 4.25H13.25M2.75 8H3.75M6 8H13.25M2.75 11.75H3.75M6 11.75H10.75" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/>"#,
};

/// Accounts workspace: collapsible account hierarchy tree.
pub static ACCOUNTS: Icon = Icon {
    name: "ob-accounts",
    view: 16.0,
    body: r#"<path d="M3 2.75H7.25V5.75H3ZM5.1 5.75V12.25H8.5M5.1 9H8.5M8.5 9H13M8.5 12.25H12.25" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// Holdings workspace: stacked coins and portfolio lots.
pub static HOLDINGS: Icon = Icon {
    name: "ob-holdings",
    view: 16.0,
    body: r#"<ellipse cx="8" cy="4.4" rx="4.75" ry="1.9" fill="none" stroke="currentColor" stroke-width="1.35"/><path d="M3.25 4.4V11.5C3.25 12.55 5.38 13.4 8 13.4C10.62 13.4 12.75 12.55 12.75 11.5V4.4M3.25 7.95C3.25 9 5.38 9.85 8 9.85C10.62 9.85 12.75 9 12.75 7.95" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/>"#,
};

/// Queries workspace: BQL terminal prompt.
pub static QUERIES: Icon = Icon {
    name: "ob-queries",
    view: 16.0,
    body: r#"<rect x="2.25" y="3.25" width="11.5" height="9.5" rx="1.6" fill="none" stroke="currentColor" stroke-width="1.35"/><path d="M4.8 6.25L7.05 8L4.8 9.75M8.4 9.75H11.1" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// Ledger and diagnostics workspace: entry statistics bars.
pub static LEDGER: Icon = Icon {
    name: "ob-ledger",
    view: 16.0,
    body: r#"<path d="M2.25 13H13.75M3.6 13V8.75M6.55 13V4.5M9.5 13V6.75M12.45 13V3.25" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/>"#,
};

// Chrome and control icons

/// Global search / omnibox magnifying glass.
pub static SEARCH: Icon = Icon {
    name: "ob-search",
    view: 16.0,
    body: r#"<circle cx="7" cy="7" r="4.1" fill="none" stroke="currentColor" stroke-width="1.35"/><path d="M10.1 10.1L13.3 13.3" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/>"#,
};

/// Sun icon for switching to Archival Paper Light mode.
pub static SUN: Icon = Icon {
    name: "ob-sun",
    view: 16.0,
    body: r#"<circle cx="8" cy="8" r="2.75" fill="none" stroke="currentColor" stroke-width="1.35"/><path d="M8 2.25V3.5M8 12.5V13.75M2.25 8H3.5M12.5 8H13.75M3.93 3.93L4.82 4.82M11.18 11.18L12.07 12.07M12.07 3.93L11.18 4.82M4.82 11.18L3.93 12.07" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/>"#,
};

/// Crescent moon icon for switching to Espresso Obsidian Dark mode.
pub static MOON: Icon = Icon {
    name: "ob-moon",
    view: 16.0,
    body: r#"<path d="M12.75 9.8A4.85 4.85 0 0 1 6.2 3.25A5.15 5.15 0 1 0 12.75 9.8Z" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// Right-hand transaction inspector sidebar toggle.
pub static INSPECTOR: Icon = Icon {
    name: "ob-inspector",
    view: 16.0,
    body: r#"<rect x="2.25" y="3" width="11.5" height="10" rx="1.75" fill="none" stroke="currentColor" stroke-width="1.35"/><path d="M9.85 3V13" fill="none" stroke="currentColor" stroke-width="1.35"/>"#,
};

/// Open folder glyph for opening a `.beancount` ledger file.
pub static FOLDER_OPEN: Icon = Icon {
    name: "ob-folder-open",
    view: 16.0,
    body: r#"<path d="M2.25 4.25C2.25 3.7 2.7 3.25 3.25 3.25H6.1L7.35 4.75H12.25C12.8 4.75 13.25 5.2 13.25 5.75V7H4.15L2.45 12.15C2.32 12.5 2.25 12.2 2.25 11.75V4.25ZM2.45 12.15C2.6 12.55 2.95 12.75 3.4 12.75H11.9C12.35 12.75 12.72 12.45 12.85 12.02L14 7.75C14.12 7.32 13.8 7 13.35 7H4.15" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// Right-pointing chevron for collapsed account rows.
pub static CHEVRON_RIGHT: Icon = Icon {
    name: "ob-chevron-right",
    view: 16.0,
    body: r#"<path d="M6.25 4.25L10 8L6.25 11.75" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// Down-pointing chevron for expanded account rows and dropdowns.
pub static CHEVRON_DOWN: Icon = Icon {
    name: "ob-chevron-down",
    view: 16.0,
    body: r#"<path d="M4.25 6.25L8 10L11.75 6.25" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// Close / dismiss cross.
pub static CLOSE: Icon = Icon {
    name: "ob-close",
    view: 16.0,
    body: r#"<path d="M4.25 4.25L11.75 11.75M11.75 4.25L4.25 11.75" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/>"#,
};

/// Warning triangle for diagnostics, unpriced commodities, or failed balances.
pub static WARNING: Icon = Icon {
    name: "ob-warning",
    view: 16.0,
    body: r#"<path d="M8 2.6L13.75 12.8H2.25L8 2.6ZM8 6.4V9.3" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/><circle cx="8" cy="11.15" r="0.7" fill="currentColor"/>"#,
};

/// Crisp checkmark for cleared transactions and passing assertions.
pub static CHECK: Icon = Icon {
    name: "ob-check",
    view: 16.0,
    body: r#"<path d="M3.25 8.4L6.4 11.55L12.75 4.75" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// Hash tag glyph for Beancount `#tags`.
pub static TAG: Icon = Icon {
    name: "ob-tag",
    view: 16.0,
    body: r#"<path d="M6.25 3L4.95 13M11.05 3L9.75 13M3.25 6.15H12.75M2.75 9.85H12.25" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/>"#,
};

/// Quick command action bolt glyph for the omnibox.
pub static COMMAND: Icon = Icon {
    name: "ob-command",
    view: 16.0,
    body: r#"<path d="M8.85 2.35L4.1 8.55H7.9L7.15 13.65L11.9 7.45H8.1L8.85 2.35Z" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// External editor launch arrow.
pub static EXTERNAL: Icon = Icon {
    name: "ob-external",
    view: 16.0,
    body: r#"<path d="M6.75 3.5H3.5V12.5H12.5V9.25M8.5 7.5L13 3M9.5 3H13V6.5" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// Copy source reference glyph.
pub static COPY: Icon = Icon {
    name: "ob-copy",
    view: 16.0,
    body: r#"<rect x="5.5" y="5.5" width="7.25" height="7.25" rx="1.2" fill="none" stroke="currentColor" stroke-width="1.3"/><path d="M3.25 10.25V4.25C3.25 3.7 3.7 3.25 4.25 3.25H10.25" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round"/>"#,
};

/// Plus glyph for quick-add transaction action.
pub static PLUS: Icon = Icon {
    name: "ob-plus",
    view: 16.0,
    body: r#"<path d="M8 3.25V12.75M3.25 8H12.75" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/>"#,
};

/// Triage workspace: flag queue glyph for pending `!` transactions.
pub static TRIAGE: Icon = Icon {
    name: "ob-triage",
    view: 16.0,
    body: r#"<path d="M3.75 2.75V13.25M3.75 3.5H11.75L9.85 6.5L11.75 9.5H3.75" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// Import workspace: statement tray with incoming arrow.
pub static IMPORT: Icon = Icon {
    name: "ob-import",
    view: 16.0,
    body: r#"<path d="M8 2.5V9.5M5.25 6.75L8 9.5L10.75 6.75M2.75 10.5V12.25C2.75 12.8 3.2 13.25 3.75 13.25H12.25C12.8 13.25 13.25 12.8 13.25 12.25V10.5" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// Paperclip glyph for receipt and PDF attachments.
pub static PAPERCLIP: Icon = Icon {
    name: "ob-paperclip",
    view: 16.0,
    body: r#"<path d="M10.8 4.6L5.8 9.6C5.1 10.3 5.1 11.4 5.8 12.1C6.5 12.8 7.6 12.8 8.3 12.1L12.6 7.8C13.8 6.6 13.8 4.7 12.6 3.5C11.4 2.3 9.5 2.3 8.3 3.5L3.9 7.9C2.2 9.6 2.2 12.3 3.9 14" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// Returns the custom SVG icon for a workspace.
pub fn workspace(ws: Workspace) -> &'static Icon {
    match ws {
        Workspace::Overview => &OVERVIEW,
        Workspace::Journal => &JOURNAL,
        Workspace::Accounts => &ACCOUNTS,
        Workspace::Holdings => &HOLDINGS,
        Workspace::Queries => &QUERIES,
        Workspace::Ledger => &LEDGER,
        Workspace::Triage => &TRIAGE,
        Workspace::Import => &IMPORT,
    }
}
