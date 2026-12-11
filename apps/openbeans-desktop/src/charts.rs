use std::f32::consts::TAU;
use std::rc::Rc;

use chrono::{Datelike, Days, NaiveDate};
use num_bigint::BigUint;
use openbeans_core::{Amount, Decimal};
use openbeans_store::{
    AccountMonthlyBucket, BalanceSparklinePoint, CashflowPoint, ExpenseRow, NetWorthPoint,
    SankeyData, TreemapNode,
};
use rune::{
    Color, Cursor, El, FillRule, LineCap, Path, Shape, ShapeGradient, canvas, col, el, row, spacer,
};

use crate::state::Beans;
use crate::theme::Palette;
use crate::ui;

const MINUS: char = '\u{2212}';
const SEP: &str = " \u{00b7} ";
const MONTHS_SHORT: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

// -----------------------------------------------------------------------------
// Exact-Decimal formatting & chart numeric helpers
// -----------------------------------------------------------------------------

/// Formats an exact `Decimal` with thousands grouping and a true Unicode minus sign.
pub fn fmt_decimal(value: Decimal, min_decimals: u8) -> String {
    let raw = value.format_display(min_decimals);
    if let Some(rest) = raw.strip_prefix('-') {
        format!("{MINUS}{rest}")
    } else {
        raw
    }
}

/// Formats a posting or statement amount without rounding away recorded precision.
pub(crate) fn fmt_exact_amount(amount: &Amount) -> String {
    let min_decimals = if is_fiat(&amount.commodity) { 2 } else { 0 };
    let mut text = fmt_decimal(amount.number, min_decimals);
    text.reserve(1 + amount.commodity.len());
    text.push(' ');
    text.push_str(&amount.commodity);
    text
}

/// Displays a cash amount at two decimal places, rounding midpoint ties away from zero.
pub fn fmt_fiat(value: Decimal) -> String {
    fmt_decimal(rounded_fiat(value), 2)
}

/// Displays cash at two decimals and leaves other commodity quantities exact.
pub fn fmt_money_value(value: Decimal, commodity: &str) -> String {
    if is_fiat(commodity) {
        fmt_fiat(value)
    } else {
        fmt_decimal(value, 0)
    }
}

/// Formats a numeric delta, retaining its direction even when it rounds to zero.
pub fn fmt_money_value_signed(value: Decimal, commodity: &str) -> String {
    let mut figure = fmt_money_value(value, commodity);
    if value > Decimal::ZERO {
        figure.insert(0, '+');
    } else if value < Decimal::ZERO && !figure.starts_with(MINUS) {
        figure.insert(0, MINUS);
    }
    figure
}

pub(crate) fn is_fiat(commodity: &str) -> bool {
    // Fiat codes also include historical currencies that can still appear in ledgers.
    // Exclude ISO codes for precious metals, funds and accounting units.
    const FIAT_CODES: &[&str] = &[
        "AED", "AFN", "ALL", "AMD", "ANG", "AOA", "ARS", "ATS", "AUD", "AWG", "AZM", "AZN", "BAM",
        "BBD", "BDT", "BEF", "BGN", "BHD", "BIF", "BMD", "BND", "BOB", "BRL", "BSD", "BTN", "BWP",
        "BYN", "BYR", "BZD", "CAD", "CDF", "CHF", "CLP", "CNY", "COP", "CRC", "CUC", "CUP", "CVE",
        "CYP", "CZK", "DEM", "DJF", "DKK", "DOP", "DZD", "EEK", "EGP", "ERN", "ESP", "ETB", "EUR",
        "FIM", "FJD", "FKP", "FRF", "GBP", "GEL", "GHC", "GHS", "GIP", "GMD", "GNF", "GRD", "GTQ",
        "GYD", "HKD", "HNL", "HRK", "HTG", "HUF", "IDR", "IEP", "ILS", "INR", "IQD", "IRR", "ISK",
        "ITL", "JMD", "JOD", "JPY", "KES", "KGS", "KHR", "KMF", "KPW", "KRW", "KWD", "KYD", "KZT",
        "LAK", "LBP", "LKR", "LRD", "LSL", "LTL", "LUF", "LVL", "LYD", "MAD", "MDL", "MGA", "MKD",
        "MMK", "MNT", "MOP", "MRO", "MRU", "MTL", "MUR", "MVR", "MWK", "MXN", "MYR", "MZN", "NAD",
        "NGN", "NIO", "NLG", "NOK", "NPR", "NZD", "OMR", "PAB", "PEN", "PGK", "PHP", "PKR", "PLN",
        "PTE", "PYG", "QAR", "ROL", "RON", "RSD", "RUB", "RWF", "SAR", "SBD", "SCR", "SDG", "SEK",
        "SGD", "SHP", "SIT", "SKK", "SLE", "SLL", "SOS", "SRD", "SSP", "STD", "STN", "SVC", "SYP",
        "SZL", "THB", "TJS", "TMM", "TMT", "TND", "TOP", "TRL", "TRY", "TTD", "TWD", "TZS", "UAH",
        "UGX", "USD", "UYU", "UZS", "VED", "VEF", "VES", "VND", "VUV", "WST", "XAF", "XCD", "XCG",
        "XOF", "XPF", "YER", "ZAR", "ZMK", "ZMW", "ZWD", "ZWG", "ZWL",
    ];
    FIAT_CODES.binary_search(&commodity).is_ok()
}

fn rounded_fiat(value: Decimal) -> Decimal {
    if value.scale() <= 2 {
        return value;
    }
    // Divide before rounding; scaling whole values to cents would overflow at the extremes.
    let divisor = 10_i128.pow(u32::from(value.scale() - 2));
    let mantissa = value.mantissa();
    let mut cents = mantissa / divisor;
    if (mantissa % divisor).abs() >= divisor / 2 {
        cents += mantissa.signum();
    }
    Decimal::new(cents, 2).expect("cent-scale rounding fits Decimal")
}

/// Formats a reporting-currency amount (`USD 12,450.00` or `−USD 12,450.00`).
pub fn fmt_money(value: Decimal, currency: &str) -> String {
    reporting_money(value, currency, false)
}

/// Formats a signed reporting-currency delta (`+USD 12,450.00`, `−USD 420.50`, `USD 0.00`).
pub fn fmt_money_signed(value: Decimal, currency: &str) -> String {
    reporting_money(value, currency, true)
}

fn reporting_money(value: Decimal, currency: &str, show_plus: bool) -> String {
    if is_fiat(currency) {
        money(rounded_fiat(value), currency, 2, show_plus)
    } else {
        money(value, currency, 0, show_plus)
    }
}

fn money(value: Decimal, currency: &str, min_decimals: u8, show_plus: bool) -> String {
    let number = value.format_display(min_decimals);
    if let Some(digits) = number.strip_prefix('-') {
        format!("{MINUS}{currency} {digits}")
    } else if show_plus && !value.is_zero() {
        format!("+{currency} {number}")
    } else {
        format!("{currency} {number}")
    }
}

/// Formats an exact unit price preserving up to full source precision (minimum 2 decimals).
pub fn fmt_price(value: Decimal, quote: &str) -> String {
    let num = fmt_decimal(value, 2);
    format!("{num} {quote}")
}

pub fn fmt_pct_ratio(numerator: Decimal, denominator: Decimal) -> Option<String> {
    fmt_percent(numerator, denominator, 1)
}

pub fn fmt_percent(numerator: Decimal, denominator: Decimal, places: u8) -> Option<String> {
    percent(
        numerator,
        denominator,
        places,
        (numerator < Decimal::ZERO) != (denominator < Decimal::ZERO),
        false,
    )
}

pub fn fmt_signed_pct_delta(delta: Decimal, base: Decimal) -> Option<String> {
    percent(delta, base, 1, delta < Decimal::ZERO, true)
}

fn percent(n: Decimal, d: Decimal, places: u8, negative: bool, signed: bool) -> Option<String> {
    if d.is_zero() {
        return None;
    }
    // Round display percentages with an integer quotient and never convert amounts to floats.
    let ten = BigUint::from(10u8);
    let numerator = BigUint::from(n.mantissa().unsigned_abs())
        * ten.pow(u32::from(d.scale()) + 2 + u32::from(places));
    let denominator = BigUint::from(d.mantissa().unsigned_abs()) * ten.pow(u32::from(n.scale()));
    let rounded = (numerator + &denominator / 2u8) / denominator;
    let sign = if rounded.bits() == 0 {
        ""
    } else if negative {
        "−"
    } else if signed {
        "+"
    } else {
        ""
    };
    let digits = rounded.to_string();
    let places = usize::from(places);
    let split = digits.len().saturating_sub(places);
    let integer = if split == 0 { "0" } else { &digits[..split] };
    if places == 0 {
        Some(format!("{sign}{integer}%"))
    } else {
        let fractional = &digits[split..];
        Some(format!("{sign}{integer}.{fractional:0>places$}%"))
    }
}

/// Compact axis tick formatting for Y-axis gridline coordinates (`1.2M`, `250k`, `850`).
fn fmt_axis_compact(v: f64, step: f64) -> String {
    let abs = v.abs();
    let (divisor, unit) = if abs >= 1_000_000_000.0 {
        (1_000_000_000.0, "B")
    } else if abs >= 1_000_000.0 {
        (1_000_000.0, "M")
    } else if abs >= 1_000.0 {
        (1_000.0, "k")
    } else {
        (1.0, "")
    };
    let precision = (-(step.abs() / divisor).log10().floor()).clamp(0.0, 8.0) as usize;
    let digits = format!("{:.precision$}", abs / divisor);
    let digits = if precision == 0 {
        &digits
    } else {
        digits.trim_end_matches('0').trim_end_matches('.')
    };
    let sign = if v < 0.0 { "−" } else { "" };
    format!("{sign}{digits}{unit}")
}

fn fmt_month_short(date: NaiveDate, multi_year: bool) -> String {
    let m = MONTHS_SHORT[(date.month().saturating_sub(1) as usize).min(11)];
    if multi_year {
        format!("{m} '{:02}", date.year().rem_euclid(100))
    } else {
        format!("{m} {}", date.year())
    }
}

fn fmt_month_full(date: NaiveDate) -> String {
    let m = MONTHS_SHORT[(date.month().saturating_sub(1) as usize).min(11)];
    format!("{m} {}", date.year())
}

fn fmt_date_tick(date: NaiveDate, multi_year: bool) -> String {
    if multi_year {
        fmt_month_short(date, true)
    } else {
        let m = MONTHS_SHORT[(date.month().saturating_sub(1) as usize).min(11)];
        format!("{m} {:02}", date.day())
    }
}

fn safe_width(width: f32) -> f32 {
    if width.is_finite() {
        width.clamp(220.0, 2400.0)
    } else {
        480.0
    }
}

// -----------------------------------------------------------------------------
// Nice axis scaling & vector path builders
// -----------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct AxisScale {
    lo: f64,
    hi: f64,
    ticks: Vec<f64>,
}

impl AxisScale {
    fn from_bounds(
        mut min_v: f64,
        mut max_v: f64,
        include_zero: bool,
        target_ticks: usize,
    ) -> Self {
        if !min_v.is_finite() {
            min_v = 0.0;
        }
        if !max_v.is_finite() {
            max_v = 0.0;
        }
        if min_v > max_v {
            std::mem::swap(&mut min_v, &mut max_v);
        }
        if include_zero {
            min_v = min_v.min(0.0);
            max_v = max_v.max(0.0);
        }
        let span = max_v - min_v;
        if span <= 1e-9 {
            let pad = if min_v.abs() > 1e-6 {
                min_v.abs() * 0.12
            } else {
                1.0
            };
            min_v = if include_zero && min_v >= 0.0 {
                0.0
            } else {
                min_v - pad
            };
            max_v += pad;
        } else {
            let pad = span * 0.08;
            if !(include_zero && min_v >= 0.0) {
                min_v -= pad;
            }
            if !(include_zero && max_v <= 0.0) {
                max_v += pad;
            }
        }

        let steps = target_ticks.clamp(2, 6);
        let step = nice_step((max_v - min_v) / steps as f64);
        let lo = (min_v / step).floor() * step;
        let hi = (max_v / step).ceil() * step;
        let hi = if hi <= lo { lo + step } else { hi };

        let mut ticks = Vec::new();
        let mut cur = lo;
        for _ in 0..10 {
            let snapped = if cur.abs() < step * 1e-6 { 0.0 } else { cur };
            ticks.push(snapped);
            if cur >= hi - step * 1e-4 {
                break;
            }
            cur += step;
        }
        if ticks.len() < 2 {
            ticks = vec![lo, hi];
        }
        Self { lo, hi, ticks }
    }

