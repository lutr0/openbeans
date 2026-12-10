//! Persistent OpenBeans application shell: left navigation rail and 52px top header bar.

use openbeans_core::Severity;
use openbeans_store::ConversionMode;
use rune::{Color, Current, Cursor, Curve, El, HasPopup, col, el, icon, row, spacer, text};

use crate::dataset::display_path;
use crate::icons;
use crate::state::{Beans, Period, SavedView, Workspace};
use crate::theme::{self, HOVER, Palette};
use crate::ui;

/// Full left rail width on roomy desktop viewports (>= 1200px).
pub const RAIL_WIDTH: f32 = 224.0;
/// Compact left rail width for 1024px desktop viewports, keeping inner layouts spacious.
pub const RAIL_WIDTH_COMPACT: f32 = 188.0;
/// Persistent top bar height.
pub const HEADER_HEIGHT: f32 = 52.0;

const fn platform_chord(mac: &'static str, other: &'static str) -> &'static str {
    if cfg!(target_os = "macos") {
        mac
    } else {
        other
    }
}

pub const OPEN_CHORD: &str = platform_chord("Cmd+O", "Ctrl+O");
pub const NEW_TXN_CHORD: &str = platform_chord("Cmd+N", "Ctrl+N");
pub const SEARCH_CHORD: &str = platform_chord("Cmd+K", "Ctrl+K");
pub const INSPECTOR_CHORD: &str = platform_chord("Cmd+E", "Ctrl+E");
pub const THEME_CHORD: &str = platform_chord("Cmd+T", "Ctrl+T");

/// Computes responsive left rail width for a given window width.
pub fn rail_width(window: f32) -> f32 {
    if window >= 1200.0 {
        RAIL_WIDTH
    } else {
        RAIL_WIDTH_COMPACT
    }
}

