use std::collections::BTreeMap;

use data_core::{
    decimal::{Decimal, decimal_ceil_to_tick, decimal_floor_to_tick, format_decimal_places},
    time::UnixMillis,
};
use market_model::{
    error::MarketError,
    market::OrderBookLevel,
    prediction::{PredictionLegRef, PredictionOrderBook, PredictionOrderBookUpdate},
};
use smol_str::{SmolStr, format_smolstr};

use crate::config::{DEFAULT_ORDER_BOOK_GROUPING, GROUPING_MULTIPLIERS};

#[derive(Clone, Debug, PartialEq)]
pub struct GroupedBookLevel {
    pub price: Decimal,
    pub size: Decimal,
    pub total: Decimal,
    pub depth_ratio: f32,
    pub price_text: SmolStr,
    pub size_text: SmolStr,
    pub total_text: SmolStr,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GroupedPredictionBook {
    pub asks: Vec<GroupedBookLevel>,
    pub bids: Vec<GroupedBookLevel>,
    pub last: Option<Decimal>,
    pub last_text: Option<SmolStr>,
    pub spread: Option<Decimal>,
    pub spread_text: Option<SmolStr>,
    pub tick: Decimal,
    pub best_bid: Option<Decimal>,
    pub best_ask: Option<Decimal>,
    pub is_empty: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BookSide {
    Ask,
    Bid,
}

pub struct PredictionBookState {
    tick: Decimal,
    bids: BTreeMap<Decimal, Decimal>,
    asks: BTreeMap<Decimal, Decimal>,
    last_trade: Option<Decimal>,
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
                self.timestamp == UnixMillis::ZERO || timestamp > self.timestamp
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

    pub fn snapshot(&self, leg: &PredictionLegRef) -> PredictionOrderBook {
        PredictionOrderBook {
            leg: leg.clone(),
            tick_size: self.tick,
            bids: self
                .bids
                .iter()
                .rev()
                .map(|(price, quantity)| OrderBookLevel {
                    price: *price,
                    quantity: *quantity,
                })
                .collect(),
            asks: self
                .asks
                .iter()
                .map(|(price, quantity)| OrderBookLevel {
                    price: *price,
                    quantity: *quantity,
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

pub fn missing_order_book(leg: &PredictionLegRef) -> PredictionOrderBook {
    PredictionOrderBook {
        leg: leg.clone(),
        tick_size: Decimal::new(1, 2),
        bids: Vec::new(),
        asks: Vec::new(),
        last_trade_price: None,
        timestamp: UnixMillis::ZERO,
    }
}

pub fn is_missing_order_book_error(error: &MarketError) -> bool {
    matches!(error, MarketError::NoOrderBook)
}

pub fn grouping_steps(tick: Decimal) -> Vec<(u32, SmolStr)> {
    let mut steps = Vec::with_capacity(GROUPING_MULTIPLIERS.len());
    if tick <= Decimal::ZERO {
        return steps;
    }
    for multiplier in GROUPING_MULTIPLIERS {
        let Some(step) = tick.checked_mul(Decimal::from(multiplier)) else {
            continue;
        };
        if step >= Decimal::ONE || step <= Decimal::ZERO {
            continue;
        }
        steps.push((multiplier, format_smolstr!("{}", step.normalize())));
    }
    steps
}

pub fn settle_grouping(tick: Decimal, multiplier: u32) -> u32 {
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
    let tick = if book.tick_size > Decimal::ZERO {
        book.tick_size
    } else {
        Decimal::new(1, 2)
    };
    let settled = settle_grouping(tick, multiplier);
    let step = tick
        .checked_mul(Decimal::from(settled))
        .filter(|&s| s > Decimal::ZERO)
        .unwrap_or(tick);
    let asks = group_side(&book.asks, BookSide::Ask, step, tick);
    let bids = group_side(&book.bids, BookSide::Bid, step, tick);
    let best_ask = asks.first().map(|level| level.price);
    let best_bid = bids.first().map(|level| level.price);
    let spread = best_ask
        .zip(best_bid)
        .and_then(|(ask, bid)| ask.checked_sub(bid))
        .filter(|&diff| diff >= Decimal::ZERO && diff <= Decimal::ONE);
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

pub fn format_cents(value: Decimal, tick: Decimal) -> SmolStr {
    let places = tick.normalize().scale().saturating_sub(2);
    let cents = value
        .checked_mul(Decimal::from(100))
        .unwrap_or(Decimal::ZERO);
    format_smolstr!(
        "{}¢",
        group_digits_str(&format_decimal_places(cents, places))
    )
}

pub fn format_shares(size: Decimal) -> SmolStr {
    group_digits_str(&format_decimal_places(size, 2))
}

pub fn format_notional(total: Decimal) -> SmolStr {
    format_smolstr!("${}", group_digits_str(&format_decimal_places(total, 2)))
}

fn collect_levels(levels: &[OrderBookLevel]) -> BTreeMap<Decimal, Decimal> {
    levels
        .iter()
        .filter(|level| level.quantity > Decimal::ZERO)
        .map(|level| (level.price.normalize(), level.quantity))
        .collect()
}

fn apply_level_changes(side: &mut BTreeMap<Decimal, Decimal>, changes: &[OrderBookLevel]) {
    for change in changes {
        let key = change.price.normalize();
        if change.quantity <= Decimal::ZERO {
            side.remove(&key);
        } else {
            side.insert(key, change.quantity);
        }
    }
}

fn group_side(
    levels: &[OrderBookLevel],
    side: BookSide,
    step: Decimal,
    display_tick: Decimal,
) -> Vec<GroupedBookLevel> {
    let mut buckets: BTreeMap<Decimal, Decimal> = BTreeMap::new();
    for level in levels {
        if level.quantity <= Decimal::ZERO {
            continue;
        }
        let bucketed = match side {
            BookSide::Bid => decimal_floor_to_tick(level.price, step),
            BookSide::Ask => decimal_ceil_to_tick(level.price, step),
        };
        let Some(price) = bucketed.map(|d| d.normalize()) else {
            continue;
        };
        if price < Decimal::ZERO || price > Decimal::ONE {
            continue;
        }
        let entry = buckets.entry(price).or_insert(Decimal::ZERO);
        *entry = entry.saturating_add(level.quantity);
    }
    let total_shares = buckets
        .values()
        .fold(Decimal::ZERO, |acc, &size| acc.saturating_add(size));
    let total_shares_f64 = f64::try_from(total_shares).unwrap_or(0.0);

    let mut ordered: Vec<(Decimal, Decimal)> = buckets.into_iter().collect();
    if side == BookSide::Bid {
        ordered.reverse();
    }

    let mut grouped = Vec::with_capacity(ordered.len());
    let mut cumulative_shares = Decimal::ZERO;
    let mut cumulative_notional = Decimal::ZERO;
    for (price, size) in ordered {
        cumulative_shares = cumulative_shares.saturating_add(size);
        let notional = size.checked_mul(price).unwrap_or(Decimal::ZERO);
        cumulative_notional = cumulative_notional.saturating_add(notional);
        let depth_ratio = if total_shares_f64 <= 0.0 {
            0.0
        } else {
            let cum_f64 = f64::try_from(cumulative_shares).unwrap_or(0.0);
            (cum_f64 / total_shares_f64).clamp(0.0, 1.0) as f32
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