    fn frac(&self, v: f64) -> f32 {
        let span = self.hi - self.lo;
        if !v.is_finite() || span <= 0.0 {
            return 0.0;
        }
        ((v - self.lo) / span).clamp(0.0, 1.0) as f32
    }

    fn y_for(&self, v: f64, plot_h: f32, pad_top: f32, pad_bot: f32) -> f32 {
        let inner_h = (plot_h - pad_top - pad_bot).max(1.0);
        pad_top + (1.0 - self.frac(v)) * inner_h
    }
}

fn nice_step(raw: f64) -> f64 {
    if !raw.is_finite() || raw <= 0.0 {
        return 1.0;
    }
    let exp = raw.log10().floor();
    let pow = 10f64.powf(exp);
    let frac = raw / pow;
    let nice = if frac <= 1.0 {
        1.0
    } else if frac <= 2.0 {
        2.0
    } else if frac <= 2.5 {
        2.5
    } else if frac <= 5.0 {
        5.0
    } else {
        10.0
    };
    nice * pow
}

/// Computes indices to keep when skimming dense series, always retaining first, last, and
/// per-bucket min/max extrema so peaks and troughs are never flattened on All Time views.
fn skim_indices(values: &[f64], max_points: usize) -> Vec<usize> {
    let n = values.len();
    if n <= max_points || max_points < 4 {
        return (0..n).collect();
    }
    let interior_slots = max_points - 2;
    let buckets = (interior_slots / 2).max(1);
    let mut picked = Vec::with_capacity(max_points);
    picked.push(0);

    let span = n - 2;
    for b in 0..buckets {
        let start = 1 + (b * span) / buckets;
        let end = 1 + ((b + 1) * span) / buckets;
        if start >= end {
            continue;
        }
        let mut min_i = start;
        let mut max_i = start;
        let mut min_v = values[start];
        let mut max_v = values[start];
        for (idx, &val) in values.iter().enumerate().take(end).skip(start + 1) {
            if val < min_v {
                min_v = val;
                min_i = idx;
            }
            if val > max_v {
                max_v = val;
                max_i = idx;
            }
        }
        if min_i < max_i {
            picked.push(min_i);
            picked.push(max_i);
        } else if max_i < min_i {
            picked.push(max_i);
            picked.push(min_i);
        } else {
            picked.push(min_i);
        }
    }
    picked.push(n - 1);
    picked.sort_unstable();
    picked.dedup();
    picked
}

/// Computes Fritsch-Carlson monotone Hermite tangents for strictly increasing x points.
fn monotone_tangents(pts: &[[f32; 2]]) -> Vec<f32> {
    let n = pts.len();
    if n < 2 {
        return vec![0.0; n];
    }
    let mut d = vec![0.0f32; n - 1];
    for i in 0..(n - 1) {
        let dx = (pts[i + 1][0] - pts[i][0]).max(1e-4);
        d[i] = (pts[i + 1][1] - pts[i][1]) / dx;
    }
    let mut m = vec![0.0f32; n];
    m[0] = d[0];
    m[n - 1] = d[n - 2];
    for i in 1..(n - 1) {
        m[i] = if d[i - 1] * d[i] <= 0.0 {
            0.0
        } else {
            0.5 * (d[i - 1] + d[i])
        };
    }
    for i in 0..(n - 1) {
        if d[i].abs() < 1e-6 {
            m[i] = 0.0;
            m[i + 1] = 0.0;
        } else {
            let a = m[i] / d[i];
            let b = m[i + 1] / d[i];
            let r2 = a * a + b * b;
            if r2 > 9.0 {
                let tau = 3.0 / r2.sqrt();
                m[i] = tau * a * d[i];
                m[i + 1] = tau * b * d[i];
            }
        }
    }
    m
}

fn trace_monotone(mut path: Path, pts: &[[f32; 2]]) -> Path {
    if pts.len() < 2 {
        return path;
    }
    if pts.len() == 2 {
        return path.line_to(pts[1]);
    }
    let m = monotone_tangents(pts);
    for i in 0..(pts.len() - 1) {
        let dx = pts[i + 1][0] - pts[i][0];
        let c1 = [pts[i][0] + dx / 3.0, pts[i][1] + m[i] * dx / 3.0];
        let c2 = [
            pts[i + 1][0] - dx / 3.0,
            pts[i + 1][1] - m[i + 1] * dx / 3.0,
        ];
        path = path.cubic_to(c1, c2, pts[i + 1]);
    }
    path
}

/// Builds a Fritsch-Carlson monotone cubic Bezier `Path` through `pts` (strictly increasing x),
/// preventing spline overshoot on financial time series.
fn monotone_curve_path(pts: &[[f32; 2]]) -> Path {
    let Some(&first) = pts.first() else {
        return Path::new();
    };
    trace_monotone(Path::new().move_to(first), pts)
}

fn monotone_area_path(pts: &[[f32; 2]], baseline_y: f32) -> Path {
    if pts.len() < 2 {
        return Path::new();
    }
    let first = pts[0];
    let last = pts[pts.len() - 1];
    let path = Path::new().move_to([first[0], baseline_y]).line_to(first);
    trace_monotone(path, pts)
        .line_to([last[0], baseline_y])
        .close()
}

fn circle_path(cx: f32, cy: f32, r: f32, steps: usize) -> Path {
    let steps = steps.max(12);
    let pts: Vec<[f32; 2]> = (0..steps)
        .map(|i| {
            let a = (i as f32) * TAU / (steps as f32);
            [cx + a.cos() * r, cy + a.sin() * r]
        })
        .collect();
    Path::new().polygon(pts)
}

fn diamond_path(cx: f32, cy: f32, r: f32) -> Path {
    Path::new().polygon([[cx, cy - r], [cx + r, cy], [cx, cy + r], [cx - r, cy]])
}

fn draw_active_marker(shape: Shape, cx: f32, cy: f32, color: Color, inner: Color) -> Shape {
    shape
        .fill_path(&circle_path(cx, cy, 8.0, 20), color.alpha(0.20))
        .fill_path(&circle_path(cx, cy, 4.3, 18), color)
        .fill_path(&circle_path(cx, cy, 2.0, 14), inner)
}

fn y_axis_column(
    key: &str,
    scale: &AxisScale,
    y_axis_w: f32,
    plot_h: f32,
    pad_top: f32,
    pad_bot: f32,
    p: &Palette,
) -> El {
    let mut y_col = el()
        .key(format!("{key}-yaxis"))
        .w(y_axis_w)
        .h(plot_h)
        .a11y_hidden();
    let step = scale
        .ticks
        .get(1)
        .zip(scale.ticks.first())
        .map_or(1.0, |(a, b)| a - b);
    for (ti, &tick) in scale.ticks.iter().enumerate() {
        let y = (scale.y_for(tick, plot_h, pad_top, pad_bot) - 7.5)
            .clamp(0.0, (plot_h - 15.0).max(0.0));
        y_col = y_col.child(
            row()
                .key(format!("{key}-ytick-{ti}"))
                .absolute(0.0, y)
                .w(y_axis_w - 8.0)
                .h(15.0)
                .justify_end()
                .center_y()
                .child(ui::mono(fmt_axis_compact(tick, step), 10.5, p.secondary).nowrap()),
        );
    }
    y_col
}

fn x_axis_row(key: &str, labels: &[(f32, String)], y_axis_w: f32, plot_w: f32, p: &Palette) -> El {
    let mut axis = el()
        .key(format!("{key}-xaxis"))
        .w(plot_w)
        .h(18.0)
        .a11y_hidden();
    let label_w = 54.0f32;
    for (i, (cx, text_lbl)) in labels.iter().enumerate() {
        let left = (cx - label_w * 0.5).clamp(0.0, (plot_w - label_w).max(0.0));
        let mut cell = row()
            .key(format!("{key}-xtick-{i}"))
            .absolute(left, 2.0)
            .w(label_w)
            .h(16.0)
            .center_y();
        if i == 0 && *cx < label_w * 0.5 {
            cell = cell.justify_start();
        } else if i + 1 == labels.len() && *cx > plot_w - label_w * 0.5 {
            cell = cell.justify_end();
        } else {
            cell = cell.justify_center();
        }
        axis = axis.child(cell.child(ui::mono(text_lbl.clone(), 10.5, p.secondary).nowrap()));
    }
    row().w_full().child(el().w(y_axis_w).h(18.0)).child(axis)
}

fn floating_tooltip(p: &Palette, left: f32, top: f32, width: f32, content: El) -> El {
    col()
        .absolute(left, top)
        .w(width)
        .px(10.0)
        .py(8.0)
        .gap(4.0)
        .fill(p.surface2)
        .border(1.0, p.edge)
        .radius(8.0)
        .shadow(4.0, 12.0, Color::BLACK.alpha(0.28))
        .child(content)
}

fn empty_chart(p: &Palette, height: f32, message: &str) -> El {
    col()
        .w_full()
        .h(height)
        .center()
        .fill(p.surface2.alpha(0.35))
        .border(1.0, p.hairline)
        .radius(8.0)
        .child(ui::label(message, 12.5, p.muted))
}

fn swatch_dot(color: Color) -> El {
    el().size(7.0, 7.0).radius(4.0).fill(color).a11y_hidden()
}

fn swatch_pill(color: Color) -> El {
    el().size(10.0, 3.0).radius(1.5).fill(color).a11y_hidden()
}

// -----------------------------------------------------------------------------
// 1. Net Worth Trajectory Area / Line Chart
// -----------------------------------------------------------------------------