/// Left navigation rail with OpenBeans brand mark, active ledger strip, six workspaces,
/// native file open action, and compact telemetry footer.
pub fn rail(s: &Beans, p: &Palette, width: f32) -> El {
    let roomy = width >= 208.0;
    let pad = if roomy { 12.0 } else { 10.0 };

    let file_name = s
        .data
        .root
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "ledger.beancount".to_owned());
    let file_path = display_path(&s.data.root);

    let errors = s
        .data
        .ledger
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .count();

    // Brand lockup aligned to the 52px header bar
    let brand_badge = row()
        .size(26.0, 26.0)
        .center()
        .radius(7.0)
        .fill(p.tint)
        .border(1.0, p.accent.alpha(if p.dark { 0.40 } else { 0.32 }))
        .child(icon(&icons::BEAN_MARK, 16.0).color(p.accent).a11y_hidden());

    let currency_pill = row()
        .h(18.0)
        .px(5.0)
        .center_y()
        .radius(4.0)
        .fill(p.surface2)
        .border(1.0, p.hairline)
        .child(
            text(s.data.currency.clone())
                .font(theme::mono(10.0, 400.0).lh(14.0))
                .color(p.secondary)
                .nowrap(),
        );

    let brand = row()
        .key("rail-brand")
        .w_full()
        .h(HEADER_HEIGHT)
        .px(pad)
        .gap(8.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], p.hairline)
        .child(brand_badge)
        .child(
            text("OpenBeans")
                .font(theme::sans(14.5, 600.0).tracking(-0.25))
                .color(p.ink)
                .nowrap(),
        )
        .child(spacer())
        .child(currency_pill);

    // Active ledger file indicator
    let health_dot = ui::dot(if errors == 0 { p.green } else { p.amber });
    let active_file = row()
        .key("rail-active-file")
        .role("button")
        .focusable(true)
        .press_on_return()
        .w_full()
        .h(28.0)
        .px(8.0)
        .gap(7.0)
        .center_y()
        .radius(6.0)
        .fill(p.surface)
        .hover_fill(p.surface2)
        .press_fill(p.pressed())
        .hover_motion(HOVER, HOVER)
        .press_motion(Curve::Instant, Curve::Instant)
        .border(1.0, p.hairline)
        .cursor(Cursor::Pointer)
        .focus_ring(2.0, 1.0, p.blue)
        .label(format!("Active ledger: {file_name}"))
        .help(file_path)
        .on_press_tx(|st: &mut Beans, tx| {
            st.go(Workspace::Ledger);
            tx.instant();
        })
        .child(health_dot)
        .child(
            text(file_name)
                .font(theme::mono(11.5, 400.0).lh(15.0))
                .color(p.secondary)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        );

    let file_wrap = col().w_full().px(pad).pt(10.0).pb(4.0).child(active_file);

    // Workspace navigation items (1 through 6)
    let mut nav = col().w_full().px(pad).pt(8.0).pb(8.0).gap(2.0).child(
        row().w_full().h(20.0).px(8.0).center_y().child(
            text("WORKSPACES")
                .font(theme::sans(10.0, 600.0).tracking(0.65).lh(14.0))
                .color(p.muted)
                .nowrap(),
        ),
    );

    for (idx, ws) in Workspace::ALL.iter().copied().enumerate() {
        nav = nav.child(nav_item(s, p, ws, idx + 1, roomy, errors));
    }

    // Pinned Saved Filter Views section
    if !s.saved_views.is_empty() {
        nav = nav
            .child(el().w_full().h(1.0).mt(10.0).mb(6.0).fill(p.hairline))
            .child(
                row().w_full().h(20.0).px(8.0).center_y().child(
                    text("SAVED VIEWS")
                        .font(theme::sans(10.0, 600.0).tracking(0.65).lh(14.0))
                        .color(p.muted)
                        .nowrap(),
                ),
            );
        for saved in &s.saved_views {
            nav = nav.child(saved_view_item(s, p, saved, roomy));
        }
    }

    // Quick-Add Transaction button (+ New Txn)
    let new_txn_btn = row()
        .key("rail-new-txn")
        .role("button")
        .focusable(true)
        .press_on_return()
        .w_full()
        .h(32.0)
        .px(9.0)
        .gap(7.0)
        .center_y()
        .radius(7.0)
        .fill(p.tint)
        .hover_fill(p.accent.alpha(if p.dark { 0.24 } else { 0.18 }))
        .press_fill(p.accent.alpha(0.28))
        .hover_motion(HOVER, HOVER)
        .press_motion(Curve::Instant, Curve::Instant)
        .border(1.0, p.accent.alpha(if p.dark { 0.45 } else { 0.35 }))
        .cursor(Cursor::Pointer)
        .focus_ring(2.0, 1.0, p.blue)
        .label("New Transaction")
        .help(format!("Quick-Add a new transaction ({NEW_TXN_CHORD})"))
        .shortcut_hint(NEW_TXN_CHORD)
        .on_press_tx(|st: &mut Beans, tx| crate::quick_add::open(st, tx))
        .child(icon(&icons::PLUS, 14.0).color(p.accent).a11y_hidden())
        .child(
            text("New Txn")
                .font(theme::sans(12.0, 600.0))
                .color(p.accent)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .child(ui::kbd(p, NEW_TXN_CHORD).a11y_hidden());

    // Native open .beancount action button
    let open_btn = row()
        .key("rail-open-ledger")
        .role("button")
        .focusable(true)
        .press_on_return()
        .w_full()
        .h(32.0)
        .px(9.0)
        .gap(7.0)
        .center_y()
        .radius(7.0)
        .fill(p.surface)
        .hover_fill(p.surface2)
        .press_fill(p.pressed())
        .hover_motion(HOVER, HOVER)
        .press_motion(Curve::Instant, Curve::Instant)
        .border(1.0, p.hairline)
        .cursor(Cursor::Pointer)
        .focus_ring(2.0, 1.0, p.blue)
        .label("Open .beancount")
        .help(format!("Open a .beancount ledger file ({OPEN_CHORD})"))
        .shortcut_hint(OPEN_CHORD)
        .on_press_tx(|st: &mut Beans, tx| st.open_dialog(tx))
        .child(
            icon(&icons::FOLDER_OPEN, 14.0)
                .color(p.accent)
                .a11y_hidden(),
        )
        .child(
            text(if roomy {
                "Open .beancount"
            } else {
                "Open ledger"
            })
            .font(theme::sans(12.0, 500.0))
            .color(p.ink)
            .grow(1.0)
            .min_w(0.0)
            .truncate(),
        )
        .child(ui::kbd(p, OPEN_CHORD).a11y_hidden());

    let open_wrap = col()
        .w_full()
        .px(pad)
        .pb(10.0)
        .gap(6.0)
        .child(new_txn_btn)
        .child(open_btn);

    // Compact bottom telemetry strip
    let entries_str = ui::count(s.data.ledger.counts.total);
    let ms = s.data.index_us as f64 / 1000.0;
    let latency_str = format!("{ms:.1} ms");
    let err_str = if errors == 1 {
        "1 error".to_owned()
    } else {
        format!("{} errors", ui::count(errors))
    };
    let err_color = if errors == 0 { p.green } else { p.amber };
    let files_count = s.data.ledger.manifest.len();
    let files_str = if files_count == 1 {
        "1 file".to_owned()
    } else {
        format!("{files_count} files")
    };
    let summary_tip = format!("{entries_str} entries · {err_str} · {latency_str}");

    let telemetry = col()
        .key("rail-telemetry")
        .role("status")
        .w_full()
        .px(pad)
        .py(10.0)
        .gap(4.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], p.hairline)
        .help(summary_tip)
        .child(
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .child(ui::dot(err_color))
                .child(ui::label(
                    format!("{entries_str} entries"),
                    11.0,
                    p.secondary,
                ))
                .child(spacer())
                .child(ui::label(err_str, 11.0, err_color)),
        )
        .child(
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .child(ui::label(files_str, 10.5, p.muted))
                .child(spacer())
                .child(ui::mono(latency_str, 10.5, p.accent)),
        );

    col()
        .key("ob-rail")
        .role("navigation")
        .w(width)
        .h_full()
        .fill(p.rail)
        .border_sides([0.0, 1.0, 0.0, 0.0], p.hairline)
        .child(brand)
        .child(file_wrap)
        .child(ui::scroll(p, "rail-nav-scroll", nav))
        .child(open_wrap)
        .child(telemetry)
}

