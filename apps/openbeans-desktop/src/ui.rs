//! Shared UI primitives for OpenBeans on pure `rune` and `rune-kit`.
//!
//! All text helpers enforce tabular lining numerals (`"tnum", "lnum"`) so financial
//! figures, counts, percentages, and dates align vertically across every workspace.

use rune::{
    Color, Cursor, Curve, El, Icon, ScrollSpec, TextEdit, col, el, icon, row, text, text_input,
};
use rune_kit::ScrollBar;

use crate::theme::{self, HOVER, Palette};

/// Regular-weight sans text with tabular lining numerals.
pub fn label(s: impl Into<String>, size: f32, color: Color) -> El {
    text(s.into())
        .font(theme::sans(size, 400.0))
        .color(color)
        .nowrap()
}

/// SemiBold sans text with tabular lining numerals for titles, figures, and active labels.
pub fn strong(s: impl Into<String>, size: f32, color: Color) -> El {
    text(s.into())
        .font(theme::sans(size, 600.0))
        .color(color)
        .nowrap()
}

/// Monospace IBM Plex Mono text with tabular lining numerals for amounts, dates, and code.
pub fn mono(s: impl Into<String>, size: f32, color: Color) -> El {
    text(s.into())
        .font(theme::mono(size, 400.0))
        .color(color)
        .nowrap()
}

/// Tactile button with optional active accent highlight. Attach `.on_press` or `.on_press_tx`.
pub fn button(
    p: &Palette,
    key: impl Into<String>,
    text_label: impl Into<String>,
    active: bool,
) -> El {
    let text_label = text_label.into();
    let base = row()
        .key(key.into())
        .role("button")
        .focusable(true)
        .press_on_return()
        .h(30.0)
        .px(11.0)
        .gap(6.0)
        .center_y()
        .radius(6.0)
        .cursor(Cursor::Pointer)
        .focus_ring(2.0, 1.0, p.blue);

    if active {
        base.fill(p.tint)
            .hover_fill(p.accent.alpha(if p.dark { 0.22 } else { 0.16 }))
            .press_fill(p.accent.alpha(if p.dark { 0.28 } else { 0.22 }))
            .hover_motion(HOVER, HOVER)
            .press_motion(Curve::Instant, Curve::Instant)
            .border(1.0, p.accent.alpha(if p.dark { 0.55 } else { 0.45 }))
            .checked(true)
            .child(
                text(text_label)
                    .font(theme::sans(12.0, 600.0))
                    .color(p.accent)
                    .nowrap(),
            )
    } else {
        let hover = p.surface2.mix(p.ink, if p.dark { 0.05 } else { 0.04 });
        base.fill(p.surface2)
            .hover_fill(hover)
            .press_fill(p.pressed())
            .hover_motion(HOVER, HOVER)
            .press_motion(Curve::Instant, Curve::Instant)
            .border(1.0, p.hairline)
            .child(
                text(text_label)
                    .font(theme::sans(12.0, 500.0))
                    .color(p.ink)
                    .nowrap(),
            )
    }
}

/// Solid warm-accent primary commit button. Attach `.on_press` or `.on_press_tx`.
pub fn primary_button(p: &Palette, key: impl Into<String>, text_label: impl Into<String>) -> El {
    row()
        .key(key.into())
        .role("button")
        .focusable(true)
        .press_on_return()
        .h(30.0)
        .px(12.0)
        .gap(6.0)
        .center_y()
        .radius(6.0)
        .fill(p.accent)
        .hover_fill(p.accent_hover)
        .press_fill(p.accent.mix(p.ink, 0.12))
        .hover_motion(HOVER, HOVER)
        .press_motion(Curve::Instant, Curve::Instant)
        .cursor(Cursor::Pointer)
        .focus_ring(2.0, 1.0, p.blue)
        .child(
            text(text_label.into())
                .font(theme::sans(12.0, 600.0))
                .color(p.on_accent())
                .nowrap(),
        )
}

/// Compact 30x30 icon button with hover/active state and accessible tooltip.
pub fn icon_btn(
    p: &Palette,
    key: impl Into<String>,
    ic: &'static Icon,
    label_text: &str,
    active: bool,
) -> El {
    let base = row()
        .key(key.into())
        .role("button")
        .focusable(true)
        .press_on_return()
        .label(label_text.to_owned())
        .help(label_text.to_owned())
        .size(30.0, 30.0)
        .center()
        .radius(7.0)
        .cursor(Cursor::Pointer)
        .focus_ring(2.0, 1.0, p.blue);

    let styled = if active {
        base.fill(p.tint)
            .hover_fill(p.accent.alpha(if p.dark { 0.22 } else { 0.16 }))
            .press_fill(p.accent.alpha(0.28))
            .border(1.0, p.accent.alpha(0.45))
            .checked(true)
    } else {
        base.fill(p.surface)
            .hover_fill(p.surface2)
            .press_fill(p.pressed())
            .hover_motion(HOVER, HOVER)
            .press_motion(Curve::Instant, Curve::Instant)
            .border(1.0, p.hairline)
    };

    styled.child(
        icon(ic, 15.0)
            .color(if active { p.accent } else { p.secondary })
            .a11y_hidden(),
    )
}