/// Renders the interactive Net Worth trajectory area/line GPU chart.
/// Uses exact `Decimal` values for readouts and tooltips, float geometry for vector paths,
/// and extrema-preserving skimming for dense All Time series.
pub fn net_worth_chart(
    points: &[NetWorthPoint],
    currency: &str,
    p: &Palette,
    width: f32,
    hovered: Option<usize>,
    on_hover: impl Fn(&mut Beans, Option<usize>) + 'static,
) -> El {
    let total_w = safe_width(width);
    let plot_h = 182.0f32;
    let pad_top = 12.0f32;
    let pad_bot = 10.0f32;

    if points.is_empty() {
        return empty_chart(p, plot_h + 44.0, "No balance history in this period");
    }

    let y_axis_w = if total_w < 360.0 { 46.0 } else { 54.0 };
    let plot_w = (total_w - y_axis_w).max(160.0);

    let raw_vals: Vec<f64> = points.iter().map(|pt| pt.net_worth.to_f64()).collect();
    let max_bands = ((plot_w / 8.0).floor() as usize).clamp(24, 72);
    let indices = skim_indices(&raw_vals, max_bands);
    let skimmed = indices.len() < points.len();

    let (min_v, max_v) = raw_vals
        .iter()
        .copied()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| {
            (lo.min(v), hi.max(v))
        });
    let include_zero = min_v >= 0.0 && min_v < max_v * 0.28;
    let scale = AxisScale::from_bounds(min_v, max_v, include_zero, 4);

    let n = indices.len();
    let x_for = |k: usize| -> f32 {
        if n <= 1 {
            plot_w * 0.5
        } else {
            let inset = 6.0;
            let usable = (plot_w - inset * 2.0).max(1.0);
            inset + (k as f32 / (n - 1) as f32) * usable
        }
    };

    let coords: Vec<[f32; 2]> = indices
        .iter()
        .enumerate()
        .map(|(k, &orig)| {
            [
                x_for(k),
                scale.y_for(raw_vals[orig], plot_h, pad_top, pad_bot),
            ]
        })
        .collect();

    let valid_hover = hovered.filter(|&i| i < points.len());
    let active_k = valid_hover.and_then(|orig| {
        indices.iter().position(|&idx| idx == orig).or_else(|| {
            indices
                .iter()
                .enumerate()
                .min_by_key(|(_, idx)| idx.abs_diff(orig))
                .map(|(k, _)| k)
        })
    });

    // Readout strip above plot (always exact Decimal!)
    let last_pt = &points[points.len() - 1];
    let readout = if let Some(orig) = valid_hover {
        let pt = &points[orig];
        row()
            .w_full()
            .gap(10.0)
            .center_y()
            .flex_wrap()
            .child(
                el().px(6.0)
                    .py(2.0)
                    .radius(4.0)
                    .fill(p.tint)
                    .child(ui::mono(pt.date.to_string(), 11.0, p.accent).nowrap()),
            )
            .child(ui::mono(fmt_money(pt.net_worth, currency), 12.5, p.ink).nowrap())
            .child(
                ui::label(
                    format!(
                        "Assets {}{SEP}Debt {}",
                        fmt_money(pt.assets, currency),
                        fmt_money(pt.liabilities, currency),
                    ),
                    11.0,
                    p.secondary,
                )
                .nowrap(),
            )
            .children(
                (pt.unpriced_commodities > 0).then(|| unpriced_chip(p, pt.unpriced_commodities)),
            )
    } else {
        let mut strip = row()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(swatch_pill(p.accent))
            .child(ui::mono(fmt_money(last_pt.net_worth, currency), 12.5, p.ink).nowrap())
            .children(
                (last_pt.unpriced_commodities > 0)
                    .then(|| unpriced_chip(p, last_pt.unpriced_commodities)),
            )
            .child(spacer());
        if skimmed {
            strip = strip.child(ui::mono(format!("{} mo", points.len()), 10.5, p.muted).nowrap());
        } else {
            strip = strip.child(ui::label("Hover to scrub", 11.0, p.muted).nowrap());
        }
        strip
    };

    // Build GPU vector Shape
    let mut shape = Shape::new();
    for &tick in &scale.ticks {
        let y = scale.y_for(tick, plot_h, pad_top, pad_bot);
        let col = if tick == 0.0 && scale.lo < 0.0 {
            p.edge
        } else {
            p.hairline
        };
        shape = shape.rect([0.0, (y - 0.5).max(0.0), plot_w, 1.0], col);
    }

    let baseline_y = if scale.lo <= 0.0 && scale.hi >= 0.0 {
        scale.y_for(0.0, plot_h, pad_top, pad_bot)
    } else {
        plot_h - pad_bot
    };

    if coords.len() >= 2 {
        let area = monotone_area_path(&coords, baseline_y);
        let min_y = coords.iter().map(|pt| pt[1]).fold(plot_h, f32::min);
        let grad = ShapeGradient::linear(
            [0.0, min_y],
            [0.0, baseline_y],
            [
                (0.0, p.accent.alpha(0.24)),
                (0.65, p.accent.alpha(0.06)),
                (1.0, p.accent.alpha(0.0)),
            ],
        );
        shape = shape.fill_path_gradient_with(&area, FillRule::NonZero, grad);

        let curve = monotone_curve_path(&coords);
        shape = shape.stroke_path(&curve, 2.2, LineCap::Round, p.accent);
    } else if let Some(&pt) = coords.first() {
        shape = shape.rect([0.0, pt[1] - 0.5, plot_w, 1.0], p.accent.alpha(0.55));
        shape = draw_active_marker(shape, pt[0], pt[1], p.accent, p.surface);
    }

    if let Some(k) = active_k {
        let pt = coords[k];
        shape = shape.rect([pt[0] - 0.5, 0.0, 1.0, plot_h], p.edge);
        shape = draw_active_marker(shape, pt[0], pt[1], p.accent, p.surface);
    } else if let Some(&last_xy) = coords.last() {
        shape = shape
            .fill_path(&circle_path(last_xy[0], last_xy[1], 3.5, 16), p.accent)
            .fill_path(&circle_path(last_xy[0], last_xy[1], 1.6, 12), p.surface);
    }

    shape = shape.view_box(plot_w, plot_h);

    let mut plot_box = el().key("nw-plot").size(plot_w, plot_h).child(
        canvas(shape)
            .key("nw-canvas")
            .absolute(0.0, 0.0)
            .size(plot_w, plot_h),
    );

    // Floating tooltip placed BEFORE transparent hit bands so pointer never loses band hover
    if let (Some(orig), Some(k)) = (valid_hover, active_k) {
        let pt = &points[orig];
        let xy = coords[k];
        let tip_w = 186.0f32.min((plot_w - 8.0).max(130.0));
        let tip_x = if xy[0] + 12.0 + tip_w <= plot_w - 4.0 {
            xy[0] + 12.0
        } else {
            (xy[0] - 12.0 - tip_w).max(4.0)
        };
        let tip_y = (xy[1] - 32.0).clamp(6.0, (plot_h - 86.0).max(6.0));
        let tip_body = col()
            .gap(3.0)
            .child(ui::strong(pt.date.to_string(), 11.0, p.accent).nowrap())
            .child(ui::mono(fmt_money(pt.net_worth, currency), 12.0, p.ink).nowrap())
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .gap(6.0)
                    .child(ui::label("Assets", 10.5, p.muted).nowrap())
                    .child(ui::mono(fmt_money(pt.assets, currency), 10.5, p.secondary).nowrap()),
            )
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .gap(6.0)
                    .child(ui::label("Liabilities", 10.5, p.muted).nowrap())
                    .child(
                        ui::mono(fmt_money(pt.liabilities, currency), 10.5, p.secondary).nowrap(),
                    ),
            )
            .children(
                (pt.unpriced_commodities > 0).then(|| unpriced_chip(p, pt.unpriced_commodities)),
            );
        plot_box = plot_box.child(floating_tooltip(p, tip_x, tip_y, tip_w, tip_body));
    }

    // Interactive transparent hit bands
    let cb = Rc::new(on_hover);
    let band_w = plot_w / (n.max(1) as f32);
    let mut bands = row()
        .key("nw-bands")
        .absolute(0.0, 0.0)
        .size(plot_w, plot_h);
    for (k, &orig) in indices.iter().enumerate() {
        let f = cb.clone();
        let pt = &points[orig];
        bands = bands.child(
            el().key(format!("nw-b-{k}"))
                .w(band_w)
                .h_full()
                .cursor(Cursor::Pointer)
                .label(format!(
                    "{}: {}",
                    fmt_month_full(pt.date),
                    fmt_money(pt.net_worth, currency)
                ))
                .on_hover(move |s: &mut Beans| f(s, Some(orig))),
        );
    }
    let leave = cb.clone();
    plot_box = plot_box
        .child(bands)
        .on_hover_change(move |s: &mut Beans, inside, _| {
            if !inside {
                leave(s, None);
            }
        });

    // X-axis labels
    let multi_year = points[0].date.year() != last_pt.date.year();
    let max_x = ((plot_w / 76.0).floor() as usize).clamp(3, 7);
    let x_ticks = pick_x_labels(n, max_x, |k| {
        (
            x_for(k),
            fmt_month_short(points[indices[k]].date, multi_year),
        )
    });

    col()
        .w_full()
        .gap(8.0)
        .child(readout)
        .child(
            row()
                .w_full()
                .child(y_axis_column(
                    "nw", &scale, y_axis_w, plot_h, pad_top, pad_bot, p,
                ))
                .child(plot_box),
        )
        .child(x_axis_row("nw", &x_ticks, y_axis_w, plot_w, p))
}

fn unpriced_chip(p: &Palette, count: usize) -> El {
    ui::badge(format!("{count} unpriced"), p.amber, p.amber.alpha(0.13))
}

// -----------------------------------------------------------------------------
// 2. Monthly Income vs. Expenses Grouped Bar Chart (Click -> Journal Month)
// -----------------------------------------------------------------------------

