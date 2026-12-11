use std::{borrow::Cow, cell::RefCell, collections::BTreeMap, rc::Rc};

use chrono::NaiveDate;
use openbeans_core::{Decimal, Entry, HoldingLot, Ledger, PriceMap};
use openbeans_store::ConversionMode;
use rune::{Color, Cursor, El, GrowthSpec, col, row};

use crate::{
    charts::{
        fmt_money_value, fmt_money_value_signed, fmt_price, fmt_signed_pct_delta, price_timeline,
    },
    state::Beans,
    theme::Palette,
    ui::{badge, button, card, count, label, mono, scroll, strong},
};

const ROW_H: f32 = 46.0;
const RULE: [f32; 4] = [0.0, 0.0, 1.0, 0.0];
const LOT_SCROLL: &str = "holdings-lot-scroll";
const CHIP_W: f32 = 76.0;

type PricePoint = (NaiveDate, Decimal);
type Series = Vec<PricePoint>;
type Quotes = BTreeMap<String, Series>;
type Histories = BTreeMap<String, Quotes>;
type SnapshotKey = (u64, NaiveDate, String);
type HistoryKey = (u64, NaiveDate, NaiveDate);

#[derive(Default)]
pub struct HoldingsUi {
    commodity: Option<String>,
    quote: Option<String>,
    hovered: Option<(HistoryKey, usize)>,
    cache: RefCell<Cache>,
}

impl HoldingsUi {
    pub(crate) fn select(&mut self, commodity: &str) {
        if self.commodity.as_deref() != Some(commodity) {
            self.commodity = Some(commodity.to_owned());
            self.quote = None;
            self.hovered = None;
        }
    }
}

#[derive(Default)]
struct Cache {
    histories: Option<(u64, Rc<Histories>)>,
    snapshot: Option<(SnapshotKey, Rc<Snapshot>)>,
}

#[derive(Clone, Copy)]
struct Mark {
    value: Decimal,
    date: Option<NaiveDate>,
}

impl Mark {
    fn at(prices: &PriceMap, commodity: &str, quote: &str, through: NaiveDate) -> Option<Self> {
        if commodity == quote {
            return Some(Self {
                value: Decimal::ONE,
                date: None,
            });
        }
        prices
            .series(commodity, quote)?
            .range(..=through)
            .next_back()
            .map(|(&date, &value)| Self {
                value,
                date: Some(date),
            })
    }
}

struct Commodity {
    name: String,
    mark: Option<Mark>,
    has_known_profit: bool,
}

struct ValuedLot {
    lot: HoldingLot,
    commodity: usize,
    price_value: Option<Decimal>,
    basis: Basis,
    profit: Option<Decimal>,
}

#[derive(Clone, Copy)]
enum Basis {
    NotRecorded,
    Unavailable,
    Known {
        native: Decimal,
        reporting: Option<Decimal>,
    },
}

impl Basis {
    fn of(lot: &HoldingLot, prices: &PriceMap, currency: &str) -> Self {
        match (lot.cost_basis(), lot.cost_currency.as_deref()) {
            (Ok(Some(native)), Some(quote)) => Self::Known {
                native,
                reporting: if quote == currency {
                    Some(native)
                } else {
                    prices
                        .get(quote, currency, lot.acq_date)
                        .and_then(|fx| native.mul_rounded_to_max_scale(fx).ok())
                },
            },
            (Err(_), _) => Self::Unavailable,
            _ => Self::NotRecorded,
        }
    }

    fn reporting(self) -> Option<Decimal> {
        match self {
            Self::Known { reporting, .. } => reporting,
            _ => None,
        }
    }
}

#[derive(Default)]
struct Sum {
    total: Option<Decimal>,
    covered: usize,
}

impl Sum {
    fn add(&mut self, value: Decimal) {
        self.total = if self.covered == 0 {
            Some(value)
        } else {
            self.total.and_then(|total| total.checked_add(value).ok())
        };
        self.covered += 1;
    }
}

#[derive(Default)]
struct Summary {
    market: Sum,
    cost: Sum,
    profit: Sum,
    matched_cost: Sum,
    priced: usize,
}

struct Snapshot {
    lots: Vec<ValuedLot>,
    commodities: Vec<Commodity>,
    summary: Summary,
}