fn nav_item(
    s: &Beans,
    p: &Palette,
    ws: Workspace,
    ordinal: usize,
    roomy: bool,
    errors: usize,
) -> El {
    let active = s.workspace == ws;
    let key_str = ordinal.to_string();
    let badge_val = workspace_badge(s, ws);
    let tip = match &badge_val {
        Some(count_str) => format!("{} ({count_str})  [{ordinal}]", ws.label()),
        None => format!("{}  [{ordinal}]", ws.label()),
    };

    let mut item = row()
        .key(format!("nav-{}", ws.slug()))
        .role("button")
        .focusable(true)
        .press_on_return()
        .w_full()
        .h(32.0)
        .pl(6.0)
        .pr(if roomy { 8.0 } else { 6.0 })
        .gap(if roomy { 6.0 } else { 5.0 })
        .center_y()
        .radius(7.0)
        .cursor(Cursor::Pointer)
        .focus_ring(2.0, 1.0, p.blue)
        .label(ws.label().to_owned())
        .help(tip)
        .shortcut_hint(key_str.clone())
        .on_press_tx(move |st: &mut Beans, tx| {
            st.go(ws);
            tx.instant();
        });

    if active {
        item = item
            .fill(p.tint)
            .hover_fill(p.tint)
            .press_fill(p.accent.alpha(0.26))
            .current(Current::Page);
    } else {
        item = item
            .fill(Color::TRANSPARENT)
            .hover_fill(p.hover())
            .press_fill(p.pressed())
            .hover_motion(HOVER, HOVER)
            .press_motion(Curve::Instant, Curve::Instant);
    }

    // Signature roasted-copper left bar on the active workspace
    let indicator =
        el().w(2.5)
            .h(16.0)
            .radius(1.5)
            .fill(if active { p.accent } else { Color::TRANSPARENT });

    let glyph = icon(icons::workspace(ws), 15.0)
        .color(if active { p.accent } else { p.secondary })
        .a11y_hidden();

    let name = text(ws.label())
        .font(theme::sans(12.5, if active { 600.0 } else { 400.0 }))
        .color(if active { p.ink } else { p.secondary })
        .grow(1.0)
        .min_w(0.0)
        .truncate();

    item = item.child(indicator).child(glyph).child(name);

    if let Some(count_str) = badge_val {
        let is_ledger_warn = ws == Workspace::Ledger && errors > 0;
        let is_triage_warn = ws == Workspace::Triage && crate::views::triage::pending_count(s) > 0;
        let (fg, bg) = if is_ledger_warn || is_triage_warn {
            (p.amber, p.amber.alpha(0.16))
        } else if active {
            (p.accent, p.accent.alpha(if p.dark { 0.16 } else { 0.12 }))
        } else {
            (p.muted, p.surface2)
        };
        item = item.child(ui::badge(count_str, fg, bg).a11y_hidden());
    }

    if roomy {
        item = item.child(
            text(key_str)
                .font(theme::mono(10.0, 400.0).lh(14.0))
                .color(if active { p.accent } else { p.muted })
                .nowrap()
                .a11y_hidden(),
        );
    }

    item
}