/// Renders the interactive Monthly Income vs. Expenses grouped bar chart with a subtle net
/// savings indicator. Clicking any month column drills directly into the Journal workspace
/// filtered to that exact month via `Beans::journal_month`.
pub fn cashflow_chart(
    points: &[CashflowPoint],
    currency: &str,
    p: &Palette,
    width: f32,
    requested_page: usize,
    hovered: Option<usize>,
    on_hover: impl Fn(&mut Beans, Option<usize>) + 'static,
) -> El {
    let total_w = safe_width(width);
    let plot_h = 182.0f32;
    let pad_top = 12.0f32;
    let pad_bot = 10.0f32;

    if points.is_empty() {
        return empty_chart(p, plot_h + 44.0, "No cashflow activity in this period");
    }

    let y_axis_w = if total_w < 360.0 { 46.0 } else { 54.0 };
    let plot_w = (total_w - y_axis_w).max(160.0);

    // A page keeps each hit target one true month without hiding older periods.
    let max_bars = ((plot_w / 15.0).floor() as usize).clamp(12, 36);
    let pages = points.len().div_ceil(max_bars);
    let page = requested_page.min(pages - 1);
    let end_idx = points.len() - page * max_bars;
    let start_idx = end_idx.saturating_sub(max_bars);
    let visible = &points[start_idx..end_idx];
    let n = visible.len();

    let (min_v, max_v) = visible.iter().fold((0.0f64, 0.0f64), |(lo, hi), pt| {
        let inc = pt.income.to_f64();
        let exp = pt.expenses.to_f64();
        let net = pt.net.to_f64();
        (lo.min(inc).min(exp).min(net), hi.max(inc).max(exp).max(net))
    });
    let scale = AxisScale::from_bounds(min_v, max_v, true, 4);
    let zero_y = scale.y_for(0.0, plot_h, pad_top, pad_bot);

    let valid_hover = hovered.filter(|&i| (start_idx..end_idx).contains(&i));
    let active_k = valid_hover.map(|orig| orig - start_idx);

    // Readout / legend strip
    let readout = if let Some(orig) = valid_hover {
        let pt = &points[orig];
        let net_col = if pt.net < Decimal::ZERO {
            p.red
        } else if pt.net > Decimal::ZERO {
            p.green
        } else {
            p.secondary
        };
        row()
            .w_full()
            .gap(10.0)
            .center_y()
            .flex_wrap()
            .child(
                el().px(6.0)
                    .py(2.0)
                    .radius(4.0)
                    .fill(p.tint)
                    .child(ui::mono(fmt_month_full(pt.date), 11.0, p.accent).nowrap()),
            )
            .child(
                row()
                    .gap(4.0)
                    .center_y()
                    .child(swatch_dot(p.green))
                    .child(ui::mono(fmt_money(pt.income, currency), 11.5, p.ink).nowrap()),
            )
            .child(
                row()
                    .gap(4.0)
                    .center_y()
                    .child(swatch_dot(p.red))
                    .child(ui::mono(fmt_money(pt.expenses, currency), 11.5, p.ink).nowrap()),
            )
            .child(
                ui::mono(
                    format!("Net {}", fmt_money_signed(pt.net, currency)),
                    11.5,
                    net_col,
                )
                .nowrap(),
            )
    } else {
        row()
            .w_full()
            .gap(10.0)
            .center_y()
            .child(
                row()
                    .gap(5.0)
                    .center_y()
                    .child(swatch_dot(p.green))
                    .child(ui::label("Income", 11.0, p.secondary).nowrap()),
            )
            .child(
                row()
                    .gap(5.0)
                    .center_y()
                    .child(swatch_dot(p.red))
                    .child(ui::label("Expenses", 11.0, p.secondary).nowrap()),
            )
            .child(
                row()
                    .gap(5.0)
                    .center_y()
                    .child(swatch_pill(p.accent))
                    .child(ui::label("Net", 11.0, p.secondary).nowrap()),
            )
            .child(spacer())
            .child(ui::label("Click month to drill down", 11.0, p.muted).nowrap())
    };

    // Build GPU vector Shape
    let mut shape = Shape::new();
    for &tick in &scale.ticks {
        let y = scale.y_for(tick, plot_h, pad_top, pad_bot);
        let col = if tick == 0.0 { p.edge } else { p.hairline };
        shape = shape.rect([0.0, (y - 0.5).max(0.0), plot_w, 1.0], col);
    }

    let slot_w = plot_w / (n.max(1) as f32);
    let inner_gap = if slot_w >= 26.0 { 3.0 } else { 1.5 };
    let group_pad = (slot_w * 0.14).clamp(1.5, 8.0);
    let pair_w = (slot_w - group_pad * 2.0).max(4.0);
    let bar_w = ((pair_w - inner_gap) * 0.5).clamp(2.0, 22.0);
    let actual_pair_w = bar_w * 2.0 + inner_gap;

    let mut net_pts: Vec<[f32; 2]> = Vec::with_capacity(n);

    for (k, pt) in visible.iter().enumerate() {
        let slot_x = k as f32 * slot_w;
        let cx = slot_x + slot_w * 0.5;
        let is_hovered = active_k == Some(k);
        let dim = active_k.is_some() && !is_hovered;

        if is_hovered {
            shape = shape.rounded_rect(
                [slot_x + 1.0, 2.0, (slot_w - 2.0).max(2.0), plot_h - 4.0],
                4.0,
                p.surface2.alpha(0.75),
            );
        }

        let left_x = cx - actual_pair_w * 0.5;
        let inc_v = pt.income.to_f64();
        let exp_v = pt.expenses.to_f64();
        let net_v = pt.net.to_f64();

        let inc_col = if dim {
            p.green.alpha(0.45)
        } else {
            p.green.alpha(0.92)
        };
        let exp_col = if dim {
            p.red.alpha(0.45)
        } else {
            p.red.alpha(0.92)
        };

        shape = draw_bar(
            shape, left_x, bar_w, inc_v, zero_y, &scale, plot_h, pad_top, pad_bot, inc_col,
        );
        shape = draw_bar(
            shape,
            left_x + bar_w + inner_gap,
            bar_w,
            exp_v,
            zero_y,
            &scale,
            plot_h,
            pad_top,
            pad_bot,
            exp_col,
        );

        let ny = scale.y_for(net_v, plot_h, pad_top, pad_bot);
        net_pts.push([cx, ny]);
    }

    // Subtle net savings trend line & markers
    if net_pts.len() >= 2 {
        shape = shape.stroke(net_pts.clone(), 1.6, p.accent.alpha(0.85));
    }
    for (k, &[cx, ny]) in net_pts.iter().enumerate() {
        let is_hovered = active_k == Some(k);
        if is_hovered {
            shape = shape
                .fill_path(&diamond_path(cx, ny, 5.2), p.accent)
                .fill_path(&diamond_path(cx, ny, 2.2), p.surface);
        } else if n <= 24 {
            shape = shape.fill_path(&diamond_path(cx, ny, 2.8), p.accent.alpha(0.9));
        }
    }

    shape = shape.view_box(plot_w, plot_h);

    let mut plot_box = el().key("cf-plot").size(plot_w, plot_h).child(
        canvas(shape)
            .key("cf-canvas")
            .absolute(0.0, 0.0)
            .size(plot_w, plot_h),
    );

    // Floating tooltip before hit bands
    if let (Some(orig), Some(k)) = (valid_hover, active_k) {
        let pt = &points[orig];
        let cx = k as f32 * slot_w + slot_w * 0.5;
        let tip_w = 192.0f32.min((plot_w - 8.0).max(140.0));
        let tip_x = if cx + slot_w * 0.5 + 8.0 + tip_w <= plot_w - 4.0 {
            cx + slot_w * 0.5 + 8.0
        } else {
            (cx - slot_w * 0.5 - 8.0 - tip_w).max(4.0)
        };
        let net_col = if pt.net < Decimal::ZERO {
            p.red
        } else if pt.net > Decimal::ZERO {
            p.green
        } else {
            p.secondary
        };
        let tip_body = col()
            .gap(3.0)
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .child(ui::strong(fmt_month_full(pt.date), 11.0, p.ink).nowrap())
                    .child(ui::label("Click to open", 10.0, p.accent).nowrap()),
            )
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .gap(6.0)
                    .child(ui::label("Income", 10.5, p.green).nowrap())
                    .child(ui::mono(fmt_money(pt.income, currency), 10.5, p.ink).nowrap()),
            )
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .gap(6.0)
                    .child(ui::label("Expenses", 10.5, p.red).nowrap())
                    .child(ui::mono(fmt_money(pt.expenses, currency), 10.5, p.ink).nowrap()),
            )
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .gap(6.0)
                    .pt(2.0)
                    .border_sides([1.0, 0.0, 0.0, 0.0], p.hairline)
                    .child(ui::label("Net", 10.5, p.secondary).nowrap())
                    .child(ui::mono(fmt_money_signed(pt.net, currency), 10.5, net_col).nowrap()),
            );
        plot_box = plot_box.child(floating_tooltip(p, tip_x, 8.0, tip_w, tip_body));
    }

    // Transparent clickable + hoverable month columns
    let cb = Rc::new(on_hover);
    let mut bands = row()
        .key("cf-bands")
        .absolute(0.0, 0.0)
        .size(plot_w, plot_h);
    for (k, pt) in visible.iter().enumerate() {
        let orig = start_idx + k;
        let month_date = pt.date;
        let f = cb.clone();
        bands = bands.child(
            el().key(format!("cf-b-{k}"))
                .w(slot_w)
                .h_full()
                .cursor(Cursor::Pointer)
                .focusable(true)
                .press_on_return()
                .label(format!(
                    "{}: Income {}, Expenses {}, Net {}",
                    fmt_month_full(pt.date),
                    fmt_money(pt.income, currency),
                    fmt_money(pt.expenses, currency),
                    fmt_money_signed(pt.net, currency)
                ))
                .on_hover(move |s: &mut Beans| f(s, Some(orig)))
                .on_press(move |s: &mut Beans| s.journal_month(month_date)),
        );
    }
    let leave = cb.clone();
    plot_box = plot_box
        .child(bands)
        .on_hover_change(move |s: &mut Beans, inside, _| {
            if !inside {
                leave(s, None);
            }
        });

    let multi_year = visible
        .first()
        .zip(visible.last())
        .is_some_and(|(a, b)| a.date.year() != b.date.year());
    let max_x = ((plot_w / 72.0).floor() as usize).clamp(3, 7);
    let x_ticks = pick_x_labels(n, max_x, |k| {
        (
            k as f32 * slot_w + slot_w * 0.5,
            fmt_month_short(visible[k].date, multi_year),
        )
    });

    col()
        .w_full()
        .gap(8.0)
        .child(readout)
        .child(
            row()
                .w_full()
                .child(y_axis_column(
                    "cf", &scale, y_axis_w, plot_h, pad_top, pad_bot, p,
                ))
                .child(plot_box),
        )
        .child(x_axis_row("cf", &x_ticks, y_axis_w, plot_w, p))
        .children((pages > 1).then(|| {
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .justify_end()
                .child(ui::mono(
                    format!("{}–{} of {}", start_idx + 1, end_idx, points.len()),
                    10.5,
                    p.muted,
                ))
                .child(
                    ui::button(p, "cashflow-older", "Older", false)
                        .disabled(page + 1 >= pages)
                        .on_press(move |s: &mut Beans| {
                            s.overview.cf_page = page + 1;
                            s.overview.cf_hover = None;
                        }),
                )
                .child(
                    ui::button(p, "cashflow-newer", "Newer", false)
                        .disabled(page == 0)
                        .on_press(move |s: &mut Beans| {
                            s.overview.cf_page = page.saturating_sub(1);
                            s.overview.cf_hover = None;
                        }),
                )
        }))
}

#[allow(clippy::too_many_arguments)]
fn draw_bar(
    shape: Shape,
    x: f32,
    w: f32,
    val: f64,
    zero_y: f32,
    scale: &AxisScale,
    plot_h: f32,
    pad_top: f32,
    pad_bot: f32,
    color: Color,
) -> Shape {
    if !val.is_finite() || val.abs() <= 1e-9 {
        return shape;
    }
    let y = scale.y_for(val, plot_h, pad_top, pad_bot);
    let r = (w * 0.28).clamp(1.0, 3.0);
    if val >= 0.0 {
        let h = (zero_y - y).max(1.5);
        shape.rounded_rect_corners([x, zero_y - h, w, h], [r, r, 0.0, 0.0], color)
    } else {
        let h = (y - zero_y).max(1.5);
        shape.rounded_rect_corners([x, zero_y, w, h], [0.0, 0.0, r, r], color)
    }
}

// -----------------------------------------------------------------------------
// 3. Top Expense Categories Horizontal Proportion Bars (Click -> Account)
// -----------------------------------------------------------------------------

/// Renders the interactive Top Expense Categories horizontal proportion bar chart.
/// Clicking any category row drills directly into the Journal filtered to that account subtree.
pub fn top_expenses_chart(
    rows: &[ExpenseRow],
    total_expenses: Decimal,
    currency: &str,
    p: &Palette,
    width: f32,
    hovered: Option<usize>,
    on_hover: impl Fn(&mut Beans, Option<usize>) + 'static,
) -> El {
    let total_w = safe_width(width);
    let positive: Vec<(usize, &ExpenseRow)> = rows
        .iter()
        .enumerate()
        .filter(|(_, r)| r.amount > Decimal::ZERO)
        .take(8)
        .collect();

    if positive.is_empty() {
        return empty_chart(p, 180.0, "No positive priced expense totals in this period");
    }

    let max_amt = positive
        .iter()
        .map(|(_, r)| r.amount.to_f64())
        .fold(0.0f64, f64::max)
        .max(1e-6);

    let cb = Rc::new(on_hover);
    let bar_track_w = (total_w - 16.0).max(120.0);
    let mut list = col().key("top-exp-list").w_full().gap(4.0);

    for (rank, (orig_idx, item)) in positive.iter().enumerate() {
        let orig = *orig_idx;
        let is_hovered = hovered == Some(orig);
        let frac = (item.amount.to_f64() / max_amt).clamp(0.02, 1.0) as f32;
        let share = (total_expenses > Decimal::ZERO)
            .then(|| fmt_pct_ratio(item.amount, total_expenses))
            .flatten()
            .unwrap_or_else(|| "N/A".to_owned());

        let display_name = item
            .account
            .strip_prefix("Expenses:")
            .unwrap_or(&item.account);
        let (parent_seg, leaf_seg) = match display_name.rsplit_once(':') {
            Some((prefix, leaf)) => (Some(format!("{prefix}:")), leaf),
            None => (None, display_name),
        };

        let bar_color = if is_hovered {
            p.accent_hover
        } else if rank == 0 {
            p.accent
        } else {
            let t = (rank as f32 / 7.0).clamp(0.0, 1.0);
            p.accent.mix(p.red, 0.25 + t * 0.45).alpha(0.90)
        };

        let fill_w = (bar_track_w * frac).max(4.0);
        let bar_shape = Shape::new()
            .rounded_rect([0.0, 0.0, bar_track_w, 6.0], 3.0, p.surface2)
            .rounded_rect([0.0, 0.0, fill_w, 6.0], 3.0, bar_color)
            .view_box(bar_track_w, 6.0);

        let mut name_row = row().gap(0.0).center_y().grow(1.0).min_w(0.0);
        if let Some(parent) = parent_seg {
            name_row = name_row.child(ui::label(parent, 12.0, p.muted).nowrap());
        }
        name_row = name_row.child(
            ui::strong(leaf_seg, 12.0, if is_hovered { p.accent } else { p.ink })
                .truncate()
                .min_w(0.0),
        );
        if item.unpriced_commodities > 0 {
            name_row = name_row.child(
                el().ml(6.0)
                    .px(5.0)
                    .py(1.0)
                    .radius(4.0)
                    .fill(p.amber.alpha(0.16))
                    .child(ui::mono("partial", 9.5, p.amber).nowrap()),
            );
        }

        let header = row().w_full().gap(10.0).center_y().child(name_row).child(
            row()
                .gap(8.0)
                .center_y()
                .child(ui::mono(fmt_money(item.amount, currency), 12.0, p.ink).nowrap())
                .child(
                    el().w(44.0).child(
                        row()
                            .w_full()
                            .justify_end()
                            .child(ui::mono(share, 11.0, p.secondary).nowrap()),
                    ),
                ),
        );

        let account = item.account.clone();
        let f = cb.clone();
        let mut item_el = col()
            .key(format!("exp-row-{orig}"))
            .w_full()
            .px(8.0)
            .py(7.0)
            .gap(6.0)
            .radius(6.0)
            .cursor(Cursor::Pointer)
            .focusable(true)
            .press_on_return()
            .hover_fill(p.surface2)
            .label(format!(
                "{}: {}",
                item.account,
                fmt_money(item.amount, currency)
            ))
            .on_hover(move |s: &mut Beans| f(s, Some(orig)))
            .on_press(move |s: &mut Beans| s.journal_account(account.clone()))
            .child(header)
            .child(canvas(bar_shape).w_full().h(6.0));
        if is_hovered {
            item_el = item_el.fill(p.surface2);
        }
        list = list.child(item_el);
    }

    let leave = cb.clone();
    list.on_hover_change(move |s: &mut Beans, inside, _| {
        if !inside {
            leave(s, None);
        }
    })
}