impl Snapshot {
    fn from_lots(
        mut holdings: Vec<HoldingLot>,
        prices: &PriceMap,
        currency: &str,
        date: NaiveDate,
    ) -> Self {
        holdings.sort_by(|a, b| {
            a.commodity
                .cmp(&b.commodity)
                .then_with(|| a.account.cmp(&b.account))
                .then_with(|| b.acq_date.cmp(&a.acq_date))
        });
        let mut lots = Vec::with_capacity(holdings.len());
        let mut commodities: Vec<Commodity> = Vec::new();
        let mut summary = Summary::default();
        for lot in holdings {
            if commodities
                .last()
                .is_none_or(|previous| previous.name != lot.commodity)
            {
                let mark = Mark::at(prices, &lot.commodity, currency, date);
                summary.priced += usize::from(mark.is_some());
                commodities.push(Commodity {
                    name: lot.commodity.clone(),
                    mark,
                    has_known_profit: false,
                });
            }
            let commodity = commodities.len() - 1;
            let price_value = commodities[commodity]
                .mark
                .and_then(|mark| lot.units.mul_rounded_to_max_scale(mark.value).ok());
            let basis = Basis::of(&lot, prices, currency);
            let converted = basis.reporting();
            let profit = price_value
                .zip(converted)
                .and_then(|(market, cost)| market.checked_sub(cost).ok());
            if let Some(value) = price_value {
                summary.market.add(value);
            }
            if let Some(value) = converted {
                summary.cost.add(value);
                if let Some(profit) = profit {
                    commodities[commodity].has_known_profit = true;
                    summary.profit.add(profit);
                    summary.matched_cost.add(value);
                }
            }
            lots.push(ValuedLot {
                lot,
                commodity,
                price_value,
                basis,
                profit,
            });
        }
        Self {
            lots,
            commodities,
            summary,
        }
    }

    fn selection<'a>(
        &'a self,
        chosen: Option<&str>,
        histories: &Histories,
        reporting: &str,
    ) -> Option<&'a Commodity> {
        if let Some(chosen) = chosen
            && let Ok(i) = self
                .commodities
                .binary_search_by(|item| item.name.as_str().cmp(chosen))
        {
            return self.commodities.get(i);
        }
        // Open on a costed, priced lot when possible; a traded instrument gives the
        // valuation and timeline more context than a cash exchange-rate series.
        self.commodities
            .iter()
            .find(|commodity| {
                commodity.has_known_profit
                    && histories
                        .get(&commodity.name)
                        .and_then(|quotes| quotes.get(reporting))
                        .is_some_and(|points| points.len() > 1)
            })
            .or_else(|| {
                self.commodities
                    .iter()
                    .find(|asset| histories.contains_key(&asset.name))
            })
            .or_else(|| self.commodities.first())
    }
}

fn price_histories(ledger: &Ledger) -> Histories {
    let mut histories: Histories = BTreeMap::new();
    for entry in &ledger.entries {
        if let Entry::Price(price) = entry {
            histories
                .entry(price.commodity.clone())
                .or_default()
                .entry(price.amount.commodity.clone())
                .or_default()
                .push((price.date, price.amount.number));
        }
    }
    histories
}

fn period_prices(
    points: &[PricePoint],
    from: NaiveDate,
    to: NaiveDate,
) -> (&[PricePoint], Option<PricePoint>) {
    let (before, remaining) = points.split_at(points.partition_point(|&(date, _)| date < from));
    let end = remaining.partition_point(|&(date, _)| date <= to);
    (&remaining[..end], before.last().copied())
}

fn materialize(s: &Beans, date: NaiveDate) -> (Rc<Snapshot>, Rc<Histories>) {
    let mut cache = s.holdings.cache.borrow_mut();
    let revision = s.data.revision;
    if cache
        .histories
        .as_ref()
        .is_none_or(|(source, _)| *source != revision)
    {
        cache.histories = Some((revision, Rc::new(price_histories(&s.data.ledger))));
    }
    let currency = s.active_currency().to_owned();
    let key = (revision, date, currency.clone());
    if cache
        .snapshot
        .as_ref()
        .is_none_or(|(source, _)| *source != key)
    {
        // Every period ends on the ledger's final date. Closing lots are also in the warm cache.
        let ledger = &s.data.ledger;
        let snapshot =
            Snapshot::from_lots(ledger.holdings.clone(), &ledger.prices, &currency, date);
        cache.snapshot = Some((key, Rc::new(snapshot)));
    }
    let (_, snapshot) = cache.snapshot.as_ref().expect("snapshot filled");
    let (_, histories) = cache.histories.as_ref().expect("price history filled");
    (snapshot.clone(), histories.clone())
}