fn saved_view_item(s: &Beans, p: &Palette, saved: &SavedView, roomy: bool) -> El {
    let active = s.workspace == Workspace::Journal && s.journal.filter == saved.filter;
    let id = saved.id;
    let dot_color = if active {
        p.accent
    } else if saved.filter.flag == Some('!') {
        p.amber
    } else if saved.filter.tag.is_some() {
        p.blue
    } else {
        p.secondary
    };

    let mut item = row()
        .key(format!("saved-view-{id}"))
        .role("button")
        .focusable(true)
        .press_on_return()
        .w_full()
        .h(28.0)
        .pl(8.0)
        .pr(if roomy { 6.0 } else { 4.0 })
        .gap(6.0)
        .center_y()
        .radius(6.0)
        .cursor(Cursor::Pointer)
        .focus_ring(2.0, 1.0, p.blue)
        .label(format!("Saved view {}", saved.name))
        .help(format!("Open saved journal filter: {}", saved.name))
        .on_press_tx(move |st: &mut Beans, tx| {
            st.apply_saved_view(id);
            tx.instant();
        });

    if active {
        item = item
            .fill(p.tint)
            .hover_fill(p.tint)
            .press_fill(p.accent.alpha(0.24));
    } else {
        item = item
            .fill(Color::TRANSPARENT)
            .hover_fill(p.hover())
            .press_fill(p.pressed())
            .hover_motion(HOVER, HOVER)
            .press_motion(Curve::Instant, Curve::Instant);
    }

    let unpin_btn = row()
        .key(format!("unpin-view-{id}"))
        .role("button")
        .focusable(true)
        .press_on_return()
        .size(18.0, 18.0)
        .center()
        .radius(4.0)
        .fill(Color::TRANSPARENT)
        .hover_fill(p.surface2)
        .press_fill(p.pressed())
        .cursor(Cursor::Pointer)
        .label(format!("Unpin {}", saved.name))
        .help(format!("Remove saved view '{}'", saved.name))
        .on_press_tx(move |st: &mut Beans, tx| {
            st.unpin_saved_view(id);
            tx.instant();
        })
        .child(
            text("x")
                .font(theme::mono(10.0, 400.0).lh(12.0))
                .color(p.muted)
                .nowrap(),
        );

    item.child(ui::dot(dot_color))
        .child(
            text(saved.name.clone())
                .font(theme::sans(12.0, if active { 600.0 } else { 400.0 }))
                .color(if active { p.ink } else { p.secondary })
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .child(unpin_btn)
}

fn workspace_badge(s: &Beans, ws: Workspace) -> Option<String> {
    let counts = &s.data.ledger.counts;
    match ws {
        Workspace::Overview => None,
        Workspace::Journal => Some(ui::count(counts.transaction)),
        Workspace::Accounts => Some(ui::count(s.data.ledger.accounts.len())),
        Workspace::Holdings => Some(ui::count(s.data.ledger.holdings.len())),
        Workspace::Queries => Some(ui::count(counts.query)),
        Workspace::Ledger => Some(ui::count(counts.total)),
        Workspace::Triage => Some(ui::count(crate::views::triage::pending_count(s))),
        Workspace::Import => crate::views::import::staged_selected_count(s).map(ui::count),
    }
}

/// Persistent 52px top header bar with workspace title, global period switcher,
/// clickable `Cmd+K` omnibox trigger, inspector toggle (`Cmd+E`), and theme toggle (`Cmd+T`).
pub fn header(s: &Beans, p: &Palette, width: f32) -> El {
    let roomy = width >= 1060.0;
    let compact = width < 900.0;
    let ultra_compact = width < 640.0;
    let h_pad = if roomy { 24.0 } else { 16.0 };

    // Left: workspace title with warm copper editorial rule + date window context when roomy
    let mut title_group = row()
        .min_w(0.0)
        .gap(9.0)
        .center_y()
        .child(el().w(3.0).h(15.0).radius(1.5).fill(p.accent))
        .child(
            text(s.workspace.label())
                .role("heading")
                .font(theme::sans(15.0, 600.0).tracking(-0.2))
                .color(p.ink)
                .min_w(0.0)
                .truncate(),
        );

    if roomy {
        let (from, to) = s.window();
        let range_text = if s.period == Period::All {
            format!("All ({from} to {to})")
        } else {
            format!("{from} to {to}")
        };
        if width >= 1180.0 {
            title_group = title_group
                .child(el().w(1.0).h(13.0).fill(p.hairline))
                .child(
                    text(range_text)
                        .font(theme::mono(11.0, 400.0).lh(15.0))
                        .color(p.muted)
                        .nowrap(),
                );
        }
    }

    // Conversion Mode segmented switcher (Market <CCY> | At Cost | Units)
    let conv_ccy = s.active_currency().to_owned();
    let is_market = matches!(s.conversion, ConversionMode::Market(_));
    let is_cost = matches!(s.conversion, ConversionMode::AtCost(_));
    let is_units = matches!(s.conversion, ConversionMode::Units);
    let conv_px = if compact { 6.0 } else { 8.0 };

    let conv_seg = |key: &'static str,
                    label_str: String,
                    tip: String,
                    active: bool| {
        let base = row()
            .key(key)
            .role("radio")
            .checked(active)
            .focusable(true)
            .press_on_return()
            .h(24.0)
            .px(conv_px)
            .center_y()
            .radius(5.0)
            .cursor(Cursor::Pointer)
            .focus_ring(2.0, 1.0, p.blue)
            .label(label_str.clone())
            .help(tip);
        if active {
            base.fill(p.tint)
                .border(1.0, p.accent.alpha(if p.dark { 0.50 } else { 0.42 }))
                .child(
                    text(label_str)
                        .font(theme::sans(11.0, 600.0).lh(14.0))
                        .color(p.accent)
                        .nowrap(),
                )
        } else {
            base.fill(Color::TRANSPARENT)
                .hover_fill(p.hover())
                .press_fill(p.pressed())
                .hover_motion(HOVER, HOVER)
                .press_motion(Curve::Instant, Curve::Instant)
                .child(
                    text(label_str)
                        .font(theme::sans(11.0, 500.0).lh(14.0))
                        .color(p.secondary)
                        .nowrap(),
                )
        }
    };

    let market_label = if compact {
        conv_ccy.clone()
    } else {
        format!("Market {conv_ccy}")
    };
    let market_btn = conv_seg(
        "conv-market",
        market_label,
        "Market valuation (click while active to cycle USD / EUR / GBP / CAD)".to_owned(),
        is_market,
    )
    .on_press_tx(|st: &mut Beans, tx| {
        st.cycle_market_currency();
        tx.instant();
    });

    let cost_ccy = conv_ccy.clone();
    let cost_btn = conv_seg(
        "conv-cost",
        if compact {
            "Cost".to_owned()
        } else {
            "At Cost".to_owned()
        },
        format!("Value positions at historical cost basis ({cost_ccy})"),
        is_cost,
    )
    .on_press_tx(move |st: &mut Beans, tx| {
        st.set_conversion(ConversionMode::AtCost(cost_ccy.clone()));
        tx.instant();
    });

    let units_btn = conv_seg(
        "conv-units",
        "Units".to_owned(),
        "Show raw commodity units without currency conversion".to_owned(),
        is_units,
    )
    .on_press_tx(|st: &mut Beans, tx| {
        st.set_conversion(ConversionMode::Units);
        tx.instant();
    });

    let conversion_pill = row()
        .key("header-conversion")
        .role("radiogroup")
        .label("Valuation Conversion Mode")
        .h(30.0)
        .padding(2.0)
        .gap(1.0)
        .center_y()
        .radius(7.0)
        .fill(p.surface)
        .border(1.0, p.hairline)
        .child(market_btn)
        .child(cost_btn)
        .child(units_btn);

    // Global Time Window segmented switcher
    let mut periods = row()
        .key("header-periods")
        .role("radiogroup")
        .label("Global Time Window")
        .h(30.0)
        .padding(2.0)
        .gap(1.0)
        .center_y()
        .radius(7.0)
        .fill(p.surface)
        .border(1.0, p.hairline);

    let seg_px = if ultra_compact {
        5.0
    } else if compact {
        6.5
    } else {
        9.0
    };
    for period in Period::ALL.iter().copied() {
        let active = s.period == period;
        let seg = row()
            .key(format!("period-{}", period.label()))
            .role("radio")
            .checked(active)
            .focusable(true)
            .press_on_return()
            .h(24.0)
            .px(seg_px)
            .center_y()
            .radius(5.0)
            .cursor(Cursor::Pointer)
            .focus_ring(2.0, 1.0, p.blue)
            .label(format!("Time window {}", period.label()))
            .on_press_tx(move |st: &mut Beans, tx| {
                st.set_period(period);
                tx.instant();
            });

        let seg = if active {
            seg.fill(p.tint)
                .border(1.0, p.accent.alpha(if p.dark { 0.50 } else { 0.42 }))
                .child(
                    text(period.label())
                        .font(theme::sans(11.5, 600.0).lh(14.0))
                        .color(p.accent)
                        .nowrap(),
                )
        } else {
            seg.fill(Color::TRANSPARENT)
                .hover_fill(p.hover())
                .press_fill(p.pressed())
                .hover_motion(HOVER, HOVER)
                .press_motion(Curve::Instant, Curve::Instant)
                .child(
                    text(period.label())
                        .font(theme::sans(11.5, 500.0).lh(14.0))
                        .color(p.secondary)
                        .nowrap(),
                )
        };
        periods = periods.child(seg);
    }

    // Clickable Search anything... (Cmd+K) bar
    let mut search = row()
        .key("header-search")
        .role("button")
        .focusable(true)
        .press_on_return()
        .h(30.0)
        .px(9.0)
        .gap(7.0)
        .center_y()
        .radius(7.0)
        .fill(p.surface)
        .hover_fill(p.surface2)
        .press_fill(p.pressed())
        .hover_motion(HOVER, HOVER)
        .press_motion(Curve::Instant, Curve::Instant)
        .border(1.0, p.edge)
        .cursor(Cursor::Pointer)
        .focus_ring(2.0, 1.0, p.blue)
        .label("Search anything")
        .help(format!("Search all ledger history ({SEARCH_CHORD})"))
        .shortcut_hint(SEARCH_CHORD)
        .has_popup(HasPopup::Dialog)
        .on_press_tx(|st: &mut Beans, tx| st.toggle_palette(tx))
        .child(icon(&icons::SEARCH, 13.5).color(p.muted).a11y_hidden());

    if !ultra_compact {
        let search_w = if width >= 1140.0 {
            196.0
        } else if width >= 900.0 {
            154.0
        } else {
            124.0
        };
        let search_placeholder = if width >= 1020.0 {
            "Search anything..."
        } else {
            "Search..."
        };
        search = search.w(search_w).child(
            text(search_placeholder)
                .font(theme::sans(12.0, 400.0))
                .color(p.muted)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        );
    }
    search = search.child(ui::kbd(p, SEARCH_CHORD).a11y_hidden());

    // Inspector toggle (Cmd+E)
    let inspector_btn = ui::icon_btn(
        p,
        "header-inspector",
        &icons::INSPECTOR,
        &format!("Toggle Inspector ({INSPECTOR_CHORD})"),
        s.inspector_open,
    )
    .shortcut_hint(INSPECTOR_CHORD)
    .on_press_tx(|st: &mut Beans, tx| {
        st.inspector_open = !st.inspector_open;
        tx.instant();
    });

    // Theme toggle (Cmd+T)
    let (theme_icon, theme_tip) = if s.dark {
        (&icons::SUN, "Switch to Archival Paper Light")
    } else {
        (&icons::MOON, "Switch to Espresso Obsidian Dark")
    };
    let theme_btn = ui::icon_btn(
        p,
        "header-theme",
        theme_icon,
        &format!("{theme_tip} ({THEME_CHORD})"),
        false,
    )
    .shortcut_hint(THEME_CHORD)
    .on_press_tx(|st: &mut Beans, tx| {
        st.dark = !st.dark;
        tx.instant();
    });

    row()
        .key("ob-header")
        .w_full()
        .h(HEADER_HEIGHT)
        .px(h_pad)
        .gap(if compact { 8.0 } else { 10.0 })
        .center_y()
        .fill(p.canvas)
        .border_sides([0.0, 0.0, 1.0, 0.0], p.hairline)
        .child(title_group)
        .child(spacer())
        .children((!ultra_compact).then_some(conversion_pill))
        .child(periods)
        .child(search)
        .child(inspector_btn)
        .child(theme_btn)
}