// -----------------------------------------------------------------------------
// 4. Commodity Price Timeline Chart (Exported for Holdings Workspace)
// -----------------------------------------------------------------------------

/// Renders the interactive Commodity Price Timeline GPU chart.
/// - `commodity`: commodity symbol (e.g. `"VTI"`, `"EUR"`)
/// - `quote`: quote currency symbol (e.g. `"USD"`)
/// - `points`: chronologically ordered exact `(NaiveDate, Decimal)` price observations
/// - `p`: active palette
/// - `width`: available inner width in points (renders readout + plot + x-axis, no outer card)
/// - `hovered`: optional hovered index into `points`
/// - `on_hover`: callback receiving `Some(orig_idx)` on hover and `None` on pointer leave
pub fn price_timeline(
    commodity: &str,
    quote: &str,
    points: &[(NaiveDate, Decimal)],
    p: &Palette,
    width: f32,
    hovered: Option<usize>,
    on_hover: impl Fn(&mut Beans, Option<usize>) + 'static,
) -> El {
    let total_w = safe_width(width);
    let plot_h = 188.0f32;
    let pad_top = 12.0f32;
    let pad_bot = 10.0f32;

    if points.is_empty() {
        return empty_chart(
            p,
            plot_h + 40.0,
            &format!("No dated price entries for {commodity} in {quote}"),
        );
    }

    let y_axis_w = if total_w < 360.0 { 48.0 } else { 58.0 };
    let plot_w = (total_w - y_axis_w).max(160.0);

    let (first_date, first_price) = points[0];
    let (last_date, last_price) = points[points.len() - 1];
    let span_days = (last_date - first_date).num_days();

    let raw_vals: Vec<f64> = points.iter().map(|(_, dec)| dec.to_f64()).collect();
    let max_pts = ((plot_w / 8.0).floor() as usize).clamp(24, 80);
    let indices = skim_time_indices(points, &raw_vals, max_pts);
    let n = indices.len();

    let (min_v, max_v) = raw_vals
        .iter()
        .copied()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| {
            (lo.min(v), hi.max(v))
        });
    let scale = AxisScale::from_bounds(min_v, max_v, false, 4);

    let inset = 8.0f32;
    let usable = (plot_w - inset * 2.0).max(1.0);
    let x_for = |k: usize, date: NaiveDate| -> f32 {
        if n <= 1 {
            plot_w * 0.5
        } else if span_days > 0 {
            let elapsed = (date - first_date).num_days().clamp(0, span_days) as f32;
            inset + (elapsed / span_days as f32) * usable
        } else {
            inset + (k as f32 / (n - 1) as f32) * usable
        }
    };

    let coords: Vec<[f32; 2]> = indices
        .iter()
        .enumerate()
        .map(|(k, &orig)| {
            [
                x_for(k, points[orig].0),
                scale.y_for(raw_vals[orig], plot_h, pad_top, pad_bot),
            ]
        })
        .collect();

    let valid_hover = hovered.filter(|&i| i < points.len());
    let active_k = valid_hover.and_then(|orig| {
        indices.iter().position(|&idx| idx == orig).or_else(|| {
            indices
                .iter()
                .enumerate()
                .min_by_key(|(_, idx)| idx.abs_diff(orig))
                .map(|(k, _)| k)
        })
    });

    let (low_dec, high_dec) = points
        .iter()
        .fold((first_price, first_price), |(lo, hi), &(_, v)| {
            (lo.min(v), hi.max(v))
        });
    // Exact-Decimal readout strip
    let readout = if let Some(orig) = valid_hover {
        let (d, price) = points[orig];
        let delta = price.checked_sub(first_price).unwrap_or(Decimal::ZERO);
        let pct = fmt_signed_pct_delta(delta, first_price);
        let delta_col = if delta < Decimal::ZERO {
            p.red
        } else if delta > Decimal::ZERO {
            p.green
        } else {
            p.secondary
        };
        let mut strip = row()
            .w_full()
            .gap(10.0)
            .center_y()
            .flex_wrap()
            .child(
                el().px(6.0)
                    .py(2.0)
                    .radius(4.0)
                    .fill(p.blue.alpha(0.16))
                    .child(ui::mono(d.format("%Y-%m-%d").to_string(), 11.0, p.blue).nowrap()),
            )
            .child(
                ui::mono(
                    format!("1 {commodity} = {}", fmt_price(price, quote)),
                    12.5,
                    p.ink,
                )
                .nowrap(),
            );
        if let Some(pct_str) = pct {
            strip = strip.child(
                ui::mono(
                    format!("{pct_str} vs {}", first_date.format("%Y-%m-%d")),
                    11.0,
                    delta_col,
                )
                .nowrap(),
            );
        }
        strip
    } else {
        let span_delta = last_price.checked_sub(first_price).unwrap_or(Decimal::ZERO);
        let delta_col = if span_delta < Decimal::ZERO {
            p.red
        } else if span_delta > Decimal::ZERO {
            p.green
        } else {
            p.secondary
        };
        let pct_str = fmt_signed_pct_delta(span_delta, first_price)
            .map(|s| format!(" ({s})"))
            .unwrap_or_default();
        row()
            .w_full()
            .gap(10.0)
            .center_y()
            .flex_wrap()
            .child(swatch_pill(p.blue))
            .child(
                ui::mono(
                    format!("1 {commodity} = {}", fmt_price(last_price, quote)),
                    12.5,
                    p.ink,
                )
                .nowrap(),
            )
            .child(
                ui::mono(
                    format!("{}{pct_str}", money(span_delta, quote, 2, true)),
                    11.0,
                    delta_col,
                )
                .nowrap(),
            )
            .child(spacer())
            .child(
                ui::mono(
                    format!(
                        "Low {}{SEP}High {}{SEP}{} quotes",
                        fmt_decimal(low_dec, 2),
                        fmt_decimal(high_dec, 2),
                        ui::count(points.len()),
                    ),
                    10.5,
                    p.muted,
                )
                .nowrap(),
            )
    };

    // Build GPU vector Shape
    let mut shape = Shape::new();
    for &tick in &scale.ticks {
        let y = scale.y_for(tick, plot_h, pad_top, pad_bot);
        shape = shape.rect([0.0, (y - 0.5).max(0.0), plot_w, 1.0], p.hairline);
    }

    let baseline_y = plot_h - pad_bot;
    if coords.len() >= 2 {
        let mut area = Path::new()
            .move_to([coords[0][0], baseline_y])
            .line_to(coords[0]);
        for &pt in &coords[1..] {
            area = area.line_to(pt);
        }
        area = area
            .line_to([coords[coords.len() - 1][0], baseline_y])
            .close();

        let min_y = coords.iter().map(|pt| pt[1]).fold(plot_h, f32::min);
        let grad = ShapeGradient::linear(
            [0.0, min_y],
            [0.0, baseline_y],
            [
                (0.0, p.blue.alpha(0.22)),
                (0.7, p.blue.alpha(0.05)),
                (1.0, p.blue.alpha(0.0)),
            ],
        );
        shape = shape.fill_path_gradient_with(&area, FillRule::NonZero, grad);
        shape = shape.stroke(coords.clone(), 2.0, p.blue);

        // Crisp dated point markers: draw all when <= 36 points, or key endpoints when dense
        if coords.len() <= 36 {
            for (k, &[cx, cy]) in coords.iter().enumerate() {
                if active_k == Some(k) {
                    continue;
                }
                shape = shape
                    .fill_path(&circle_path(cx, cy, 3.0, 14), p.blue)
                    .fill_path(&circle_path(cx, cy, 1.3, 10), p.surface);
            }
        } else if let Some(&[cx, cy]) = coords.last()
            && active_k != Some(coords.len() - 1)
        {
            shape = shape
                .fill_path(&circle_path(cx, cy, 3.5, 16), p.blue)
                .fill_path(&circle_path(cx, cy, 1.5, 12), p.surface);
        }
    } else if let Some(&pt) = coords.first() {
        shape = shape.rect([0.0, pt[1] - 0.5, plot_w, 1.0], p.blue.alpha(0.55));
        shape = draw_active_marker(shape, pt[0], pt[1], p.blue, p.surface);
    }

    if let Some(k) = active_k {
        let pt = coords[k];
        shape = shape.rect([pt[0] - 0.5, 0.0, 1.0, plot_h], p.edge);
        shape = draw_active_marker(shape, pt[0], pt[1], p.blue, p.surface);
    }

    shape = shape.view_box(plot_w, plot_h);

    let mut plot_box = el()
        .key(format!("price-plot-{commodity}-{quote}"))
        .size(plot_w, plot_h)
        .child(
            canvas(shape)
                .key(format!("price-canvas-{commodity}-{quote}"))
                .absolute(0.0, 0.0)
                .size(plot_w, plot_h),
        );

    // Floating tooltip before hit bands
    if let (Some(orig), Some(k)) = (valid_hover, active_k) {
        let (d, price) = points[orig];
        let xy = coords[k];
        let tip_w = 172.0f32.min((plot_w - 8.0).max(130.0));
        let tip_x = if xy[0] + 12.0 + tip_w <= plot_w - 4.0 {
            xy[0] + 12.0
        } else {
            (xy[0] - 12.0 - tip_w).max(4.0)
        };
        let tip_y = (xy[1] - 26.0).clamp(6.0, (plot_h - 62.0).max(6.0));
        let tip_body = col()
            .gap(3.0)
            .child(ui::strong(d.format("%Y-%m-%d").to_string(), 11.0, p.blue).nowrap())
            .child(ui::mono(fmt_price(price, quote), 12.5, p.ink).nowrap());
        plot_box = plot_box.child(floating_tooltip(p, tip_x, tip_y, tip_w, tip_body));
    }

    let cb = Rc::new(on_hover);
    let mut bands = el()
        .key(format!("price-bands-{commodity}-{quote}"))
        .absolute(0.0, 0.0)
        .size(plot_w, plot_h);
    for (k, &orig) in indices.iter().enumerate() {
        let (d, price) = points[orig];
        let left = if k == 0 {
            0.0
        } else {
            0.5 * (coords[k - 1][0] + coords[k][0])
        };
        let right = if k + 1 == n {
            plot_w
        } else {
            0.5 * (coords[k][0] + coords[k + 1][0])
        };
        let band_w = (right - left).max(2.0);
        let band_left = if right - left < 2.0 {
            (coords[k][0] - 1.0).clamp(0.0, (plot_w - 2.0).max(0.0))
        } else {
            left
        };
        let f = cb.clone();
        bands = bands.child(
            el().key(format!("price-b-{k}"))
                .absolute(band_left, 0.0)
                .w(band_w)
                .h(plot_h)
                .cursor(Cursor::Pointer)
                .label(format!(
                    "{}: {}",
                    d.format("%Y-%m-%d"),
                    fmt_price(price, quote)
                ))
                .on_hover(move |s: &mut Beans| f(s, Some(orig))),
        );
    }
    let leave = cb.clone();
    plot_box = plot_box
        .child(bands)
        .on_hover_change(move |s: &mut Beans, inside, _| {
            if !inside {
                leave(s, None);
            }
        });

    let multi_year = first_date.year() != last_date.year();
    let x_ticks = if n == 1 || span_days <= 0 {
        vec![(coords[0][0], fmt_date_tick(first_date, multi_year))]
    } else {
        let slots = ((plot_w / 78.0).floor() as usize).clamp(3, 7);
        let mut ticks = Vec::with_capacity(slots);
        for s in 0..slots {
            let frac = s as f32 / (slots - 1) as f32;
            let cx = inset + frac * usable;
            let offset_days = ((s as u64) * (span_days as u64)) / ((slots - 1) as u64);
            let tick_date = first_date
                .checked_add_days(Days::new(offset_days))
                .unwrap_or(last_date);
            ticks.push((cx, fmt_date_tick(tick_date, multi_year)));
        }
        ticks
    };
    col()
        .w_full()
        .gap(8.0)
        .child(readout)
        .child(
            row()
                .w_full()
                .child(y_axis_column(
                    "price", &scale, y_axis_w, plot_h, pad_top, pad_bot, p,
                ))
                .child(plot_box),
        )
        .child(x_axis_row("price", &x_ticks, y_axis_w, plot_w, p))
}