pub fn view(s: &Beans, p: &Palette, width: f32) -> El {
    let (from, date) = s.window();
    let inset = if width >= 620.0 { 24.0 } else { 14.0 };
    let usable = (width - 2.0 * inset).max(0.0);
    let (snapshot, histories) = materialize(s, date);
    let currency = s.active_currency();
    let selected = snapshot.selection(s.holdings.commodity.as_deref(), &histories, currency);
    let (mode_subtitle, mode_badge) = match &s.conversion {
        ConversionMode::Market(ccy) => (
            format!("Open lots valued at last recorded market prices in {ccy}."),
            None,
        ),
        ConversionMode::AtCost(ccy) => (
            format!("Showing historical cost basis focus in {ccy} alongside recorded market lots."),
            Some(badge(
                format!("At Cost ({ccy})"),
                p.amber,
                p.amber.alpha(0.16),
            )),
        ),
        ConversionMode::Units => (
            "Showing raw commodity units across open lots (valuation totals shown in operating currency for reference)."
                .to_owned(),
            Some(badge("Units Mode", p.blue, p.blue.alpha(0.16))),
        ),
    };
    let header = row()
        .w_full()
        .center_y()
        .gap(12.0)
        .flex_wrap()
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(4.0)
                .child(
                    row()
                        .gap(8.0)
                        .center_y()
                        .child(strong("Holdings & prices", 27.0, p.ink))
                        .children(mode_badge),
                )
                .child(label(mode_subtitle, 12.0, p.secondary).wrap()),
        )
        .child(
            col()
                .gap(4.0)
                .child(strong("VALUATION DATE", 10.0, p.muted))
                .child(mono(format!("{date} · {currency}"), 11.0, p.secondary)),
        );
    col()
        .key("holdings-workspace")
        .w_full()
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .padding(inset)
        .gap(12.0)
        .child(header)
        .child(kpis(&snapshot, currency, p, usable))
        .child(lot_table(s, &snapshot, selected, date, p, usable))
        .child(history(
            s,
            &snapshot,
            (from, date),
            selected,
            &histories,
            p,
            usable,
        ))
}

fn kpis(s: &Snapshot, currency: &str, p: &Palette, width: f32) -> El {
    let totals = &s.summary;
    let total_lots = s.lots.len();
    let market = amount_kpi(
        p,
        "TOTAL MARKET VALUE",
        &totals.market,
        total_lots,
        currency,
        "All lots valued",
    );
    let cost = amount_kpi(
        p,
        "TOTAL COST BASIS",
        &totals.cost,
        total_lots,
        currency,
        "Acquisition-date basis",
    );
    let pnl_note = if totals.profit.covered == 0 {
        "Price and basis required".into()
    } else {
        let coverage = format!(
            "{} of {} lots",
            count(totals.profit.covered),
            count(total_lots)
        );
        let percent = totals
            .profit
            .total
            .zip(totals.matched_cost.total)
            .and_then(|(profit, basis)| fmt_signed_pct_delta(profit, basis));
        match percent {
            Some(rate) => format!("{rate} · {coverage}"),
            None => coverage,
        }
    };
    let pnl = metric(
        p,
        "UNREALIZED P&L",
        total_amount(&totals.profit, currency, true),
        pnl_note,
        totals.profit.total.map_or(p.muted, |v| value_color(v, p)),
        if totals.profit.covered < total_lots {
            p.amber
        } else {
            p.secondary
        },
    )
    .help("Market value minus cost basis for lots that have both, in the operating currency");
    let unpriced = s.commodities.len() - totals.priced;
    let unpriced_text = format!("{} unpriced", count(unpriced));
    let warning = if unpriced > 0 {
        badge(unpriced_text, p.amber, p.amber.alpha(0.13))
    } else {
        mono(unpriced_text, 10.0, p.muted)
    };
    let coverage = metric_frame(
        p,
        "PRICE COVERAGE",
        format!("{} priced", count(totals.priced)),
        p.ink,
    )
    .child(row().child(warning))
    .help("Number of held commodities with a recorded price on or before the valuation date");
    let pair = |a, b| row().w_full().gap(10.0).child(a).child(b);
    if width >= 660.0 {
        row()
            .w_full()
            .gap(10.0)
            .child(market)
            .child(cost)
            .child(pnl)
            .child(coverage)
    } else {
        col()
            .w_full()
            .gap(8.0)
            .child(pair(market, cost))
            .child(pair(pnl, coverage))
    }
}

