use std::collections::BTreeMap;

use market_participants_connector::{error::MarketParticipantError, market::error::MarketError};
use market_participants_model::{
    decimal::{Fraction, Price, Quantity, Ratio, Tick, UnixMillis},
    outcome::OutcomeLegRef,
    prediction::{
        PredictionBookLevel, PredictionBookLevelChange, PredictionOrderBook,
        PredictionOrderBookUpdate,
    },
};
use smol_str::{SmolStr, format_smolstr};

use crate::config::{DEFAULT_ORDER_BOOK_GROUPING, GROUPING_MULTIPLIERS};

const FRACTION_SCALE: u128 = Fraction::ONE.ratio().inner();
const CENT_TICK_INNER: u128 = 10_000_000_000_000_000;
const MISSING_BOOK_FRAGMENT: &str = "No orderbook exists";

#[derive(Clone, Debug, PartialEq)]
pub struct GroupedBookLevel {
    pub price: Fraction,
    pub size: Quantity,
    pub total: Quantity,
    pub depth_ratio: f32,
    pub price_text: SmolStr,
    pub size_text: SmolStr,
    pub total_text: SmolStr,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GroupedPredictionBook {
    pub asks: Vec<GroupedBookLevel>,
    pub bids: Vec<GroupedBookLevel>,
    pub last: Option<Fraction>,
    pub last_text: Option<SmolStr>,
    pub spread: Option<Fraction>,
    pub spread_text: Option<SmolStr>,
    pub tick: Tick,
    pub best_bid: Option<Fraction>,
    pub best_ask: Option<Fraction>,
    pub is_empty: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BookSide {
    Ask,
    Bid,
}

pub struct PredictionBookState {
    tick: Tick,
    bids: BTreeMap<Fraction, Quantity>,
    asks: BTreeMap<Fraction, Quantity>,
    last_trade: Option<Fraction>,
    timestamp: UnixMillis,
}

impl PredictionBookState {
    pub fn from_snapshot(book: &PredictionOrderBook) -> Self {
        Self {
            tick: book.tick_size,
            bids: collect_levels(&book.bids),
            asks: collect_levels(&book.asks),
            last_trade: book.last_trade_price,
            timestamp: book.timestamp,
        }
    }

    pub fn apply(&mut self, update: &PredictionOrderBookUpdate) -> bool {
        let timestamp = update_timestamp(update);
        let ordered = match update {
            PredictionOrderBookUpdate::Replace { .. } => {
                self.timestamp == 0 || timestamp > self.timestamp
            }
            PredictionOrderBookUpdate::Levels { .. }
            | PredictionOrderBookUpdate::TickSize { .. }
            | PredictionOrderBookUpdate::LastTrade { .. } => timestamp >= self.timestamp,
        };
        if !ordered {
            return false;
        }
        match update {
            PredictionOrderBookUpdate::Replace { bids, asks, .. } => {
                self.bids = collect_levels(bids);
                self.asks = collect_levels(asks);
            }
            PredictionOrderBookUpdate::Levels { bids, asks, .. } => {
                apply_level_changes(&mut self.bids, bids);
                apply_level_changes(&mut self.asks, asks);
            }
            PredictionOrderBookUpdate::TickSize { tick_size, .. } => {
                self.tick = *tick_size;
            }
            PredictionOrderBookUpdate::LastTrade { price, .. } => {
                self.last_trade = Some(*price);
            }
        }
        self.timestamp = timestamp;
        true
    }

    pub fn snapshot(&self, leg: &OutcomeLegRef) -> PredictionOrderBook {
        PredictionOrderBook {
            leg: leg.clone(),
            tick_size: self.tick,
            bids: self
                .bids
                .iter()
                .rev()
                .map(|(price, size)| PredictionBookLevel {
                    price: *price,
                    size: *size,
                })
                .collect(),
            asks: self
                .asks
                .iter()
                .map(|(price, size)| PredictionBookLevel {
                    price: *price,
                    size: *size,
                })
                .collect(),
            last_trade_price: self.last_trade,
            timestamp: self.timestamp,
        }
    }
}

pub fn update_timestamp(update: &PredictionOrderBookUpdate) -> UnixMillis {
    match update {
        PredictionOrderBookUpdate::Replace { timestamp, .. }
        | PredictionOrderBookUpdate::Levels { timestamp, .. }
        | PredictionOrderBookUpdate::TickSize { timestamp, .. }
        | PredictionOrderBookUpdate::LastTrade { timestamp, .. } => *timestamp,
    }
}

pub fn missing_order_book(leg: &OutcomeLegRef) -> PredictionOrderBook {
    let tick_size = Tick::from_inner(CENT_TICK_INNER).expect("one cent is a valid tick");
    PredictionOrderBook {
        leg: leg.clone(),
        tick_size,
        bids: Vec::new(),
        asks: Vec::new(),
        last_trade_price: None,
        timestamp: 0,
    }
}

pub fn is_missing_order_book_error(error: &MarketError) -> bool {
    matches!(
        error,
        MarketError::Network(network)
            if matches!(
                network.error(),
                MarketParticipantError::Rejected { code, message, .. }
                    if code == "404" && message.contains(MISSING_BOOK_FRAGMENT)
            )
    )
}

pub fn grouping_steps(tick: Tick) -> Vec<(u32, SmolStr)> {
    let mut steps = Vec::with_capacity(GROUPING_MULTIPLIERS.len());
    for multiplier in GROUPING_MULTIPLIERS {
        let Some(inner) = tick.inner().checked_mul(u128::from(multiplier)) else {
            continue;
        };
        if inner >= FRACTION_SCALE {
            continue;
        }
        let Ok(step) = Tick::from_inner(inner) else {
            continue;
        };
        steps.push((multiplier, format_smolstr!("{step}")));
    }
    steps
}

pub fn settle_grouping(tick: Tick, multiplier: u32) -> u32 {
    let offered = grouping_steps(tick);
    if offered
        .iter()
        .any(|(candidate, _)| *candidate == multiplier)
    {
        multiplier
    } else {
        DEFAULT_ORDER_BOOK_GROUPING
    }
}

pub fn group_book(book: &PredictionOrderBook, multiplier: u32) -> GroupedPredictionBook {
    let tick = book.tick_size;
    let settled = settle_grouping(tick, multiplier);
    let step = Tick::from_inner(tick.inner().saturating_mul(u128::from(settled))).unwrap_or(tick);
    let asks = group_side(&book.asks, BookSide::Ask, step, tick);
    let bids = group_side(&book.bids, BookSide::Bid, step, tick);
    let best_ask = asks.first().map(|level| level.price);
    let best_bid = bids.first().map(|level| level.price);
    let spread = best_ask.zip(best_bid).and_then(|(ask, bid)| {
        let diff = ask.ratio().inner().checked_sub(bid.ratio().inner())?;
        Fraction::new(Ratio::from_inner(diff)).ok()
    });
    let last_text = book.last_trade_price.map(|price| format_cents(price, tick));
    let spread_text = spread.map(|value| format_cents(value, tick));
    let is_empty = best_ask.is_none() && best_bid.is_none();

    GroupedPredictionBook {
        asks,
        bids,
        last: book.last_trade_price,
        last_text,
        spread,
        spread_text,
        tick,
        best_bid,
        best_ask,
        is_empty,
    }
}

pub fn format_cents(value: Fraction, tick: Tick) -> SmolStr {
    let places = tick.decimal_places().saturating_sub(2);
    format_smolstr!(
        "{}¢",
        format_scaled(value.ratio().inner().saturating_mul(100), places)
    )
}

pub fn format_shares(size: Quantity) -> SmolStr {
    format_scaled(size.inner(), 2)
}

pub fn format_notional(total: Quantity) -> SmolStr {
    format_smolstr!("${}", format_scaled(total.inner(), 2))
}

fn collect_levels(levels: &[PredictionBookLevel]) -> BTreeMap<Fraction, Quantity> {
    levels
        .iter()
        .filter(|level| !level.size.is_zero())
        .map(|level| (level.price, level.size))
        .collect()
}

fn apply_level_changes(
    side: &mut BTreeMap<Fraction, Quantity>,
    changes: &[PredictionBookLevelChange],
) {
    for change in changes {
        if change.size.is_zero() {
            side.remove(&change.price);
        } else {
            side.insert(change.price, change.size);
        }
    }
}

fn group_side(
    levels: &[PredictionBookLevel],
    side: BookSide,
    step: Tick,
    display_tick: Tick,
) -> Vec<GroupedBookLevel> {
    let step_inner = step.inner();
    let mut buckets: BTreeMap<Ratio, Quantity> = BTreeMap::new();
    for level in levels {
        if level.size.is_zero() {
            continue;
        }
        let bucketed = match side {
            BookSide::Bid => level.price.ratio().inner() / step_inner * step_inner,
            BookSide::Ask => level
                .price
                .ratio()
                .inner()
                .div_ceil(step_inner)
                .saturating_mul(step_inner),
        };
        let price = Ratio::from_inner(bucketed);
        let entry = buckets.entry(price).or_insert(Quantity::ZERO);
        *entry = Quantity::from_inner(entry.inner().saturating_add(level.size.inner()));
    }
    let total_shares = buckets
        .values()
        .fold(0_u128, |acc, size| acc.saturating_add(size.inner()));

    let mut ordered: Vec<(Ratio, Quantity)> = buckets.into_iter().collect();
    if side == BookSide::Bid {
        ordered.reverse();
    }

    let mut grouped = Vec::with_capacity(ordered.len());
    let mut cumulative_shares = 0_u128;
    let mut cumulative_notional = Quantity::ZERO;
    for (ratio, size) in ordered {
        let Ok(price) = Fraction::new(ratio) else {
            continue;
        };
        cumulative_shares = cumulative_shares.saturating_add(size.inner());
        let notional = size
            .checked_mul_price(Price::from_inner(price.ratio().inner()))
            .unwrap_or(Quantity::ZERO);
        cumulative_notional =
            Quantity::from_inner(cumulative_notional.inner().saturating_add(notional.inner()));
        let depth_ratio = if total_shares == 0 {
            0.0
        } else {
            (cumulative_shares as f64 / total_shares as f64).clamp(0.0, 1.0) as f32
        };
        grouped.push(GroupedBookLevel {
            price,
            size,
            total: cumulative_notional,
            depth_ratio,
            price_text: format_cents(price, display_tick),
            size_text: format_shares(size),
            total_text: format_notional(cumulative_notional),
        });
    }
    grouped
}

fn format_scaled(inner: u128, places: usize) -> SmolStr {
    let Some(tick) = tick_with_places(places) else {
        return SmolStr::new_static("--");
    };
    let raw = Price::from_inner(inner).format_and_round_tick(tick);
    group_digits_str(&raw)
}

fn tick_with_places(places: usize) -> Option<Tick> {
    let exponent = u32::try_from(18_usize.checked_sub(places)?).ok()?;
    Tick::from_inner(10_u128.checked_pow(exponent)?).ok()
}

fn group_digits_str(raw: &str) -> SmolStr {
    let (sign, unsigned) = match raw.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", raw),
    };
    let (int_part, frac_part) = match unsigned.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (unsigned, None),
    };
    let len = int_part.len();
    if len <= 3 {
        return SmolStr::new(raw);
    }
    let mut grouped = String::with_capacity(raw.len() + len / 3);
    grouped.push_str(sign);
    for (idx, ch) in int_part.chars().enumerate() {
        if idx > 0 && (len - idx).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(ch);
    }
    if let Some(frac) = frac_part {
        grouped.push('.');
        grouped.push_str(frac);
    }
    SmolStr::new(grouped)
}