fn pick_x_labels(
    count: usize,
    max_labels: usize,
    mut make: impl FnMut(usize) -> (f32, String),
) -> Vec<(f32, String)> {
    if count == 0 {
        return Vec::new();
    }
    if count == 1 {
        return vec![make(0)];
    }
    let slots = max_labels.clamp(2, count);
    let mut out = Vec::with_capacity(slots);
    let mut prev_idx = None;
    for s in 0..slots {
        let idx = (s * (count - 1)) / (slots - 1);
        if prev_idx != Some(idx) {
            out.push(make(idx));
            prev_idx = Some(idx);
        }
    }
    out
}

/// Skims dense dated observations across calendar-time buckets while preserving first, last,
/// and per-bucket min/max price extrema so irregular intervals keep true temporal spacing.
fn skim_time_indices(
    points: &[(NaiveDate, Decimal)],
    values: &[f64],
    max_points: usize,
) -> Vec<usize> {
    let n = points.len();
    if n <= max_points || max_points < 4 {
        return (0..n).collect();
    }
    let first = points[0].0;
    let span_days = (points[n - 1].0 - first).num_days();
    if span_days <= 0 {
        return skim_indices(values, max_points);
    }
    let buckets = ((max_points - 2) / 2).max(1);
    let mut bucket_extrema: Vec<Option<(usize, f64, usize, f64)>> = vec![None; buckets];
    for idx in 1..(n - 1) {
        let elapsed = (points[idx].0 - first).num_days().clamp(0, span_days) as u128;
        let b = ((elapsed * buckets as u128) / (span_days as u128 + 1)) as usize;
        let b = b.min(buckets - 1);
        let val = values[idx];
        match &mut bucket_extrema[b] {
            Some((min_i, min_v, max_i, max_v)) => {
                if val < *min_v {
                    *min_v = val;
                    *min_i = idx;
                }
                if val > *max_v {
                    *max_v = val;
                    *max_i = idx;
                }
            }
            slot @ None => *slot = Some((idx, val, idx, val)),
        }
    }
    let mut picked = Vec::with_capacity(max_points);
    picked.push(0);
    for (min_i, _, max_i, _) in bucket_extrema.into_iter().flatten() {
        if min_i < max_i {
            picked.push(min_i);
            picked.push(max_i);
        } else if max_i < min_i {
            picked.push(max_i);
            picked.push(min_i);
        } else {
            picked.push(min_i);
        }
    }
    picked.push(n - 1);
    picked.sort_unstable();
    picked.dedup();
    picked
}

// -----------------------------------------------------------------------------
// Account Mini-Dashboard Sparkline & Monthly Flow Mini-Bars
// -----------------------------------------------------------------------------

pub fn account_sparkline(
    points: &[BalanceSparklinePoint],
    p: &Palette,
    width: f32,
    height: f32,
) -> El {
    let w = width.max(80.0);
    let h = height.max(36.0);
    if points.is_empty() {
        return row()
            .w(w)
            .h(h)
            .center()
            .radius(6.0)
            .fill(p.surface2)
            .child(ui::label("No balance history", 10.5, p.muted));
    }
    let values: Vec<f64> = points.iter().map(|pt| pt.balance.to_f64()).collect();
    let min_v = values.iter().copied().fold(f64::INFINITY, f64::min);
    let max_v = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let span = (max_v - min_v).abs().max(1e-6);
    let pad_x = 6.0_f32;
    let pad_y = 6.0_f32;
    let inner_w = (w - 2.0 * pad_x).max(1.0);
    let inner_h = (h - 2.0 * pad_y).max(1.0);

    let coords: Vec<[f32; 2]> = if values.len() == 1 {
        vec![[pad_x, h * 0.5], [w - pad_x, h * 0.5]]
    } else {
        values
            .iter()
            .enumerate()
            .map(|(i, &v)| {
                let t = i as f32 / (values.len() - 1) as f32;
                let norm = ((v - min_v) / span) as f32;
                [pad_x + t * inner_w, pad_y + (1.0 - norm) * inner_h]
            })
            .collect()
    };

    let trending_up = values.last().unwrap_or(&0.0) >= values.first().unwrap_or(&0.0);
    let stroke_color = if trending_up { p.accent } else { p.red };
    let mut shape = Shape::new();
    // Subtle zero line if balance crosses zero
    if min_v < 0.0 && max_v > 0.0 {
        let zero_norm = ((0.0 - min_v) / span) as f32;
        let zero_y = pad_y + (1.0 - zero_norm) * inner_h;
        shape = shape.rect([pad_x, zero_y, inner_w, 1.0], p.hairline);
    }
    let baseline_y = h - pad_y;
    let area = monotone_area_path(&coords, baseline_y);
    let min_y = coords.iter().map(|pt| pt[1]).fold(h, f32::min);
    let grad = ShapeGradient::linear(
        [0.0, min_y],
        [0.0, baseline_y],
        [
            (0.0, stroke_color.alpha(0.26)),
            (1.0, stroke_color.alpha(0.0)),
        ],
    );
    shape = shape.fill_path_gradient_with(&area, FillRule::NonZero, grad);
    let curve = monotone_curve_path(&coords);
    shape = shape.stroke_path(&curve, 1.8, LineCap::Round, stroke_color);
    if let Some(&last) = coords.last() {
        shape = shape.rounded_rect([last[0] - 3.0, last[1] - 3.0, 6.0, 6.0], 3.0, stroke_color);
    }

    canvas(shape).key("account-sparkline-canvas").w(w).h(h)
}

pub fn account_flow_bars(
    buckets: &[AccountMonthlyBucket],
    p: &Palette,
    width: f32,
    height: f32,
) -> El {
    let w = width.max(80.0);
    let h = height.max(36.0);
    if buckets.is_empty() {
        return row()
            .w(w)
            .h(h)
            .center()
            .radius(6.0)
            .fill(p.surface2)
            .child(ui::label("No monthly flows", 10.5, p.muted));
    }
    // Show up to the latest 12 months so bars stay crisp.
    let slice = if buckets.len() > 12 {
        &buckets[buckets.len() - 12..]
    } else {
        buckets
    };
    let max_val = slice
        .iter()
        .map(|b| b.inflow.to_f64().abs().max(b.outflow.to_f64().abs()))
        .fold(0.0_f64, f64::max)
        .max(1e-6);

    let pad_x = 4.0_f32;
    let pad_y = 4.0_f32;
    let inner_w = (w - 2.0 * pad_x).max(1.0);
    let inner_h = (h - 2.0 * pad_y).max(1.0);
    let mid_y = pad_y + inner_h * 0.5;
    let half_h = (inner_h * 0.5 - 2.0).max(2.0);
    let slot_w = inner_w / slice.len() as f32;
    let bar_w = (slot_w * 0.66).clamp(3.0, 16.0);

    let mut shape = Shape::new();
    shape = shape.rect([pad_x, mid_y - 0.5, inner_w, 1.0], p.hairline);
    for (i, b) in slice.iter().enumerate() {
        let cx = pad_x + (i as f32 + 0.5) * slot_w;
        let x = cx - bar_w * 0.5;
        let in_val = b.inflow.to_f64().abs();
        if in_val > 0.0 {
            let bh = ((in_val / max_val) as f32 * half_h).max(2.0);
            shape = shape.rounded_rect([x, mid_y - bh - 1.0, bar_w, bh], 1.5, p.green.alpha(0.85));
        }
        let out_val = b.outflow.to_f64().abs();
        if out_val > 0.0 {
            let bh = ((out_val / max_val) as f32 * half_h).max(2.0);
            shape = shape.rounded_rect([x, mid_y + 1.0, bar_w, bh], 1.5, p.red.alpha(0.80));
        }
    }

    canvas(shape).key("account-flow-bars-canvas").w(w).h(h)
}

// -----------------------------------------------------------------------------
// Interactive Cashflow Sankey (Income Sources -> Total Income -> Expenses + Net Savings)
// -----------------------------------------------------------------------------

fn editorial_series_colors(p: &Palette) -> [Color; 9] {
    if p.dark {
        [
            rune::color::hex("#E08B4F").expect("hex"), // roasted copper
            rune::color::hex("#D97757").expect("hex"), // terracotta
            rune::color::hex("#E5A93B").expect("hex"), // warm ochre
            rune::color::hex("#7DA87B").expect("hex"), // sage
            rune::color::hex("#6B9AC4").expect("hex"), // slate blue
            rune::color::hex("#B983A7").expect("hex"), // dusty plum
            rune::color::hex("#C48F65").expect("hex"), // sandstone
            rune::color::hex("#8FA89B").expect("hex"), // eucalyptus
            rune::color::hex("#B5735B").expect("hex"), // sienna
        ]
    } else {
        [
            rune::color::hex("#B85A1A").expect("hex"), // roasted copper
            rune::color::hex("#C2593E").expect("hex"), // terracotta
            rune::color::hex("#B87D14").expect("hex"), // warm ochre
            rune::color::hex("#497A4E").expect("hex"), // sage
            rune::color::hex("#3B6E9C").expect("hex"), // slate blue
            rune::color::hex("#8A4F7D").expect("hex"), // dusty plum
            rune::color::hex("#9A653A").expect("hex"), // sandstone
            rune::color::hex("#4E7C6B").expect("hex"), // eucalyptus
            rune::color::hex("#964B32").expect("hex"), // sienna
        ]
    }
}

fn sankey_short_name(account: &str) -> String {
    account
        .split(':')
        .skip(1)
        .collect::<Vec<_>>()
        .join(":")
        .chars()
        .take(26)
        .collect::<String>()
}

fn sankey_ribbon(x0: f32, y0_top: f32, y0_bot: f32, x1: f32, y1_top: f32, y1_bot: f32) -> Path {
    let cx = (x0 + x1) * 0.5;
    Path::new()
        .move_to([x0, y0_top])
        .cubic_to([cx, y0_top], [cx, y1_top], [x1, y1_top])
        .line_to([x1, y1_bot])
        .cubic_to([cx, y1_bot], [cx, y0_bot], [x0, y0_bot])
        .close()
}