fn amount_kpi(
    p: &Palette,
    title: &str,
    sum: &Sum,
    lots: usize,
    currency: &str,
    complete: &str,
) -> El {
    let note = if lots == 0 {
        "No open lots".into()
    } else if sum.covered == lots {
        complete.into()
    } else if sum.covered == 0 {
        format!("{} of {} lots known", count(0), count(lots))
    } else {
        format!("Subtotal · {} of {} lots", count(sum.covered), count(lots))
    };
    metric(
        p,
        title,
        total_amount(sum, currency, false),
        note,
        if sum.total.is_some() { p.ink } else { p.muted },
        if sum.covered < lots {
            p.amber
        } else {
            p.secondary
        },
    )
}

fn total_amount(sum: &Sum, currency: &str, signed: bool) -> String {
    sum.total.map_or_else(
        || "Unavailable".into(),
        |value| {
            let figure = if signed {
                fmt_money_value_signed(value, currency)
            } else {
                fmt_money_value(value, currency)
            };
            format!("{figure} {currency}")
        },
    )
}

fn metric(
    p: &Palette,
    title: &str,
    figure: String,
    note: String,
    figure_color: Color,
    note_color: Color,
) -> El {
    let detail = format!("{title}: {figure} · {note}");
    metric_frame(p, title, figure, figure_color)
        .help(detail)
        .child(
            row()
                .h(18.0)
                .center_y()
                .child(mono(note, 10.0, note_color).truncate()),
        )
}

fn metric_frame(p: &Palette, title: &str, figure: String, figure_color: Color) -> El {
    col()
        .grow(1.0)
        .min_w(0.0)
        .radius(8.0)
        .fill(p.surface)
        .border(1.0, p.hairline)
        .padding(12.0)
        .gap(4.0)
        .child(strong(title, 10.0, p.secondary).truncate())
        .child(strong(figure, 20.0, figure_color).truncate())
}

#[derive(Clone, Copy)]
struct Tracks {
    width: f32,
    widths: [f32; 7],
    inset: f32,
    gap: f32,
}

impl Tracks {
    fn new(width: f32) -> Self {
        let width = width.max(682.0);
        if width >= 900.0 {
            Self {
                width,
                widths: [82.0, 94.0, 108.0, 116.0, 116.0, 116.0, 116.0],
                inset: 16.0,
                gap: 8.0,
            }
        } else {
            Self {
                width,
                widths: [64.0, 66.0, 76.0, 83.0, 87.0, 86.0, 88.0],
                inset: 10.0,
                gap: 5.0,
            }
        }
    }

    fn row(self) -> El {
        row().w_full().px(self.inset).gap(self.gap).center_y()
    }
}

