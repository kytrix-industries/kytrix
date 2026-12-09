use std::collections::BTreeMap;

use ahash::AHashSet;
use market_participants_connector::market::timeframe::{Adjustment, TimeFrame};
use market_participants_model::{
    decimal::{Price, Quantity},
    market::book::ListingCandlestick,
};

pub const INITIAL_HISTORY_LIMIT: u16 = 300;
pub const MAX_CANDLES: usize = 1_500;
pub const WARM_CANDLE_LIMIT: usize = 300;
pub const DEFAULT_CANDLE_WIDTH: f32 = 10.0;
pub const MIN_CANDLE_WIDTH: f32 = 5.0;
pub const MAX_CANDLE_WIDTH: f32 = 25.0;

const DECIMAL_DIVISOR: f64 = 1_000_000_000_000_000_000.0;

#[derive(Clone, Debug)]
pub struct CandlestickWarm {
    pub candles: Vec<ListingCandlestick>,
    pub candle_width: f32,
    pub scroll_offset: f32,
    pub timeframe: TimeFrame,
    pub adjustment: Adjustment,
    pub price_decimals: usize,
    pub quantity_decimals: usize,
}

#[derive(Clone, Copy, Debug)]
pub struct CandlePoint {
    pub timestamp: i64,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub volume: f64,
}

impl CandlePoint {
    pub fn from_listing(candle: &ListingCandlestick) -> Self {
        let volume = candle
            .traded_quantity
            .as_ref()
            .or(candle.traded_notional.as_ref())
            .map_or(0.0, |q| quantity_to_f64(q.value));
        Self {
            timestamp: candle.timestamp,
            open: price_to_f64(candle.open.value),
            high: price_to_f64(candle.high.value),
            low: price_to_f64(candle.low.value),
            close: price_to_f64(candle.close.value),
            volume,
        }
    }

    pub fn is_up(&self) -> bool {
        self.close >= self.open
    }

    pub fn change_abs(&self) -> f64 {
        self.close - self.open
    }

    pub fn change_pct(&self) -> f64 {
        if self.open.abs() > 1e-12 {
            (self.close - self.open) / self.open * 100.0
        } else {
            0.0
        }
    }

    pub fn amplitude_pct(&self) -> f64 {
        if self.open.abs() > 1e-12 {
            (self.high - self.low) / self.open * 100.0
        } else {
            0.0
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct LiveMergeOutcome {
    pub appended_new_bar: bool,
    pub price_direction: Option<bool>,
}

#[derive(Default)]
pub struct CandleSeries {
    by_timestamp: BTreeMap<i64, ListingCandlestick>,
    points: Vec<CandlePoint>,
    live_timestamps: AHashSet<i64>,
}

impl CandleSeries {
    pub fn clear(&mut self) {
        self.by_timestamp.clear();
        self.points.clear();
        self.live_timestamps.clear();
    }

    pub fn reset_live_marks(&mut self) {
        self.live_timestamps.clear();
    }

    pub fn len(&self) -> usize {
        self.points.len()
    }

    pub fn is_empty(&self) -> bool {
        self.points.is_empty()
    }

    pub fn points(&self) -> &[CandlePoint] {
        &self.points
    }

    pub fn earliest_timestamp(&self) -> Option<i64> {
        self.by_timestamp.keys().next().copied()
    }

    pub fn latest_point(&self) -> Option<CandlePoint> {
        self.points.last().copied()
    }

    pub fn seed_warm(&mut self, candles: Vec<ListingCandlestick>) {
        self.clear();
        for candle in candles {
            self.by_timestamp.insert(candle.timestamp, candle);
        }
        self.trim_oldest();
        self.rebuild_points();
    }

    pub fn export_warm(&self) -> Vec<ListingCandlestick> {
        let total = self.by_timestamp.len();
        let skip = total.saturating_sub(WARM_CANDLE_LIMIT);
        self.by_timestamp.values().skip(skip).cloned().collect()
    }

    pub fn merge_initial_history(&mut self, incoming: Vec<ListingCandlestick>) {
        for candle in incoming {
            if self.live_timestamps.contains(&candle.timestamp) {
                continue;
            }
            self.by_timestamp.insert(candle.timestamp, candle);
        }
        self.trim_oldest();
        self.rebuild_points();
    }

    pub fn merge_older_history(&mut self, mut incoming: Vec<ListingCandlestick>) -> usize {
        incoming.sort_by_key(|c| std::cmp::Reverse(c.timestamp));
        let mut inserted = 0usize;
        for candle in incoming {
            if self.by_timestamp.contains_key(&candle.timestamp) {
                continue;
            }
            if self.by_timestamp.len() >= MAX_CANDLES {
                break;
            }
            self.by_timestamp.insert(candle.timestamp, candle);
            inserted += 1;
        }
        if inserted > 0 {
            self.rebuild_points();
        }
        inserted
    }

    pub fn upsert_live(&mut self, candle: ListingCandlestick) -> LiveMergeOutcome {
        let ts = candle.timestamp;
        let prev_last_ts = self.by_timestamp.keys().next_back().copied();
        let prev_close = self
            .by_timestamp
            .get(&ts)
            .map(|c| price_to_f64(c.close.value))
            .or_else(|| {
                self.by_timestamp
                    .values()
                    .next_back()
                    .map(|c| price_to_f64(c.close.value))
            });
        let next_close = price_to_f64(candle.close.value);
        let price_direction = prev_close.and_then(|prev| {
            if (next_close - prev).abs() > 1e-12 {
                Some(next_close > prev)
            } else {
                None
            }
        });
        let appended_new_bar = prev_last_ts.is_some_and(|last_ts| ts > last_ts);
        self.live_timestamps.insert(ts);
        self.by_timestamp.insert(ts, candle);
        self.trim_oldest();
        self.rebuild_points();
        LiveMergeOutcome {
            appended_new_bar,
            price_direction,
        }
    }

    fn trim_oldest(&mut self) {
        while self.by_timestamp.len() > MAX_CANDLES {
            self.by_timestamp.pop_first();
        }
    }

    fn rebuild_points(&mut self) {
        self.points.clear();
        self.points.reserve(self.by_timestamp.len());
        for candle in self.by_timestamp.values() {
            self.points.push(CandlePoint::from_listing(candle));
        }
    }
}

pub fn price_to_f64(price: Price) -> f64 {
    price.inner() as f64 / DECIMAL_DIVISOR
}

pub fn quantity_to_f64(quantity: Quantity) -> f64 {
    quantity.inner() as f64 / DECIMAL_DIVISOR
}
