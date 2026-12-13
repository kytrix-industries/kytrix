use ahash::AHashSet;
use data_core::Decimal;
use market_model::{Adjustment, Candle, Ticker, TimeFrame};
use rust_decimal::prelude::ToPrimitive as _;

use crate::{simd_kernels, viewport::PaneYManual};

pub const INITIAL_HISTORY_LIMIT: usize = 300;
pub const MAX_CANDLES: usize = 20_000;
pub const WARM_CANDLE_LIMIT: usize = 500;
pub const BLOCK_SIZE: usize = 64;
pub const DEFAULT_STEP_PX: f32 = 10.0;
pub const MIN_STEP_PX: f32 = 1.0;
pub const MAX_STEP_PX: f32 = 40.0;

#[derive(Clone, Debug)]
pub struct CandlestickWarm {
    pub candles: Vec<CandlePoint>,
    pub step_px: f32,
    pub right_offset: f64,
    pub x_custom_zoom: bool,
    pub y_manual: PaneYManual,
    pub timeframe: TimeFrame,
    pub adjustment: Adjustment,
    pub price_decimals: usize,
    pub quantity_decimals: usize,
    pub last_ticker: Option<Ticker>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CandlePoint {
    pub timestamp: i64,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub volume: f64,
}

impl CandlePoint {
    pub fn from_candle(candle: &Candle) -> Self {
        let volume = if candle.volume > Decimal::ZERO {
            decimal_to_f64(candle.volume)
        } else {
            decimal_to_f64(candle.quote_volume)
        };
        Self {
            timestamp: candle.open_time.as_i64(),
            open: decimal_to_f64(candle.open),
            high: decimal_to_f64(candle.high),
            low: decimal_to_f64(candle.low),
            close: decimal_to_f64(candle.close),
            volume: volume.max(0.0),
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LiveMergeOutcome {
    pub changed: bool,
    pub appended_new_bar: bool,
    pub tail_only: bool,
    pub price_direction: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct ActiveTickerState {
    bar_open_ts: i64,
    last_tick_ts: i64,
    last_price: f64,
    high: f64,
    low: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct BlockSummary {
    min_low: f64,
    max_high: f64,
    min_close: f64,
    max_close: f64,
    max_volume: f64,
}

#[derive(Clone, Debug, Default)]
pub struct CandleStore {
    timestamps: Vec<i64>,
    open: Vec<f64>,
    high: Vec<f64>,
    low: Vec<f64>,
    close: Vec<f64>,
    volume: Vec<f64>,
    blocks: Vec<BlockSummary>,
    ln_open: Vec<f64>,
    ln_high: Vec<f64>,
    ln_low: Vec<f64>,
    ln_close: Vec<f64>,
    ln_valid: bool,
    live_timestamps: AHashSet<i64>,
    closed_timestamps: AHashSet<i64>,
    active_ticker: Option<ActiveTickerState>,
    historical_anchor: Option<i64>,
    live_latest_timestamp: Option<i64>,
    version: u64,
}

impl CandleStore {
    pub fn clear(&mut self) {
        self.timestamps.clear();
        self.open.clear();
        self.high.clear();
        self.low.clear();
        self.close.clear();
        self.volume.clear();
        self.blocks.clear();
        self.ln_open.clear();
        self.ln_high.clear();
        self.ln_low.clear();
        self.ln_close.clear();
        self.ln_valid = false;
        self.live_timestamps.clear();
        self.closed_timestamps.clear();
        self.active_ticker = None;
        self.historical_anchor = None;
        self.live_latest_timestamp = None;
        self.version = self.version.wrapping_add(1);
    }

    pub fn reset_live_marks(&mut self) {
        self.live_timestamps.clear();
        self.closed_timestamps.clear();
        self.active_ticker = None;
    }

    pub fn clear_active_ticker(&mut self) {
        self.active_ticker = None;
    }

    pub fn historical_anchor(&self) -> Option<i64> {
        self.historical_anchor
    }

    pub fn clear_historical_anchor(&mut self) {
        self.historical_anchor = None;
    }

    pub fn record_live_timestamp(&mut self, ts: i64) {
        self.live_latest_timestamp = Some(
            self.live_latest_timestamp
                .map_or(ts, |prev| prev.max(ts)),
        );
    }

    pub fn live_latest_index(&self) -> Option<usize> {
        if self.timestamps.is_empty() {
            return None;
        }
        if self.historical_anchor.is_none() {
            return Some(self.timestamps.len() - 1);
        }
        let live_ts = self.live_latest_timestamp?;
        let last_ts = *self.timestamps.last()?;
        if last_ts < live_ts {
            return None;
        }
        match self.timestamps.binary_search(&live_ts) {
            Ok(idx) => Some(idx),
            Err(idx) if idx < self.timestamps.len() => Some(idx),
            Err(_) => None,
        }
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn len(&self) -> usize {
        self.timestamps.len()
    }

    pub fn is_empty(&self) -> bool {
        self.timestamps.is_empty()
    }

    pub fn timestamps(&self) -> &[i64] {
        &self.timestamps
    }

    pub fn open(&self) -> &[f64] {
        &self.open
    }

    pub fn high(&self) -> &[f64] {
        &self.high
    }

    pub fn low(&self) -> &[f64] {
        &self.low
    }

    pub fn close(&self) -> &[f64] {
        &self.close
    }

    pub fn volume(&self) -> &[f64] {
        &self.volume
    }

    pub fn ensure_ln_cache(&mut self) {
        if self.ln_valid {
            return;
        }
        simd_kernels::compute_ln_slice(&self.open, &mut self.ln_open);
        simd_kernels::compute_ln_slice(&self.high, &mut self.ln_high);
        simd_kernels::compute_ln_slice(&self.low, &mut self.ln_low);
        simd_kernels::compute_ln_slice(&self.close, &mut self.ln_close);
        self.ln_valid = true;
    }

    pub fn ln_open(&self) -> &[f64] {
        &self.ln_open
    }

    pub fn ln_high(&self) -> &[f64] {
        &self.ln_high
    }

    pub fn ln_low(&self) -> &[f64] {
        &self.ln_low
    }

    pub fn ln_close(&self) -> &[f64] {
        &self.ln_close
    }

    pub fn earliest_timestamp(&self) -> Option<i64> {
        self.timestamps.first().copied()
    }

    pub fn latest_timestamp(&self) -> Option<i64> {
        self.timestamps.last().copied()
    }

    pub fn point_at(&self, index: usize) -> Option<CandlePoint> {
        if index >= self.timestamps.len() {
            return None;
        }
        Some(CandlePoint {
            timestamp: self.timestamps[index],
            open: self.open[index],
            high: self.high[index],
            low: self.low[index],
            close: self.close[index],
            volume: self.volume[index],
        })
    }

    pub fn latest_point(&self) -> Option<CandlePoint> {
        self.timestamps
            .len()
            .checked_sub(1)
            .and_then(|idx| self.point_at(idx))
    }

    pub fn index_for_timestamp(&self, ts_ms: i64) -> Result<usize, usize> {
        self.timestamps.binary_search(&ts_ms)
    }

    pub fn nearest_index_for_timestamp(&self, ts_ms: i64) -> Option<usize> {
        if self.timestamps.is_empty() {
            return None;
        }
        match self.timestamps.binary_search(&ts_ms) {
            Ok(idx) => Some(idx),
            Err(0) => Some(0),
            Err(idx) if idx >= self.timestamps.len() => Some(self.timestamps.len() - 1),
            Err(idx) => {
                let d_prev = (ts_ms - self.timestamps[idx - 1]).abs();
                let d_next = (self.timestamps[idx] - ts_ms).abs();
                if d_prev <= d_next {
                    Some(idx - 1)
                } else {
                    Some(idx)
                }
            }
        }
    }

    pub fn range_price_extrema(&self, start: usize, end: usize) -> Option<(f64, f64)> {
        let len = self.timestamps.len();
        let start = start.min(len);
        let end = end.min(len);
        if start >= end {
            return None;
        }

        let first_block = start / BLOCK_SIZE;
        let last_block = (end - 1) / BLOCK_SIZE;
        if first_block == last_block {
            let (lo, _) = simd_kernels::min_max_f64(&self.low[start..end])?;
            let (_, hi) = simd_kernels::min_max_f64(&self.high[start..end])?;
            return Some((lo, hi));
        }

        let mut min_v = f64::INFINITY;
        let mut max_v = f64::NEG_INFINITY;

        let head_end = (first_block + 1) * BLOCK_SIZE;
        if start == first_block * BLOCK_SIZE {
            let b = self.blocks[first_block];
            min_v = min_v.min(b.min_low);
            max_v = max_v.max(b.max_high);
        } else {
            if let Some((lo, _)) = simd_kernels::min_max_f64(&self.low[start..head_end]) {
                min_v = min_v.min(lo);
            }
            if let Some((_, hi)) = simd_kernels::min_max_f64(&self.high[start..head_end]) {
                max_v = max_v.max(hi);
            }
        }

        for b in &self.blocks[(first_block + 1)..last_block] {
            min_v = min_v.min(b.min_low);
            max_v = max_v.max(b.max_high);
        }

        let tail_start = last_block * BLOCK_SIZE;
        let tail_full_end = ((last_block + 1) * BLOCK_SIZE).min(len);
        if end == tail_full_end {
            let b = self.blocks[last_block];
            min_v = min_v.min(b.min_low);
            max_v = max_v.max(b.max_high);
        } else {
            if let Some((lo, _)) = simd_kernels::min_max_f64(&self.low[tail_start..end]) {
                min_v = min_v.min(lo);
            }
            if let Some((_, hi)) = simd_kernels::min_max_f64(&self.high[tail_start..end]) {
                max_v = max_v.max(hi);
            }
        }

        if min_v <= max_v {
            Some((min_v, max_v))
        } else {
            None
        }
    }

    pub fn range_ln_extrema(&mut self, start: usize, end: usize) -> Option<(f64, f64)> {
        let (min_p, max_p) = self.range_price_extrema(start, end)?;
        if min_p > 0.0 && max_p > 0.0 {
            return Some((min_p.ln(), max_p.ln()));
        }
        self.ensure_ln_cache();
        let len = self.timestamps.len();
        let s = start.min(len);
        let e = end.min(len);
        if s >= e {
            return None;
        }
        let (lo, _) = simd_kernels::min_max_f64(&self.ln_low[s..e])?;
        let (_, hi) = simd_kernels::min_max_f64(&self.ln_high[s..e])?;
        Some((lo, hi))
    }

    pub fn range_close_extrema(&self, start: usize, end: usize) -> Option<(f64, f64)> {
        let len = self.timestamps.len();
        let start = start.min(len);
        let end = end.min(len);
        if start >= end {
            return None;
        }

        let first_block = start / BLOCK_SIZE;
        let last_block = (end - 1) / BLOCK_SIZE;
        if first_block == last_block {
            return simd_kernels::min_max_f64(&self.close[start..end]);
        }

        let mut min_v = f64::INFINITY;
        let mut max_v = f64::NEG_INFINITY;

        let head_end = (first_block + 1) * BLOCK_SIZE;
        if start == first_block * BLOCK_SIZE {
            let b = self.blocks[first_block];
            min_v = min_v.min(b.min_close);
            max_v = max_v.max(b.max_close);
        } else if let Some((lo, hi)) = simd_kernels::min_max_f64(&self.close[start..head_end]) {
            min_v = min_v.min(lo);
            max_v = max_v.max(hi);
        }

        for b in &self.blocks[(first_block + 1)..last_block] {
            min_v = min_v.min(b.min_close);
            max_v = max_v.max(b.max_close);
        }

        let tail_start = last_block * BLOCK_SIZE;
        let tail_full_end = ((last_block + 1) * BLOCK_SIZE).min(len);
        if end == tail_full_end {
            let b = self.blocks[last_block];
            min_v = min_v.min(b.min_close);
            max_v = max_v.max(b.max_close);
        } else if let Some((lo, hi)) = simd_kernels::min_max_f64(&self.close[tail_start..end]) {
            min_v = min_v.min(lo);
            max_v = max_v.max(hi);
        }

        if min_v <= max_v {
            Some((min_v, max_v))
        } else {
            None
        }
    }

    pub fn range_ln_close_extrema(&mut self, start: usize, end: usize) -> Option<(f64, f64)> {
        let (min_p, max_p) = self.range_close_extrema(start, end)?;
        if min_p > 0.0 && max_p > 0.0 {
            return Some((min_p.ln(), max_p.ln()));
        }
        self.ensure_ln_cache();
        let len = self.timestamps.len();
        let s = start.min(len);
        let e = end.min(len);
        if s >= e {
            return None;
        }
        simd_kernels::min_max_f64(&self.ln_close[s..e])
    }

    pub fn range_max_volume(&self, start: usize, end: usize) -> f64 {
        let len = self.timestamps.len();
        let start = start.min(len);
        let end = end.min(len);
        if start >= end {
            return 0.0;
        }
        let first_block = start / BLOCK_SIZE;
        let last_block = (end - 1) / BLOCK_SIZE;
        if first_block == last_block {
            return simd_kernels::max_f64(&self.volume[start..end])
                .unwrap_or(0.0)
                .max(0.0);
        }

        let mut max_v = 0.0f64;
        let head_end = (first_block + 1) * BLOCK_SIZE;
        if start == first_block * BLOCK_SIZE {
            max_v = max_v.max(self.blocks[first_block].max_volume);
        } else if let Some(v) = simd_kernels::max_f64(&self.volume[start..head_end]) {
            max_v = max_v.max(v);
        }

        for b in &self.blocks[(first_block + 1)..last_block] {
            max_v = max_v.max(b.max_volume);
        }

        let tail_start = last_block * BLOCK_SIZE;
        let tail_full_end = ((last_block + 1) * BLOCK_SIZE).min(len);
        if end == tail_full_end {
            max_v = max_v.max(self.blocks[last_block].max_volume);
        } else if let Some(v) = simd_kernels::max_f64(&self.volume[tail_start..end]) {
            max_v = max_v.max(v);
        }
        max_v
    }

    pub fn seed_points(&mut self, mut points: Vec<CandlePoint>) {
        self.clear();
        if points.is_empty() {
            return;
        }
        points.sort_unstable_by_key(|p| p.timestamp);
        self.load_sorted_points_dedup(&points);
        self.trim_oldest_if_needed();
        if let Some(last_ts) = self.timestamps.last().copied() {
            self.record_live_timestamp(last_ts);
        }
        self.rebuild_blocks();
        self.version = self.version.wrapping_add(1);
    }

    pub fn export_warm(&self) -> Vec<CandlePoint> {
        let total = self.timestamps.len();
        let skip = total.saturating_sub(WARM_CANDLE_LIMIT);
        let mut out = Vec::with_capacity(total - skip);
        for i in skip..total {
            out.push(CandlePoint {
                timestamp: self.timestamps[i],
                open: self.open[i],
                high: self.high[i],
                low: self.low[i],
                close: self.close[i],
                volume: self.volume[i],
            });
        }
        out
    }

    pub fn merge_initial_history(&mut self, incoming: Vec<Candle>) {
        self.historical_anchor = None;
        if incoming.is_empty() {
            return;
        }
        let mut combined: Vec<(CandlePoint, bool, bool)> =
            Vec::with_capacity(self.timestamps.len() + incoming.len());
        for i in 0..self.timestamps.len() {
            let ts = self.timestamps[i];
            let is_live = self.live_timestamps.contains(&ts);
            let is_closed = self.closed_timestamps.contains(&ts);
            combined.push((
                CandlePoint {
                    timestamp: ts,
                    open: self.open[i],
                    high: self.high[i],
                    low: self.low[i],
                    close: self.close[i],
                    volume: self.volume[i],
                },
                is_closed,
                is_live,
            ));
        }
        let max_incoming_ts = incoming
            .iter()
            .map(|c| c.open_time.as_i64())
            .max()
            .unwrap_or(i64::MIN);
        for c in incoming {
            let pt = CandlePoint::from_candle(&c);
            let authoritative_closed = c.is_closed && pt.timestamp < max_incoming_ts;
            if authoritative_closed {
                self.closed_timestamps.insert(pt.timestamp);
            }
            combined.push((pt, authoritative_closed, false));
        }
        combined.sort_by_key(|(pt, is_closed, is_live)| (pt.timestamp, *is_closed, *is_live));

        let mut deduped: Vec<CandlePoint> = Vec::with_capacity(combined.len());
        let mut deduped_closed: Vec<bool> = Vec::with_capacity(combined.len());
        for (pt, is_closed, _) in combined {
            if let Some(last) = deduped.last_mut()
                && last.timestamp == pt.timestamp
            {
                let last_closed = deduped_closed.last_mut().expect("parallel closed vec");
                if is_closed {
                    *last = pt;
                    *last_closed = true;
                } else if !*last_closed {
                    if pt.volume + 1e-12 >= last.volume {
                        last.open = pt.open;
                        last.close = pt.close;
                        last.volume = pt.volume;
                    }
                    last.high = last.high.max(pt.high);
                    last.low = last.low.min(pt.low);
                }
            } else {
                deduped.push(pt);
                deduped_closed.push(is_closed);
            }
        }
        self.replace_arrays_from_deduped(&deduped);
        self.trim_oldest_if_needed();
        if let Some(last_ts) = self.timestamps.last().copied() {
            self.record_live_timestamp(last_ts);
        }
        if let Some(tk) = self.active_ticker {
            let still_active = self.timestamps.last().copied() == Some(tk.bar_open_ts)
                && !self.closed_timestamps.contains(&tk.bar_open_ts);
            if still_active {
                let last_idx = self.timestamps.len() - 1;
                self.high[last_idx] = self.high[last_idx].max(tk.high);
                self.low[last_idx] = self.low[last_idx].min(tk.low);
            } else {
                self.active_ticker = None;
            }
        }
        self.rebuild_blocks();
        self.ln_valid = false;
        self.version = self.version.wrapping_add(1);
    }

    pub fn replace_with_historical_window(&mut self, incoming: Vec<Candle>, anchor_ts: i64) {
        self.live_timestamps.clear();
        self.closed_timestamps.clear();
        self.active_ticker = None;
        self.historical_anchor = Some(anchor_ts);
        let mut pts: Vec<CandlePoint> = Vec::with_capacity(incoming.len());
        for c in &incoming {
            let pt = CandlePoint::from_candle(c);
            if c.is_closed {
                self.closed_timestamps.insert(pt.timestamp);
            }
            pts.push(pt);
        }
        pts.sort_unstable_by_key(|p| p.timestamp);
        self.load_sorted_points_dedup(&pts);
        self.trim_oldest_if_needed();
        self.rebuild_blocks();
        self.ln_valid = false;
        self.version = self.version.wrapping_add(1);
    }

    pub fn merge_older_history(&mut self, incoming: Vec<Candle>) -> usize {
        if incoming.is_empty() || self.timestamps.len() >= MAX_CANDLES {
            return 0;
        }
        let mut pts: Vec<CandlePoint> = incoming.iter().map(CandlePoint::from_candle).collect();
        pts.sort_unstable_by_key(|p| p.timestamp);
        pts.dedup_by_key(|p| p.timestamp);

        let existing_earliest = self.timestamps.first().copied();
        let available = MAX_CANDLES.saturating_sub(self.timestamps.len());
        let mut prefix: Vec<CandlePoint> = Vec::new();
        for pt in pts {
            if existing_earliest.is_some_and(|e| pt.timestamp >= e) {
                continue;
            }
            prefix.push(pt);
        }
        if prefix.len() > available {
            let drop_count = prefix.len() - available;
            prefix.drain(0..drop_count);
        }
        let inserted = prefix.len();
        if inserted == 0 {
            return 0;
        }

        let total = inserted + self.timestamps.len();
        let mut new_ts = Vec::with_capacity(total);
        let mut new_o = Vec::with_capacity(total);
        let mut new_h = Vec::with_capacity(total);
        let mut new_l = Vec::with_capacity(total);
        let mut new_c = Vec::with_capacity(total);
        let mut new_v = Vec::with_capacity(total);
        for pt in &prefix {
            new_ts.push(pt.timestamp);
            new_o.push(pt.open);
            new_h.push(pt.high);
            new_l.push(pt.low);
            new_c.push(pt.close);
            new_v.push(pt.volume);
        }
        new_ts.extend_from_slice(&self.timestamps);
        new_o.extend_from_slice(&self.open);
        new_h.extend_from_slice(&self.high);
        new_l.extend_from_slice(&self.low);
        new_c.extend_from_slice(&self.close);
        new_v.extend_from_slice(&self.volume);

        self.timestamps = new_ts;
        self.open = new_o;
        self.high = new_h;
        self.low = new_l;
        self.close = new_c;
        self.volume = new_v;
        self.rebuild_blocks();
        self.ln_valid = false;
        self.version = self.version.wrapping_add(1);
        inserted
    }

    pub fn upsert_live(&mut self, candle: Candle, ticker_fresh: bool) -> LiveMergeOutcome {
        let pt = CandlePoint::from_candle(&candle);
        self.upsert_live_candle_point(pt, candle.is_closed, ticker_fresh)
    }

    pub fn apply_live_ticker_price(
        &mut self,
        last_price: f64,
        tick_ts_ms: i64,
        timeframe_ms: i64,
    ) -> Option<LiveMergeOutcome> {
        if self.timestamps.is_empty()
            || !last_price.is_finite()
            || last_price <= 0.0
            || self.historical_anchor.is_some()
        {
            return None;
        }
        let last_idx = self.timestamps.len() - 1;
        let last_open = self.timestamps[last_idx];
        if self.closed_timestamps.contains(&last_open) {
            return None;
        }
        if tick_ts_ms < last_open {
            return None;
        }
        if timeframe_ms > 0 && tick_ts_ms >= last_open.saturating_add(timeframe_ms) {
            return None;
        }
        if let Some(prev) = self.active_ticker
            && prev.bar_open_ts == last_open
            && tick_ts_ms < prev.last_tick_ts
        {
            return None;
        }
        let next_tk = match self.active_ticker {
            Some(prev) if prev.bar_open_ts == last_open => ActiveTickerState {
                bar_open_ts: last_open,
                last_tick_ts: tick_ts_ms,
                last_price,
                high: prev.high.max(last_price),
                low: prev.low.min(last_price),
            },
            _ => ActiveTickerState {
                bar_open_ts: last_open,
                last_tick_ts: tick_ts_ms,
                last_price,
                high: last_price,
                low: last_price,
            },
        };
        self.active_ticker = Some(next_tk);

        let prev_close = self.close[last_idx];
        let expands_high = last_price > self.high[last_idx];
        let expands_low = last_price < self.low[last_idx];
        if (prev_close - last_price).abs() <= 1e-12 && !expands_high && !expands_low {
            return None;
        }
        self.close[last_idx] = last_price;
        if expands_high {
            self.high[last_idx] = last_price;
        }
        if expands_low {
            self.low[last_idx] = last_price;
        }
        if self.ln_valid {
            self.ln_high[last_idx] = safe_ln(self.high[last_idx]);
            self.ln_low[last_idx] = safe_ln(self.low[last_idx]);
            self.ln_close[last_idx] = safe_ln(last_price);
        }
        let block_idx = last_idx / BLOCK_SIZE;
        let close_shrunk = self.blocks.get(block_idx).is_some_and(|b| {
            (prev_close <= b.min_close && last_price > prev_close)
                || (prev_close >= b.max_close && last_price < prev_close)
        });
        if close_shrunk {
            self.recompute_single_block(block_idx);
        } else if let Some(b) = self.blocks.get_mut(block_idx) {
            b.min_low = b.min_low.min(self.low[last_idx]);
            b.max_high = b.max_high.max(self.high[last_idx]);
            b.min_close = b.min_close.min(last_price);
            b.max_close = b.max_close.max(last_price);
        }
        self.version = self.version.wrapping_add(1);
        Some(LiveMergeOutcome {
            changed: true,
            appended_new_bar: false,
            tail_only: true,
            price_direction: compute_direction(prev_close, last_price),
        })
    }

    pub fn upsert_live_point(&mut self, pt: CandlePoint) -> LiveMergeOutcome {
        self.upsert_live_candle_point(pt, false, false)
    }

    fn upsert_live_candle_point(
        &mut self,
        mut pt: CandlePoint,
        is_closed: bool,
        ticker_fresh: bool,
    ) -> LiveMergeOutcome {
        let ts = pt.timestamp;
        self.record_live_timestamp(ts);
        if !is_closed && self.closed_timestamps.contains(&ts) {
            return LiveMergeOutcome::default();
        }
        self.live_timestamps.insert(ts);
        if is_closed {
            self.closed_timestamps.insert(ts);
            if self.active_ticker.is_some_and(|tk| tk.bar_open_ts == ts) {
                self.active_ticker = None;
            }
        }

        let len = self.timestamps.len();
        if len == 0 {
            self.push_tail_point(pt);
            self.version = self.version.wrapping_add(1);
            return LiveMergeOutcome {
                changed: true,
                appended_new_bar: false,
                tail_only: true,
                price_direction: None,
            };
        }

        let last_idx = len - 1;
        let last_ts = self.timestamps[last_idx];
        if ts == last_ts {
            let prev_close = self.close[last_idx];
            let prev_high = self.high[last_idx];
            let prev_low = self.low[last_idx];
            let prev_vol = self.volume[last_idx];

            if !is_closed {
                if pt.volume + 1e-12 < prev_vol {
                    return LiveMergeOutcome::default();
                }
                let merged_high = pt.high.max(prev_high);
                let merged_low = pt.low.min(prev_low);
                let merged_vol = pt.volume.max(prev_vol);
                let merged_close = if let Some(tk) = self.active_ticker
                    && tk.bar_open_ts == ts
                {
                    let candle_broke_extrema =
                        pt.close > prev_high + 1e-12 || pt.close < prev_low - 1e-12;
                    let candle_lags_ticker = pt.high + 1e-12 < tk.high || pt.low - 1e-12 > tk.low;
                    if candle_broke_extrema {
                        self.active_ticker = Some(ActiveTickerState {
                            bar_open_ts: tk.bar_open_ts,
                            last_tick_ts: tk.last_tick_ts,
                            last_price: pt.close,
                            high: tk.high.max(pt.close),
                            low: tk.low.min(pt.close),
                        });
                        pt.close
                    } else if candle_lags_ticker || ticker_fresh {
                        tk.last_price
                    } else {
                        pt.close
                    }
                } else {
                    pt.close
                };
                pt.high = merged_high.max(merged_close);
                pt.low = merged_low.min(merged_close);
                pt.close = merged_close;
                pt.volume = merged_vol;
            }

            let same_values = (self.open[last_idx] - pt.open).abs() <= 1e-12
                && (prev_high - pt.high).abs() <= 1e-12
                && (prev_low - pt.low).abs() <= 1e-12
                && (prev_close - pt.close).abs() <= 1e-12
                && (prev_vol - pt.volume).abs() <= 1e-12;
            if same_values {
                return LiveMergeOutcome::default();
            }

            let price_direction = compute_direction(prev_close, pt.close);
            self.open[last_idx] = pt.open;
            self.high[last_idx] = pt.high;
            self.low[last_idx] = pt.low;
            self.close[last_idx] = pt.close;
            self.volume[last_idx] = pt.volume;

            if self.ln_valid {
                self.ln_open[last_idx] = safe_ln(pt.open);
                self.ln_high[last_idx] = safe_ln(pt.high);
                self.ln_low[last_idx] = safe_ln(pt.low);
                self.ln_close[last_idx] = safe_ln(pt.close);
            }

            let block_idx = last_idx / BLOCK_SIZE;
            let close_shrunk = self.blocks.get(block_idx).is_some_and(|b| {
                (prev_close <= b.min_close && pt.close > prev_close)
                    || (prev_close >= b.max_close && pt.close < prev_close)
            });
            let shrunk =
                pt.high < prev_high || pt.low > prev_low || pt.volume < prev_vol || close_shrunk;
            if shrunk {
                self.recompute_single_block(block_idx);
            } else {
                let b = &mut self.blocks[block_idx];
                b.min_low = b.min_low.min(pt.low);
                b.max_high = b.max_high.max(pt.high);
                b.min_close = b.min_close.min(pt.close);
                b.max_close = b.max_close.max(pt.close);
                b.max_volume = b.max_volume.max(pt.volume);
            }

            self.version = self.version.wrapping_add(1);
            return LiveMergeOutcome {
                changed: true,
                appended_new_bar: false,
                tail_only: true,
                price_direction,
            };
        }

        if ts > last_ts {
            self.active_ticker = None;
            let prev_close = self.close[last_idx];
            let price_direction = compute_direction(prev_close, pt.close);
            if len < MAX_CANDLES {
                self.push_tail_point(pt);
                self.version = self.version.wrapping_add(1);
                return LiveMergeOutcome {
                    changed: true,
                    appended_new_bar: true,
                    tail_only: true,
                    price_direction,
                };
            }
            self.push_tail_point(pt);
            self.trim_oldest_if_needed();
            self.rebuild_blocks();
            self.ln_valid = false;
            self.version = self.version.wrapping_add(1);
            return LiveMergeOutcome {
                changed: true,
                appended_new_bar: true,
                tail_only: false,
                price_direction,
            };
        }

        let price_direction = match self.timestamps.binary_search(&ts) {
            Ok(idx) => {
                let prev_close = self.close[idx];
                let prev_high = self.high[idx];
                let prev_low = self.low[idx];
                let prev_vol = self.volume[idx];
                if !is_closed {
                    if pt.volume + 1e-12 < prev_vol
                        || pt.high + 1e-12 < prev_high
                        || pt.low - 1e-12 > prev_low
                    {
                        return LiveMergeOutcome::default();
                    }
                    pt.high = pt.high.max(prev_high);
                    pt.low = pt.low.min(prev_low);
                    pt.volume = pt.volume.max(prev_vol);
                }
                let same_values = (self.open[idx] - pt.open).abs() <= 1e-12
                    && (prev_high - pt.high).abs() <= 1e-12
                    && (prev_low - pt.low).abs() <= 1e-12
                    && (prev_close - pt.close).abs() <= 1e-12
                    && (prev_vol - pt.volume).abs() <= 1e-12;
                if same_values {
                    return LiveMergeOutcome::default();
                }
                self.open[idx] = pt.open;
                self.high[idx] = pt.high;
                self.low[idx] = pt.low;
                self.close[idx] = pt.close;
                self.volume[idx] = pt.volume;
                if self.ln_valid {
                    self.ln_open[idx] = safe_ln(pt.open);
                    self.ln_high[idx] = safe_ln(pt.high);
                    self.ln_low[idx] = safe_ln(pt.low);
                    self.ln_close[idx] = safe_ln(pt.close);
                }
                self.recompute_single_block(idx / BLOCK_SIZE);
                compute_direction(prev_close, pt.close)
            }
            Err(idx) => {
                self.timestamps.insert(idx, pt.timestamp);
                self.open.insert(idx, pt.open);
                self.high.insert(idx, pt.high);
                self.low.insert(idx, pt.low);
                self.close.insert(idx, pt.close);
                self.volume.insert(idx, pt.volume);
                self.trim_oldest_if_needed();
                self.rebuild_blocks();
                self.ln_valid = false;
                None
            }
        };
        self.version = self.version.wrapping_add(1);
        LiveMergeOutcome {
            changed: true,
            appended_new_bar: false,
            tail_only: false,
            price_direction,
        }
    }

    fn push_tail_point(&mut self, pt: CandlePoint) {
        let idx = self.timestamps.len();
        self.timestamps.push(pt.timestamp);
        self.open.push(pt.open);
        self.high.push(pt.high);
        self.low.push(pt.low);
        self.close.push(pt.close);
        self.volume.push(pt.volume);

        if self.ln_valid {
            self.ln_open.push(safe_ln(pt.open));
            self.ln_high.push(safe_ln(pt.high));
            self.ln_low.push(safe_ln(pt.low));
            self.ln_close.push(safe_ln(pt.close));
        }

        let block_idx = idx / BLOCK_SIZE;
        if block_idx == self.blocks.len() {
            self.blocks.push(BlockSummary {
                min_low: pt.low,
                max_high: pt.high,
                min_close: pt.close,
                max_close: pt.close,
                max_volume: pt.volume,
            });
        } else {
            let b = &mut self.blocks[block_idx];
            b.min_low = b.min_low.min(pt.low);
            b.max_high = b.max_high.max(pt.high);
            b.min_close = b.min_close.min(pt.close);
            b.max_close = b.max_close.max(pt.close);
            b.max_volume = b.max_volume.max(pt.volume);
        }
    }

    fn load_sorted_points_dedup(&mut self, sorted: &[CandlePoint]) {
        self.timestamps.clear();
        self.open.clear();
        self.high.clear();
        self.low.clear();
        self.close.clear();
        self.volume.clear();
        let cap = sorted.len().min(MAX_CANDLES);
        self.timestamps.reserve(cap);
        self.open.reserve(cap);
        self.high.reserve(cap);
        self.low.reserve(cap);
        self.close.reserve(cap);
        self.volume.reserve(cap);

        for &pt in sorted {
            if let Some(&last_ts) = self.timestamps.last()
                && last_ts == pt.timestamp
            {
                let last = self.timestamps.len() - 1;
                self.open[last] = pt.open;
                self.high[last] = pt.high;
                self.low[last] = pt.low;
                self.close[last] = pt.close;
                self.volume[last] = pt.volume;
            } else {
                self.timestamps.push(pt.timestamp);
                self.open.push(pt.open);
                self.high.push(pt.high);
                self.low.push(pt.low);
                self.close.push(pt.close);
                self.volume.push(pt.volume);
            }
        }
    }

    fn replace_arrays_from_deduped(&mut self, deduped: &[CandlePoint]) {
        self.timestamps.clear();
        self.open.clear();
        self.high.clear();
        self.low.clear();
        self.close.clear();
        self.volume.clear();
        let n = deduped.len();
        self.timestamps.reserve(n);
        self.open.reserve(n);
        self.high.reserve(n);
        self.low.reserve(n);
        self.close.reserve(n);
        self.volume.reserve(n);
        for pt in deduped {
            self.timestamps.push(pt.timestamp);
            self.open.push(pt.open);
            self.high.push(pt.high);
            self.low.push(pt.low);
            self.close.push(pt.close);
            self.volume.push(pt.volume);
        }
    }

    fn trim_oldest_if_needed(&mut self) {
        if self.timestamps.len() <= MAX_CANDLES {
            return;
        }
        let drop_count = self.timestamps.len() - MAX_CANDLES;
        self.timestamps.drain(0..drop_count);
        self.open.drain(0..drop_count);
        self.high.drain(0..drop_count);
        self.low.drain(0..drop_count);
        self.close.drain(0..drop_count);
        self.volume.drain(0..drop_count);
        if let Some(&earliest) = self.timestamps.first() {
            self.live_timestamps.retain(|&ts| ts >= earliest);
            self.closed_timestamps.retain(|&ts| ts >= earliest);
        }
        self.ln_valid = false;
    }

    fn rebuild_blocks(&mut self) {
        self.blocks.clear();
        let len = self.timestamps.len();
        if len == 0 {
            return;
        }
        let num_blocks = len.div_ceil(BLOCK_SIZE);
        self.blocks.reserve(num_blocks);
        for b in 0..num_blocks {
            let start = b * BLOCK_SIZE;
            let end = (start + BLOCK_SIZE).min(len);
            self.blocks.push(self.summarize_slice(start, end));
        }
    }

    fn recompute_single_block(&mut self, block_idx: usize) {
        let start = block_idx * BLOCK_SIZE;
        let end = (start + BLOCK_SIZE).min(self.timestamps.len());
        if start < end && block_idx < self.blocks.len() {
            self.blocks[block_idx] = self.summarize_slice(start, end);
        }
    }

    fn summarize_slice(&self, start: usize, end: usize) -> BlockSummary {
        let min_low =
            simd_kernels::min_max_f64(&self.low[start..end]).map_or(f64::INFINITY, |(lo, _)| lo);
        let max_high = simd_kernels::min_max_f64(&self.high[start..end])
            .map_or(f64::NEG_INFINITY, |(_, hi)| hi);
        let (min_close, max_close) = simd_kernels::min_max_f64(&self.close[start..end])
            .unwrap_or((f64::INFINITY, f64::NEG_INFINITY));
        let max_volume = simd_kernels::max_f64(&self.volume[start..end])
            .unwrap_or(0.0)
            .max(0.0);
        BlockSummary {
            min_low,
            max_high,
            min_close,
            max_close,
            max_volume,
        }
    }
}

fn compute_direction(prev_close: f64, next_close: f64) -> Option<bool> {
    if (next_close - prev_close).abs() > 1e-12 {
        Some(next_close > prev_close)
    } else {
        None
    }
}

#[inline]
fn safe_ln(v: f64) -> f64 {
    if v > 0.0 && v.is_finite() {
        v.ln()
    } else {
        f64::NAN
    }
}

pub fn decimal_to_f64(value: Decimal) -> f64 {
    value.to_f64().unwrap_or(0.0)
}