fn lot_table(
    s: &Beans,
    snapshot: &Rc<Snapshot>,
    selected: Option<&Commodity>,
    date: NaiveDate,
    p: &Palette,
    width: f32,
) -> El {
    let tracks = Tracks::new(width);
    let header = row()
        .w_full()
        .center_y()
        .gap(8.0)
        .px(12.0)
        .h(36.0)
        .border_sides(RULE, p.hairline)
        .child(
            strong("Holdings & cost lots", 13.0, p.ink)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        )
        .child(mono(
            format!(
                "{} lots · {} commodities",
                count(snapshot.lots.len()),
                count(snapshot.commodities.len())
            ),
            10.0,
            p.muted,
        ));
    let container = col()
        .w_full()
        .grow(1.0)
        .min_h(140.0)
        .min_w(0.0)
        .radius(10.0)
        .fill(p.surface)
        .border(1.0, p.hairline)
        .child(header);
    if snapshot.lots.is_empty() {
        return container.child(
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .center()
                .padding(12.0)
                .gap(4.0)
                .child(strong("No open holdings", 14.0, p.ink))
                .child(
                    label(
                        "No non-operating-currency positions were held on this date.",
                        12.0,
                        p.secondary,
                    )
                    .wrap(),
                ),
        );
    }
    let data = snapshot.clone();
    let selected = selected.map(|commodity| commodity.name.clone());
    let palette = *p;
    let currency = s.data.currency.clone();
    let virtual_lots = col()
        .key("holding-lots")
        .w_full()
        .growth(GrowthSpec::default())
        .virtual_rows::<Beans>(
            snapshot.lots.len(),
            ROW_H,
            |_, i| Cow::Owned(format!("holding-lot-{i}")),
            move |_, i| {
                lot_row(
                    &data,
                    &data.lots[i],
                    selected.as_deref(),
                    &currency,
                    &palette,
                    tracks,
                )
            },
        )
        .virtual_rows_version((s.data.revision, date));
    let body = col()
        .w(tracks.width)
        .min_w(tracks.width)
        .h_full()
        .min_h(0.0)
        .child(lot_header(p, tracks, &s.data.currency))
        .child(scroll(p, LOT_SCROLL, virtual_lots));
    let port = row()
        .key("holding-table-horizontal")
        .w_full()
        .min_w(0.0)
        .grow(1.0)
        .min_h(0.0);
    container.child(if width < tracks.width {
        port.scroll_x().child(body)
    } else {
        port.child(body)
    })
}