/// Elevated editorial card container (`surface` fill, 1px hairline border, 16px padding, no grow).
pub fn card(p: &Palette) -> El {
    col()
        .w_full()
        .min_w(0.0)
        .padding(16.0)
        .gap(10.0)
        .radius(10.0)
        .fill(p.surface)
        .border(1.0, p.hairline)
}

/// Vertical scroll viewport with styled overlay scroll bar. Can wrap regular content or `El::virtual_rows`.
pub fn scroll(p: &Palette, key: impl Into<String>, body: El) -> El {
    col()
        .key(key.into())
        .grow(1.0)
        .w_full()
        .min_w(0.0)
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(body)
        .scroll_bar_styled(p.scroll_bar())
}

/// Single-line `text_input` ready to chain `.on_edit(...)`, `.on_change(...)`, `.on_submit(...)`, and sizing.
pub fn field(p: &Palette, key: &'static str, edit: &TextEdit, placeholder: &str) -> El {
    text_input(edit, theme::sans(13.0, 400.0).lh(18.0))
        .key(key)
        .single_line()
        .h(32.0)
        .px(10.0)
        .py(6.0)
        .min_w(0.0)
        .radius(6.0)
        .fill(p.surface2)
        .border(1.0, if edit.focused { p.accent } else { p.edge })
        .color(p.ink)
        .placeholder(placeholder.to_owned(), p.muted)
        .caret(p.accent, p.selection())
        .selection_style(p.selection_style())
        .focus_ring(2.0, 1.0, p.blue)
}

/// Formats a non-negative integer with comma thousands separators (e.g. `25333` -> `"25,333"`).
pub fn count(mut n: usize) -> String {
    if n == 0 {
        return "0".to_owned();
    }
    let mut buf = [0u8; 27];
    let mut pos = buf.len();
    let mut group = 0usize;
    while n > 0 {
        if group == 3 {
            pos -= 1;
            buf[pos] = b',';
            group = 0;
        }
        pos -= 1;
        buf[pos] = b'0' + (n % 10) as u8;
        n /= 10;
        group += 1;
    }
    std::str::from_utf8(&buf[pos..])
        .expect("ascii digits")
        .to_owned()
}

/// 6x6 circular status dot.
pub fn dot(color: Color) -> El {
    el().size(6.0, 6.0).radius(3.0).fill(color)
}

/// Compact tabular badge pill.
pub fn badge(text_str: impl Into<String>, fg: Color, bg: Color) -> El {
    row().h(18.0).px(6.0).center_y().radius(4.0).fill(bg).child(
        text(text_str.into())
            .font(theme::sans(10.5, 500.0).lh(14.0))
            .color(fg)
            .nowrap(),
    )
}

/// Tactile keyboard shortcut hint cap (e.g. `Cmd+K`, `Cmd+O`).
pub fn kbd(p: &Palette, hint: impl Into<String>) -> El {
    row()
        .h(19.0)
        .px(5.0)
        .center_y()
        .radius(4.0)
        .fill(p.surface2)
        .border(1.0, p.hairline)
        .child(
            text(hint.into())
                .font(theme::mono(10.0, 400.0).lh(14.0))
                .color(p.muted)
                .nowrap(),
        )
}

/// Horizontal 1px hairline separator.
pub fn divider(p: &Palette) -> El {
    el().w_full().h(1.0).fill(p.hairline)
}

/// Floating toast surface with warm accent left signal bar.
pub fn toast(p: &Palette, message: impl Into<String>) -> El {
    row()
        .w(320.0)
        .px(12.0)
        .py(10.0)
        .gap(10.0)
        .center_y()
        .radius(8.0)
        .fill(p.surface)
        .border(1.0, p.edge)
        .box_shadow(p.shadow_menu())
        .child(el().w(3.0).h(18.0).radius(1.5).fill(p.accent))
        .child(
            text(message.into())
                .font(theme::sans(12.5, 500.0))
                .color(p.ink)
                .grow(1.0)
                .min_w(0.0)
                .wrap(),
        )
}