/// Interactive pure-Rune GPU Cashflow Sankey diagram.
/// Shows Income Sources -> Total Income -> Expense Groups + Net Savings with click-to-drill-down.
pub fn cashflow_sankey(
    data: &SankeyData,
    currency: &str,
    p: &Palette,
    width: f32,
    height: f32,
) -> El {
    let total_w = width.max(460.0);
    let h = height.max(320.0);

    let positive_income: Vec<(String, Decimal)> = data
        .income_sources
        .iter()
        .filter(|(_, v)| *v > Decimal::ZERO)
        .cloned()
        .collect();
    let positive_expenses: Vec<(String, Decimal)> = data
        .expense_groups
        .iter()
        .filter(|(_, v)| *v > Decimal::ZERO)
        .cloned()
        .collect();

    if positive_income.is_empty() && positive_expenses.is_empty() {
        return row()
            .w(total_w)
            .h(h)
            .center()
            .radius(8.0)
            .fill(p.surface2)
            .child(ui::label(
                "No income or expense flows in the selected period.",
                12.5,
                p.muted,
            ));
    }

    // Group tail buckets so diagram stays crisp and readable with zero label overlap
    let max_left = 5usize;
    let mut left_nodes: Vec<(Option<String>, String, Decimal, Color)> = Vec::new();
    for (i, (acct, amt)) in positive_income.iter().take(max_left).enumerate() {
        let col_c = if i == 0 {
            p.green
        } else {
            p.green.mix(p.blue, (i as f32 * 0.14).min(0.65))
        };
        let label = sankey_short_name(acct);
        left_nodes.push((
            Some(acct.clone()),
            if label.is_empty() {
                acct.clone()
            } else {
                label
            },
            *amt,
            col_c,
        ));
    }
    if positive_income.len() > max_left {
        let mut other = Decimal::ZERO;
        for (_, amt) in positive_income.iter().skip(max_left) {
            if let Ok(sum) = other.checked_add(*amt) {
                other = sum;
            }
        }
        if other > Decimal::ZERO {
            left_nodes.push((
                Some("Income".to_owned()),
                format!("Other Income ({})", positive_income.len() - max_left),
                other,
                p.green.alpha(0.75),
            ));
        }
    }

    let palette = editorial_series_colors(p);
    let max_right_exp = 5usize;
    let mut right_nodes: Vec<(Option<String>, String, Decimal, Color)> = Vec::new();
    if data.net_savings > Decimal::ZERO {
        right_nodes.push((None, "Net Savings".to_owned(), data.net_savings, p.green));
    }
    for (i, (acct, amt)) in positive_expenses.iter().take(max_right_exp).enumerate() {
        let label = sankey_short_name(acct);
        right_nodes.push((
            Some(acct.clone()),
            if label.is_empty() {
                acct.clone()
            } else {
                label
            },
            *amt,
            palette[i % palette.len()],
        ));
    }
    if positive_expenses.len() > max_right_exp {
        let mut other = Decimal::ZERO;
        for (_, amt) in positive_expenses.iter().skip(max_right_exp) {
            if let Ok(sum) = other.checked_add(*amt) {
                other = sum;
            }
        }
        if other > Decimal::ZERO {
            right_nodes.push((
                Some("Expenses".to_owned()),
                format!(
                    "Other Expenses ({})",
                    positive_expenses.len() - max_right_exp
                ),
                other,
                p.secondary,
            ));
        }
    }

    let side_w = (total_w * 0.24).clamp(176.0, 232.0);
    let canvas_w = (total_w - 2.0 * side_w - 16.0).max(180.0);
    let pad_y = 14.0_f32;
    let usable_h = (h - 2.0 * pad_y).max(120.0);
    let node_gap = 8.0_f32;
    let bar_w = 12.0_f32;

    let left_total: f64 = left_nodes
        .iter()
        .map(|(_, _, v, _)| v.to_f64().max(0.0))
        .sum::<f64>()
        .max(1e-6);
    let right_total: f64 = right_nodes
        .iter()
        .map(|(_, _, v, _)| v.to_f64().max(0.0))
        .sum::<f64>()
        .max(1e-6);
    let hub_total = left_total.max(right_total).max(1e-6);

    // Compute stacked node vertical slots (minimum 18px per bar so every ribbon is legible)
    let layout_column =
        |nodes: &[(Option<String>, String, Decimal, Color)], total: f64| -> Vec<(f32, f32)> {
            let n = nodes.len();
            if n == 0 {
                return Vec::new();
            }
            let gaps = node_gap * (n.saturating_sub(1) as f32);
            let avail = (usable_h - gaps).max(n as f32 * 14.0);
            let min_bar = (avail / (n as f32 * 2.4)).clamp(12.0, 22.0);
            let raw_heights: Vec<f32> = nodes
                .iter()
                .map(|(_, _, v, _)| ((v.to_f64().max(0.0) / total) as f32 * avail).max(min_bar))
                .collect();
            let sum_h: f32 = raw_heights.iter().sum();
            let scale = if sum_h > avail { avail / sum_h } else { 1.0 };
            let scaled: Vec<f32> = raw_heights.into_iter().map(|bh| bh * scale).collect();
            let total_used: f32 = scaled.iter().sum::<f32>() + gaps;
            let mut y = pad_y + ((usable_h - total_used) * 0.5).max(0.0);
            let mut out = Vec::with_capacity(n);
            for bh in scaled {
                out.push((y, y + bh));
                y += bh + node_gap;
            }
            out
        };

    let left_slots = layout_column(&left_nodes, left_total);
    let right_slots = layout_column(&right_nodes, right_total);

    let hub_h = (usable_h * 0.78).clamp(80.0, usable_h);
    let hub_y0 = pad_y + (usable_h - hub_h) * 0.5;
    let hub_x = (canvas_w - bar_w) * 0.5;
    let left_x = 0.0_f32;
    let right_x = canvas_w - bar_w;

    let mut shape = Shape::new();

    // Draw Left -> Hub ribbons
    let mut hub_in_cursor = hub_y0;
    for (i, (_, _, amt, color)) in left_nodes.iter().enumerate() {
        let (y0, y1) = left_slots[i];
        let seg_h = ((amt.to_f64().max(0.0) / hub_total) as f32 * hub_h).max(2.0);
        let hy0 = hub_in_cursor;
        let hy1 = (hub_in_cursor + seg_h).min(hub_y0 + hub_h);
        hub_in_cursor = hy1;

        let ribbon = sankey_ribbon(left_x + bar_w, y0, y1, hub_x, hy0, hy1);
        let grad = ShapeGradient::linear(
            [left_x + bar_w, (y0 + y1) * 0.5],
            [hub_x, (hy0 + hy1) * 0.5],
            [
                (0.0, color.alpha(if p.dark { 0.36 } else { 0.28 })),
                (1.0, p.accent.alpha(if p.dark { 0.28 } else { 0.22 })),
            ],
        );
        shape = shape.fill_path_gradient_with(&ribbon, FillRule::NonZero, grad);
        shape = shape.rounded_rect([left_x, y0, bar_w, (y1 - y0).max(2.0)], 3.0, *color);
    }

    // Draw Hub -> Right ribbons
    let mut hub_out_cursor = hub_y0;
    for (i, (_, _, amt, color)) in right_nodes.iter().enumerate() {
        let (y0, y1) = right_slots[i];
        let seg_h = ((amt.to_f64().max(0.0) / hub_total) as f32 * hub_h).max(2.0);
        let hy0 = hub_out_cursor;
        let hy1 = (hub_out_cursor + seg_h).min(hub_y0 + hub_h);
        hub_out_cursor = hy1;

        let ribbon = sankey_ribbon(hub_x + bar_w, hy0, hy1, right_x, y0, y1);
        let grad = ShapeGradient::linear(
            [hub_x + bar_w, (hy0 + hy1) * 0.5],
            [right_x, (y0 + y1) * 0.5],
            [
                (0.0, p.accent.alpha(if p.dark { 0.28 } else { 0.22 })),
                (1.0, color.alpha(if p.dark { 0.38 } else { 0.30 })),
            ],
        );
        shape = shape.fill_path_gradient_with(&ribbon, FillRule::NonZero, grad);
        shape = shape.rounded_rect([right_x, y0, bar_w, (y1 - y0).max(2.0)], 3.0, *color);
    }

    // Center Total Income hub bar
    shape = shape.rounded_rect([hub_x, hub_y0, bar_w, hub_h], 4.0, p.accent);

    // Build clickable side label columns aligned to each bar's center with guaranteed zero overlap
    let build_side_labels = |nodes: Vec<(Option<String>, String, Decimal, Color)>,
                             slots: &[(f32, f32)],
                             align_right: bool,
                             key_prefix: &'static str|
     -> El {
        let mut container = el().w(side_w).h(h);
        let n = nodes.len();
        let card_h = 34.0_f32;
        let min_gap = 4.0_f32;
        let mut tops: Vec<f32> = (0..n)
            .map(|i| {
                let (y0, y1) = slots[i];
                ((y0 + y1) * 0.5 - card_h * 0.5).clamp(0.0, (h - card_h).max(0.0))
            })
            .collect();
        // Pass 1: push downward to eliminate overlaps
        for i in 1..n {
            let min_top = tops[i - 1] + card_h + min_gap;
            if tops[i] < min_top {
                tops[i] = min_top;
            }
        }
        // Pass 2: if bottom overflows, push upward cleanly from the bottom
        if let Some(&last) = tops.last() {
            let max_last = (h - card_h).max(0.0);
            if last > max_last {
                let mut cursor = max_last;
                for i in (0..n).rev() {
                    if tops[i] > cursor {
                        tops[i] = cursor;
                    }
                    cursor = (tops[i] - card_h - min_gap).max(0.0);
                }
            }
        }
        for (i, (acct_opt, title, amt, color)) in nodes.into_iter().enumerate() {
            let top = tops[i];

            let amt_str = fmt_money(amt, currency);
            let pct_str = fmt_percent(amt, data.total_income, 1).unwrap_or_default();
            let text_col = col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(ui::strong(title.clone(), 11.5, p.ink).truncate())
                .child(
                    row()
                        .gap(5.0)
                        .center_y()
                        .child(ui::mono(amt_str.clone(), 10.5, color).truncate())
                        .children((!pct_str.is_empty()).then(|| ui::mono(pct_str, 9.5, p.muted))),
                );

            let mut pill = row()
                .key(format!("{key_prefix}-{i}"))
                .absolute(0.0, top)
                .w(side_w)
                .h(card_h)
                .px(8.0)
                .gap(6.0)
                .center_y()
                .radius(6.0)
                .fill(p.surface2.alpha(0.65))
                .hover_fill(p.surface2)
                .border(1.0, p.hairline)
                .help(format!("{title}: {amt_str}"));

            if align_right {
                pill = pill.child(text_col).child(ui::dot(color));
            } else {
                pill = pill.child(ui::dot(color)).child(text_col);
            }

            if let Some(acct) = acct_opt {
                pill = pill
                    .role("button")
                    .focusable(true)
                    .press_on_return()
                    .cursor(Cursor::Pointer)
                    .on_press(move |s: &mut Beans| s.journal_account(acct.clone()));
            }
            container = container.child(pill);
        }
        container
    };

    let left_col = build_side_labels(left_nodes, &left_slots, true, "sankey-in");
    let right_col = build_side_labels(right_nodes, &right_slots, false, "sankey-out");

    // Center hub callout pill floating neatly at top of canvas
    let hub_label = col()
        .absolute(((canvas_w - 148.0) * 0.5).max(0.0), 2.0)
        .w(148.0)
        .px(8.0)
        .py(4.0)
        .center()
        .radius(6.0)
        .fill(p.surface)
        .border(1.0, p.accent.alpha(0.45))
        .child(ui::mono("TOTAL INCOME", 9.0, p.muted))
        .child(ui::mono(
            fmt_money(data.total_income, currency),
            11.5,
            p.accent,
        ));

    let center_box = el()
        .w(canvas_w)
        .h(h)
        .child(canvas(shape).key("cashflow-sankey-canvas").w(canvas_w).h(h))
        .child(hub_label);

    row()
        .key("cashflow-sankey-root")
        .w(total_w)
        .h(h)
        .gap(8.0)
        .center_y()
        .child(left_col)
        .child(center_box)
        .child(right_col)
}

// -----------------------------------------------------------------------------
// Interactive Hierarchical Expense Treemap (Squarified Proportional Layout)
// -----------------------------------------------------------------------------

#[derive(Clone)]
struct TreemapRect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    index: usize,
}