fn lot_header(p: &Palette, tracks: Tracks, currency: &str) -> El {
    let numeric = |name, index| {
        right(
            strong(name, 9.0, p.secondary).truncate(),
            tracks.widths[index],
        )
    };
    tracks
        .row()
        .h(28.0)
        .fill(p.surface2)
        .border_sides(RULE, p.hairline)
        .child(
            strong("COMMODITY", 9.0, p.secondary)
                .w(tracks.widths[0])
                .truncate(),
        )
        .child(
            strong("ACCOUNT / ACQUIRED", 9.0, p.secondary)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .child(numeric("UNITS", 1))
        .child(numeric("UNIT COST", 2))
        .child(numeric("COST BASIS", 3))
        .child(numeric("LATEST PRICE", 4))
        .child(numeric("MARKET VALUE", 5).help(format!("Market value in {currency}")))
        .child(numeric("UNREALIZED P&L", 6).help(format!("Unrealized P&L in {currency}")))
}

fn lot_row(
    snapshot: &Snapshot,
    value: &ValuedLot,
    selected: Option<&str>,
    currency: &str,
    p: &Palette,
    tracks: Tracks,
) -> El {
    let lot = &value.lot;
    let commodity = &snapshot.commodities[value.commodity];
    let active = selected == Some(commodity.name.as_str());
    let quote = lot.cost_currency.as_deref();
    let unit = match (lot.cost_unit, quote) {
        (Some(unit), Some(quote)) => num_cell(
            p,
            unit.format_display(0),
            Some(quote.to_owned()),
            tracks.widths[2],
            p.secondary,
        ),
        _ if lot.cost_total.is_some() => missing("Total cost", tracks.widths[2], p.muted),
        _ => missing("No basis", tracks.widths[2], p.amber),
    };
    let basis = match (value.basis, quote) {
        (Basis::Known { native, reporting }, Some(quote)) => {
            let figure = fmt_money_value(native, quote);
            let w = tracks.widths[3];
            if reporting.is_some() {
                num_cell(p, figure, Some(quote.to_owned()), w, p.ink)
            } else {
                num_cell(
                    p,
                    figure,
                    Some(format!("{quote} · FX unavailable")),
                    w,
                    p.amber,
                )
                .help(format!(
                    "Cost basis: {native} {quote}; conversion to {currency} unavailable on {}",
                    lot.acq_date
                ))
            }
        }
        (Basis::Unavailable, _) => missing("Unavailable", tracks.widths[3], p.amber),
        _ => missing("No basis", tracks.widths[3], p.amber),
    };
    let price = commodity.mark.map_or_else(
        || missing("No price", tracks.widths[4], p.amber),
        |mark| {
            num_cell(
                p,
                mark.value.format_display(0),
                Some(
                    mark.date
                        .map_or_else(|| currency.to_owned(), |date| format!("{date}")),
                ),
                tracks.widths[4],
                p.ink,
            )
            .help(mark.date.map_or_else(
                || format!("At par in {currency}"),
                |date| format!("{} {currency} on {date}", mark.value),
            ))
        },
    );
    let market = value.price_value.map_or_else(
        || missing("Unavailable", tracks.widths[5], p.muted),
        |v| {
            num_cell(
                p,
                fmt_money_value(v, currency),
                None,
                tracks.widths[5],
                p.ink,
            )
        },
    );
    let profit = value.profit.map_or_else(
        || missing("Unavailable", tracks.widths[6], p.muted),
        |v| {
            num_cell(
                p,
                fmt_money_value_signed(v, currency),
                None,
                tracks.widths[6],
                value_color(v, p),
            )
        },
    );
    let name = commodity.name.clone();
    tracks
        .row()
        .h(ROW_H)
        .border_sides(RULE, p.hairline)
        .fill(if active { p.tint } else { p.surface })
        .hover(p.surface2)
        .cursor(Cursor::Pointer)
        .focusable(true)
        .press_on_return()
        .focus_ring(1.0, 0.0, p.blue)
        .checked(active)
        .label(format!("Show {} prices, {}", name, lot.account))
        .on_press(move |s: &mut Beans| s.holdings.select(&name))
        .child(
            strong(&commodity.name, 12.0, if active { p.accent } else { p.ink })
                .w(tracks.widths[0])
                .truncate(),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .help(lot.account.clone())
                .child(label(&lot.account, 11.0, p.ink).truncate())
                .child(mono(lot.acq_date.to_string(), 9.0, p.muted)),
        )
        .child(num_cell(
            p,
            lot.units.format_display(0),
            None,
            tracks.widths[1],
            p.ink,
        ))
        .child(unit)
        .child(basis)
        .child(price)
        .child(market)
        .child(profit)
}

fn history(
    s: &Beans,
    snapshot: &Rc<Snapshot>,
    (from, to): (NaiveDate, NaiveDate),
    selected: Option<&Commodity>,
    histories: &Histories,
    p: &Palette,
    width: f32,
) -> El {
    let panel = card(p).w_full().min_w(0.0).gap(7.0);
    let period = mono(format!("{from} to {to}"), 10.0, p.secondary);
    let Some(selected) = selected else {
        return panel
            .child(strong("Price history", 15.0, p.ink))
            .child(period)
            .child(
                label(
                    "When holdings are available, select a lot to view its price history.",
                    12.0,
                    p.secondary,
                )
                .wrap(),
            );
    };
    let commodity = selected.name.as_str();
    let reporting = s.data.currency.as_str();
    let quotes = histories.get(commodity);
    let series = quotes.and_then(|quotes| {
        s.holdings
            .quote
            .as_deref()
            .and_then(|q| quotes.get_key_value(q))
            .or_else(|| quotes.get_key_value(reporting))
            .or_else(|| quotes.first_key_value())
    });
    let (quote, all_points) = series.map_or((reporting, &[][..]), |(quote, points)| {
        (quote.as_str(), points.as_slice())
    });
    let (points, previous) = period_prices(all_points, from, to);
    let marks = if points.len() == 1 { "mark" } else { "marks" };
    let mut header = row()
        .w_full()
        .center_y()
        .gap(6.0)
        .flex_wrap()
        .child(strong("Price history", 15.0, p.ink).grow(1.0).min_w(0.0))
        .child(period)
        .child(
            mono(
                format!("{commodity} / {quote} · {} {marks}", count(points.len())),
                10.0,
                p.secondary,
            )
            .help("Price change is measured from the first recorded mark in this period"),
        );
    if let Some(quotes) = quotes
        && quotes.len() > 1
    {
        let next = quotes
            .keys()
            .find(|choice| choice.as_str() > quote)
            .or_else(|| quotes.keys().next());
        if let Some(next) = next {
            let next = next.clone();
            header = header.child(
                button(p, "history-quote", format!("Quote: {quote} ›"), false)
                    .help("Choose the next quote currency in this commodity's price history")
                    .on_press(move |s: &mut Beans| {
                        s.holdings.quote = Some(next.clone());
                        s.holdings.hovered = None;
                    }),
            );
        }
    }
    let revision = s.data.revision;
    let chart = match points {
        [] => {
            let message = match previous {
                Some((date, value)) => format!(
                    "No prices recorded in this period. Latest before the period: 1 {commodity} = {} on {date}.",
                    fmt_price(value, quote)
                ),
                None => "No prices recorded in or before this period.".into(),
            };
            label(message, 12.0, p.secondary).wrap()
        }
        [(date, value)] => col()
            .gap(4.0)
            .child(
                mono(
                    format!("{date} · 1 {commodity} = {}", fmt_price(*value, quote)),
                    12.0,
                    p.ink,
                )
                .wrap(),
            )
            .child(
                label(
                    "A return needs two prices within this period.",
                    12.0,
                    p.secondary,
                )
                .wrap(),
            ),
        _ => {
            let key = (revision, from, to);
            let hovered = s
                .holdings
                .hovered
                .filter(|(source, _)| *source == key)
                .map(|(_, i)| i);
            price_timeline(
                commodity,
                quote,
                points,
                p,
                (width - 36.0).max(0.0),
                hovered,
                move |s, index| {
                    s.holdings.hovered = index.map(|i| (key, i));
                },
            )
        }
    };
    panel
        .child(header)
        .child(commodity_strip(
            snapshot,
            (revision, to, s.active_currency().to_owned()),
            commodity,
            p,
        ))
        .child(chart)
}

fn commodity_strip(snapshot: &Rc<Snapshot>, version: SnapshotKey, active: &str, p: &Palette) -> El {
    let data = snapshot.clone();
    let selected = active.to_owned();
    let p = *p;
    row()
        .key("holding-commodities")
        .w_full()
        .min_w(0.0)
        .h(30.0)
        .scroll_x()
        .child(
            row()
                .key("holding-commodity-options")
                .h_full()
                .virtual_cols::<Beans>(
                    snapshot.commodities.len(),
                    CHIP_W,
                    |_, i| Cow::Owned(format!("commodity-{i}")),
                    move |_, i| {
                        let commodity = &data.commodities[i];
                        let active = commodity.name == selected;
                        let name = commodity.name.clone();
                        row().w(CHIP_W).h_full().pr(4.0).center_y().child(
                            row()
                                .w_full()
                                .min_w(0.0)
                                .h(26.0)
                                .center()
                                .px(5.0)
                                .radius(5.0)
                                .fill(if active { p.tint } else { p.surface2 })
                                .hover_fill(p.edge)
                                .border(
                                    1.0,
                                    if active {
                                        p.accent.alpha(0.5)
                                    } else {
                                        p.hairline
                                    },
                                )
                                .cursor(Cursor::Pointer)
                                .focusable(true)
                                .press_on_return()
                                .focus_ring(1.0, 0.0, p.blue)
                                .checked(active)
                                .help(name.clone())
                                .child(
                                    strong(
                                        &name,
                                        11.0,
                                        if active { p.accent } else { p.secondary },
                                    )
                                    .truncate(),
                                )
                                .on_press(move |s: &mut Beans| s.holdings.select(&name)),
                        )
                    },
                )
                .virtual_rows_version(version),
        )
}

fn right(e: El, w: f32) -> El {
    row().w(w).min_w(0.0).center_y().justify_end().child(e)
}

fn missing(text: &'static str, w: f32, color: Color) -> El {
    right(label(text, 10.0, color).truncate(), w)
}

fn num_cell(p: &Palette, figure: String, note: Option<String>, w: f32, color: Color) -> El {
    let help = note
        .as_ref()
        .map_or_else(|| figure.clone(), |note| format!("{figure} · {note}"));
    let mut cell = col()
        .w(w)
        .min_w(0.0)
        .items_end()
        .justify_center()
        .gap(1.0)
        .help(help)
        .child(mono(figure, 11.0, color).truncate());
    if let Some(note) = note {
        cell = cell.child(mono(note, 9.0, p.secondary).truncate());
    }
    cell
}

fn value_color(value: Decimal, p: &Palette) -> Color {
    match value.cmp(&Decimal::ZERO) {
        std::cmp::Ordering::Greater => p.green,
        std::cmp::Ordering::Less => p.red,
        std::cmp::Ordering::Equal => p.secondary,
    }
}

#[cfg(test)]
mod tests {
    use openbeans_core::{book, holdings_at, parse_text};

    use super::*;

    #[test]
    fn valuation_uses_as_of_marks_and_acquisition_fx_without_inventing_basis() {
        let source = r#"
option "operating_currency" "USD"
2024-01-01 open Assets:Portfolio
2024-01-01 open Equity:Opening
2024-01-01 price EUR 0.9 USD
2024-01-02 * "Buy"
  Assets:Portfolio 2 AAPL {10 EUR}
  Equity:Opening -20 EUR
2024-01-03 * "Receive units with no cost"
  Assets:Portfolio 3 GIFT
  Equity:Opening -3 GIFT
2024-01-04 * "Buy without a market quote"
  Assets:Portfolio 1 PRIVATE {5 USD}
  Equity:Opening -5 USD
2024-01-20 price AAPL 15.12345 USD
2024-01-20 price GIFT 2 USD
2024-02-01 price EUR 2 USD
2024-02-20 price AAPL 200 USD
2024-02-20 price PRIVATE 100 USD
2024-02-21 * "Later purchase"
  Assets:Portfolio 4 AAPL {40 USD}
  Equity:Opening -160 USD
"#;
        let mut ledger = parse_text("valuation.beancount", source);
        book(&mut ledger);
        let as_of = NaiveDate::from_ymd_opt(2024, 2, 2).unwrap();
        let value = Snapshot::from_lots(holdings_at(&ledger, as_of), &ledger.prices, "USD", as_of);
        let aapl = &value.lots[0];
        let gift = &value.lots[1];
        let private = &value.lots[2];
        assert_eq!(value.lots.len(), 3);
        assert_eq!(aapl.lot.units, Decimal::from(2));
        assert_eq!(
            value.commodities[aapl.commodity].mark.unwrap().date,
            NaiveDate::from_ymd_opt(2024, 1, 20)
        );
        assert_eq!(
            aapl.price_value,
            Some(Decimal::parse_str("30.2469").unwrap())
        );
        let histories = price_histories(&ledger);
        let from = NaiveDate::from_ymd_opt(2024, 2, 1).unwrap();
        let (points, previous) = period_prices(&histories["AAPL"]["USD"], from, as_of);
        assert!(points.is_empty());
        assert_eq!(
            previous,
            Some((
                NaiveDate::from_ymd_opt(2024, 1, 20).unwrap(),
                Decimal::parse_str("15.12345").unwrap(),
            ))
        );
        assert_eq!(aapl.basis.reporting(), Some(Decimal::from(18)));
        assert!(matches!(gift.basis, Basis::NotRecorded));
        assert!(value.commodities[private.commodity].mark.is_none());
        assert_eq!(
            value.summary.market.total,
            Some(Decimal::parse_str("36.2469").unwrap())
        );
        assert_eq!(value.summary.cost.total, Some(Decimal::from(23)));
        assert_eq!(
            value.summary.profit.total,
            Some(Decimal::parse_str("12.2469").unwrap())
        );
        assert_eq!(value.summary.matched_cost.total, Some(Decimal::from(18)));
        assert_eq!(
            total_amount(&value.summary.market, "USD", false),
            "36.25 USD"
        );
        assert_eq!(
            total_amount(&value.summary.profit, "USD", true),
            "+12.25 USD"
        );
    }

    #[test]
    fn price_period_bounds_the_first_and_last_marks_used_for_returns() {
        let date = |day| NaiveDate::from_ymd_opt(2024, 2, day).unwrap();
        let series = [
            (date(2), Decimal::from(5)),
            (date(4), Decimal::from(80)),
            (date(6), Decimal::from(100)),
            (date(9), Decimal::from(900)),
        ];

        let (points, previous) = period_prices(&series, date(4), date(6));
        assert_eq!(points, &series[1..3]);
        assert_eq!(previous, Some(series[0]));

        let (points, previous) = period_prices(&series, date(1), date(4));
        assert_eq!(points, &series[..2]);
        assert_eq!(previous, None);

        let (points, _) = period_prices(&series, date(3), date(5));
        assert_eq!(points, &series[1..2]);
        let (points, previous) = period_prices(&series, date(1), date(1));
        assert!(points.is_empty());
        assert_eq!(previous, None);
    }
}