fn squarify_layout(values: &[(usize, f64)], x: f32, y: f32, w: f32, h: f32) -> Vec<TreemapRect> {
    let mut out = Vec::with_capacity(values.len());
    if values.is_empty() || w <= 1.0 || h <= 1.0 {
        return out;
    }
    let total: f64 = values.iter().map(|(_, v)| v.max(0.0)).sum();
    if total <= 0.0 {
        return out;
    }
    let total_area = (w as f64) * (h as f64);
    let areas: Vec<(usize, f64)> = values
        .iter()
        .map(|&(idx, v)| (idx, (v.max(0.0) / total) * total_area))
        .collect();

    let mut rx = x;
    let mut ry = y;
    let mut rw = w;
    let mut rh = h;
    let mut cursor = 0usize;

    while cursor < areas.len() {
        let short_side = rw.min(rh) as f64;
        if short_side <= 1.0 {
            break;
        }
        let mut row_end = cursor + 1;
        let mut row_sum = areas[cursor].1;
        let mut best_worst = worst_aspect(row_sum, areas[cursor].1, areas[cursor].1, short_side);

        while row_end < areas.len() {
            let next_area = areas[row_end].1;
            let cand_sum = row_sum + next_area;
            let max_a = areas[cursor..=row_end]
                .iter()
                .map(|(_, a)| *a)
                .fold(0.0_f64, f64::max);
            let min_a = areas[cursor..=row_end]
                .iter()
                .map(|(_, a)| *a)
                .fold(f64::INFINITY, f64::min);
            let cand_worst = worst_aspect(cand_sum, max_a, min_a, short_side);
            if cand_worst <= best_worst {
                row_sum = cand_sum;
                best_worst = cand_worst;
                row_end += 1;
            } else {
                break;
            }
        }

        // Lay out areas[cursor..row_end] along the short side
        let strip_thick = (row_sum / short_side) as f32;
        if rw >= rh {
            // Vertical strip on the left of remaining rect
            let mut cy = ry;
            for &(idx, area) in &areas[cursor..row_end] {
                let item_h = if strip_thick > 0.0 {
                    (area as f32 / strip_thick).max(0.0)
                } else {
                    0.0
                };
                out.push(TreemapRect {
                    x: rx,
                    y: cy,
                    w: strip_thick.min(rw),
                    h: item_h.min(ry + rh - cy),
                    index: idx,
                });
                cy += item_h;
            }
            rx += strip_thick;
            rw = (rw - strip_thick).max(0.0);
        } else {
            // Horizontal strip on the top of remaining rect
            let mut cx = rx;
            for &(idx, area) in &areas[cursor..row_end] {
                let item_w = if strip_thick > 0.0 {
                    (area as f32 / strip_thick).max(0.0)
                } else {
                    0.0
                };
                out.push(TreemapRect {
                    x: cx,
                    y: ry,
                    w: item_w.min(rx + rw - cx),
                    h: strip_thick.min(rh),
                    index: idx,
                });
                cx += item_w;
            }
            ry += strip_thick;
            rh = (rh - strip_thick).max(0.0);
        }

        cursor = row_end;
    }

    out
}

fn worst_aspect(sum: f64, max_a: f64, min_a: f64, side: f64) -> f64 {
    if min_a <= 0.0 || sum <= 0.0 || side <= 0.0 {
        return f64::INFINITY;
    }
    let s2 = sum * sum;
    let w2 = side * side;
    ((w2 * max_a) / s2).max(s2 / (w2 * min_a))
}

/// Interactive pure-Rune GPU Hierarchical Expense Treemap.
/// Squarified proportional boxes colored by the warm editorial palette with click-to-drill-down.
pub fn expense_treemap(
    root: &TreemapNode,
    currency: &str,
    p: &Palette,
    width: f32,
    height: f32,
) -> El {
    let w = width.max(320.0);
    let h = height.max(260.0);

    let items: Vec<&TreemapNode> = root
        .children
        .iter()
        .filter(|child| child.value > Decimal::ZERO)
        .collect();

    if items.is_empty() {
        return row()
            .w(w)
            .h(h)
            .center()
            .radius(8.0)
            .fill(p.surface2)
            .child(ui::label(
                "No expenses recorded in the selected period.",
                12.5,
                p.muted,
            ));
    }

    let values: Vec<(usize, f64)> = items
        .iter()
        .enumerate()
        .map(|(i, n)| (i, n.value.to_f64().max(0.0)))
        .collect();
    let rects = squarify_layout(&values, 0.0, 0.0, w, h);
    let colors = editorial_series_colors(p);
    let gap = 3.0_f32;

    let mut box_canvas = el().key("expense-treemap-grid").w(w).h(h);
    for rect in rects {
        let node = items[rect.index];
        let base_color = colors[rect.index % colors.len()];
        let tx = rect.x + gap * 0.5;
        let ty = rect.y + gap * 0.5;
        let tw = (rect.w - gap).max(2.0);
        let th = (rect.h - gap).max(2.0);

        let amt_str = fmt_money(node.value, currency);
        let pct_str = format!("{:.1}%", node.pct);
        let acct = node.account.clone();
        let fill_color = base_color.alpha(if p.dark { 0.24 } else { 0.17 });
        let hover_color = base_color.alpha(if p.dark { 0.36 } else { 0.26 });
        let border_color = base_color.alpha(if p.dark { 0.62 } else { 0.52 });

        let mut tile = col()
            .key(format!("treemap-tile-{}", node.account))
            .role("button")
            .focusable(true)
            .press_on_return()
            .absolute(tx, ty)
            .size(tw, th)
            .padding(if tw >= 96.0 && th >= 56.0 { 10.0 } else { 6.0 })
            .gap(3.0)
            .radius(7.0)
            .fill(fill_color)
            .hover_fill(hover_color)
            .border(1.0, border_color)
            .cursor(Cursor::Pointer)
            .help(format!(
                "{} · {} ({}) - click to drill down",
                node.account, amt_str, pct_str
            ))
            .on_press(move |s: &mut Beans| s.journal_account(acct.clone()));

        if tw >= 116.0 && th >= 60.0 {
            tile = tile
                .child(
                    row()
                        .w_full()
                        .min_w(0.0)
                        .gap(6.0)
                        .center_y()
                        .child(ui::dot(base_color))
                        .child(
                            ui::strong(node.label.clone(), 12.5, p.ink)
                                .truncate()
                                .grow(1.0),
                        )
                        .child(ui::mono(pct_str, 10.5, base_color)),
                )
                .child(ui::mono(amt_str, 12.0, p.ink).truncate());

            // Show top 2 sub-categories inside spacious tiles
            if tw >= 176.0 && th >= 104.0 && !node.children.is_empty() {
                let mut breakdown = col().w_full().min_w(0.0).gap(2.0).mt(4.0);
                let limit = if th >= 148.0 { 3 } else { 2 };
                for sub in node.children.iter().take(limit) {
                    if sub.value <= Decimal::ZERO {
                        continue;
                    }
                    breakdown = breakdown.child(
                        row()
                            .w_full()
                            .min_w(0.0)
                            .gap(4.0)
                            .justify_between()
                            .child(ui::label(sub.label.clone(), 10.0, p.secondary).truncate())
                            .child(ui::mono(
                                fmt_money_value(sub.value, currency),
                                10.0,
                                p.secondary,
                            )),
                    );
                }
                tile = tile.child(breakdown);
            }
        } else if tw >= 72.0 && th >= 36.0 {
            tile = tile
                .child(ui::strong(node.label.clone(), 11.0, p.ink).truncate())
                .child(ui::mono(pct_str, 9.5, base_color));
        } else if tw >= 44.0 && th >= 22.0 {
            tile = tile.child(ui::label(node.label.clone(), 10.0, p.ink).truncate());
        }

        box_canvas = box_canvas.child(tile);
    }

    // Compact bottom legend strip for 1-click access to all categories including small slices
    let mut legend = row().w_full().min_w(0.0).gap(6.0).flex_wrap();
    for (i, node) in items.iter().take(10).enumerate() {
        let color = colors[i % colors.len()];
        let acct = node.account.clone();
        legend = legend.child(
            row()
                .key(format!("treemap-legend-{}", node.account))
                .role("button")
                .focusable(true)
                .press_on_return()
                .h(24.0)
                .px(8.0)
                .gap(5.0)
                .center_y()
                .radius(5.0)
                .fill(p.surface2)
                .hover_fill(p.tint)
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut Beans| s.journal_account(acct.clone()))
                .child(ui::dot(color))
                .child(ui::label(node.label.clone(), 11.0, p.ink))
                .child(ui::mono(format!("{:.1}%", node.pct), 10.0, p.muted)),
        );
    }

    col()
        .key("expense-treemap-root")
        .w(w)
        .gap(10.0)
        .child(box_canvas)
        .child(legend)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_rounded_percentages_at_exact_decimal_boundaries() {
        let d = |value: &str| Decimal::parse_str(value).unwrap();
        assert_eq!(
            fmt_percent(d("0.004999999999"), Decimal::ONE, 0).as_deref(),
            Some("0%")
        );
        assert_eq!(
            fmt_percent(d("0.005"), Decimal::ONE, 0).as_deref(),
            Some("1%")
        );
        assert_eq!(fmt_percent(d("-1"), d("3"), 1).as_deref(), Some("−33.3%"));
        assert_eq!(
            fmt_signed_pct_delta(d("0.000000000001"), d("-0.000000000003")).as_deref(),
            Some("+33.3%")
        );
        assert_eq!(fmt_percent(Decimal::ONE, Decimal::ZERO, 1), None);
    }

    #[test]
    fn rounds_only_cash_to_cents_and_keeps_price_precision() {
        let d = |value: &str| Decimal::parse_str(value).unwrap();
        assert_eq!(fmt_fiat(d("1625100.91835")), "1,625,100.92");
        assert_eq!(fmt_fiat(d("999.995")), "1,000.00");
        assert_eq!(fmt_fiat(d("-0.004999999999")), "0.00");
        assert_eq!(fmt_fiat(d("-0.005")), "−0.01");
        assert_eq!(fmt_fiat(Decimal::ZERO), "0.00");
        assert_eq!(fmt_money_signed(d("0.004"), "USD"), "USD 0.00");
        assert_eq!(fmt_money(d("-12.345"), "USD"), "−USD 12.35");
        assert_eq!(fmt_money_value(d("210.6"), "USD"), "210.60");
        assert_eq!(fmt_money_value(d("210.6"), "LOCAL"), "210.6");
        assert_eq!(fmt_money_value(d("0.00012345"), "XAU"), "0.00012345");
        assert_eq!(fmt_money(d("0.0123456789"), "VTSAX"), "VTSAX 0.0123456789");
        assert_eq!(
            fmt_money_signed(d("0.0123456789"), "VTSAX"),
            "+VTSAX 0.0123456789"
        );
        assert_eq!(fmt_price(d("0.00012345"), "USD"), "0.00012345 USD");
        assert_eq!(
            fmt_exact_amount(&Amount {
                number: d("-1200.0123"),
                commodity: "USD".into(),
            }),
            "−1,200.0123 USD"
        );
    }

    #[test]
    fn formats_signed_mantissa_extremes_without_rescaling_overflow() {
        assert_eq!(
            fmt_fiat(Decimal::new(i128::MAX, 0).unwrap()),
            "170,141,183,460,469,231,731,687,303,715,884,105,727.00"
        );
        assert_eq!(
            fmt_fiat(Decimal::new(i128::MIN, 0).unwrap()),
            "−170,141,183,460,469,231,731,687,303,715,884,105,728.00"
        );
        assert_eq!(
            fmt_fiat(Decimal::new(i128::MAX, 3).unwrap()),
            "170,141,183,460,469,231,731,687,303,715,884,105.73"
        );
        assert_eq!(
            fmt_fiat(Decimal::new(i128::MIN, 3).unwrap()),
            "−170,141,183,460,469,231,731,687,303,715,884,105.73"
        );
    }

    #[test]
    fn both_axes_render_tick_text_in_secondary_colour_in_both_themes() {
        for dark in [false, true] {
            let palette = Palette::new(dark);
            let mut rt = rune::Runtime::new(
                palette,
                |p, _| {
                    let scale = AxisScale {
                        lo: 0.0,
                        hi: 100.0,
                        ticks: vec![0.0, 100.0],
                    };
                    col()
                        .child(y_axis_column("test", &scale, 60.0, 80.0, 10.0, 10.0, p))
                        .child(x_axis_row("test", &[(0.0, "Jan".into())], 60.0, 100.0, p))
                },
                (200.0, 120.0),
                rune::Env::new(dark, 1.0),
            );
            rt.frame(0.0);
            let elements = rt.elements();
            for label in ["100", "Jan"] {
                let tick = elements
                    .iter()
                    .find(|el| el.text.as_deref() == Some(label))
                    .unwrap_or_else(|| panic!("missing tick {label} in dark={dark}"));
                assert_eq!(
                    tick.text_color,
                    Some(palette.secondary),
                    "tick {label} in dark={dark}"
                );
            }
        }
    }
}
