use std::collections::VecDeque;

use ahash::AHashMap;
use data_core::{
    decimal::{Decimal, format_decimal_places},
    time::UnixMillis,
};
use market_model::{
    instrument::{ListingInfo, QuantityKind},
    market::{MarketTrade, TradeSide},
};
use rust_decimal::prelude::ToPrimitive as _;
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;

use crate::{config::MinNotionalFilter, flash::FlashCandidate};

pub const MAX_RAW_TRADES: usize = 2_000;
pub const AGGREGATION_WINDOW_MS: i64 = 50;
pub const MIN_WHALE_SAMPLES: usize = 12;
pub const WHALE_MEAN_MULTIPLIER: f64 = 4.0;
const SCALE_REFRESH_STRIDE: u32 = 32;
const MIN_VALID_UTC_MS: i64 = -377_705_116_800_000;
const MAX_VALID_UTC_MS: i64 = 253_402_300_799_999;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ListingPrecision {
    pub price_decimals: u32,
    pub qty_decimals: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QuantityUnitLabel {
    Asset(SmolStr),
    Contracts,
    OutcomeTokens,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListingDisplayMeta {
    pub precision: ListingPrecision,
    pub quote_label: Option<SmolStr>,
    pub quantity_unit: QuantityUnitLabel,
    pub quantity_kind: QuantityKind,
    pub contract_size: Option<Decimal>,
}

impl ListingDisplayMeta {
    pub fn from_listing(info: &ListingInfo) -> Self {
        let precision = ListingPrecision {
            price_decimals: info.price_decimals(),
            qty_decimals: info.qty_decimals(),
        };
        let quote_label = (!info.quote().is_empty()).then(|| SmolStr::new(info.quote()));
        let quantity_unit = match info.quantity_kind {
            QuantityKind::BaseUnits => {
                if !info.base().is_empty() {
                    QuantityUnitLabel::Asset(SmolStr::new(info.base()))
                } else {
                    QuantityUnitLabel::Unknown
                }
            }
            QuantityKind::QuoteNotional => {
                if !info.quote().is_empty() {
                    QuantityUnitLabel::Asset(SmolStr::new(info.quote()))
                } else {
                    QuantityUnitLabel::Unknown
                }
            }
            QuantityKind::Contracts => QuantityUnitLabel::Contracts,
            QuantityKind::OutcomeShares => QuantityUnitLabel::OutcomeTokens,
        };
        Self {
            precision,
            quote_label,
            quantity_unit,
            quantity_kind: info.quantity_kind,
            contract_size: info.contract_size,
        }
    }

    pub fn notional_for(&self, price: Decimal, quantity: Decimal) -> Decimal {
        match self.quantity_kind {
            QuantityKind::BaseUnits | QuantityKind::OutcomeShares => price.saturating_mul(quantity),
            QuantityKind::QuoteNotional => quantity,
            QuantityKind::Contracts => price
                .saturating_mul(quantity)
                .saturating_mul(self.contract_size.unwrap_or(Decimal::ONE)),
        }
    }
}

pub fn compute_notional(
    price: Decimal,
    quantity: Decimal,
    meta: Option<&ListingDisplayMeta>,
) -> Decimal {
    match meta {
        Some(m) => m.notional_for(price, quantity),
        None => price.saturating_mul(quantity),
    }
}

pub fn is_valid_trade(trade: &MarketTrade) -> bool {
    trade.price > Decimal::ZERO && trade.quantity > Decimal::ZERO
}

pub type TradeSortKey = (UnixMillis, u64);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RawTrade {
    pub id: u64,
    pub timestamp: UnixMillis,
    pub side: TradeSide,
    pub price: Decimal,
    pub quantity: Decimal,
    pub notional: Decimal,
    pub qty_f64: f64,
}

impl RawTrade {
    fn from_market(trade: &MarketTrade, meta: Option<&ListingDisplayMeta>) -> Self {
        Self {
            id: trade.id,
            timestamp: trade.timestamp,
            side: trade.side,
            price: trade.price,
            quantity: trade.quantity,
            notional: compute_notional(trade.price, trade.quantity, meta),
            qty_f64: trade.quantity.to_f64().unwrap_or(0.0).max(0.0),
        }
    }

    pub const fn sort_key(self) -> TradeSortKey {
        (self.timestamp, self.id)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DisplayRow {
    pub key: u64,
    pub latest_id: u64,
    pub timestamp: UnixMillis,
    pub oldest_timestamp: UnixMillis,
    pub side: TradeSide,
    pub price: Decimal,
    pub quantity: Decimal,
    pub notional: Decimal,
    pub fill_count: u32,
    pub qty_f64: f64,
}

impl DisplayRow {
    fn from_raw(raw: RawTrade) -> Self {
        Self {
            key: raw.id,
            latest_id: raw.id,
            timestamp: raw.timestamp,
            oldest_timestamp: raw.timestamp,
            side: raw.side,
            price: raw.price,
            quantity: raw.quantity,
            notional: raw.notional,
            fill_count: 1,
            qty_f64: raw.qty_f64,
        }
    }

    fn can_merge_newer(&self, incoming: RawTrade) -> bool {
        self.side == incoming.side
            && self.price == incoming.price
            && incoming
                .timestamp
                .as_i64()
                .abs_diff(self.timestamp.as_i64())
                <= AGGREGATION_WINDOW_MS as u64
    }

    fn can_merge_older(&self, older: RawTrade) -> bool {
        self.side == older.side
            && self.price == older.price
            && self
                .oldest_timestamp
                .as_i64()
                .abs_diff(older.timestamp.as_i64())
                <= AGGREGATION_WINDOW_MS as u64
    }

    fn merge_newer(&mut self, incoming: RawTrade) {
        self.latest_id = incoming.id;
        self.timestamp = incoming.timestamp;
        self.quantity = self.quantity.saturating_add(incoming.quantity);
        self.notional = self.notional.saturating_add(incoming.notional);
        self.fill_count = self.fill_count.saturating_add(1);
        self.qty_f64 = self.quantity.to_f64().unwrap_or(0.0).max(0.0);
    }

    fn merge_older(&mut self, older: RawTrade) {
        self.key = older.id;
        self.oldest_timestamp = older.timestamp;
        self.quantity = self.quantity.saturating_add(older.quantity);
        self.notional = self.notional.saturating_add(older.notional);
        self.fill_count = self.fill_count.saturating_add(1);
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScaleMetrics {
    pub mean_qty: f64,
    pub p95_qty: f64,
    pub bar_cap_qty: f64,
    pub whale_threshold: f64,
    pub sample_count: usize,
}

impl ScaleMetrics {
    pub fn volume_ratio(&self, qty_f64: f64) -> f32 {
        if self.bar_cap_qty <= 0.0 || !qty_f64.is_finite() || qty_f64 <= 0.0 {
            return 0.0;
        }
        (qty_f64 / self.bar_cap_qty).clamp(0.0, 1.0) as f32
    }

    pub fn is_whale(&self, qty_f64: f64) -> bool {
        self.sample_count >= MIN_WHALE_SAMPLES
            && self.whale_threshold > 0.0
            && qty_f64.is_finite()
            && qty_f64 >= self.whale_threshold
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamLane {
    Primary,
    SplitBuy,
    SplitSell,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LaneDelta {
    pub inserted_front: usize,
    pub structural_reset: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LiveBatchOutcome {
    pub changed: bool,
    pub unified: LaneDelta,
    pub buys: LaneDelta,
    pub sells: LaneDelta,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StreamScrollState {
    pub offset: usize,
    pub anchor_key: Option<u64>,
    pub missed_live_count: usize,
}

impl StreamScrollState {
    pub fn reset(&mut self) {
        self.offset = 0;
        self.anchor_key = None;
        self.missed_live_count = 0;
    }

    pub const fn is_paused(&self) -> bool {
        self.offset > 0
    }

    pub fn scroll_by(
        &mut self,
        rows: &VecDeque<DisplayRow>,
        cap: usize,
        delta_rows: isize,
    ) -> bool {
        let max_off = rows.len().saturating_sub(cap);
        let next = if delta_rows >= 0 {
            self.offset.saturating_add(delta_rows as usize).min(max_off)
        } else {
            self.offset.saturating_sub(delta_rows.unsigned_abs())
        };
        let changed = next != self.offset;
        self.offset = next;
        if self.offset == 0 {
            self.anchor_key = None;
            self.missed_live_count = 0;
        } else {
            self.anchor_key = rows.get(self.offset).map(|r| r.key);
        }
        changed
    }

    pub fn clamp_to(&mut self, rows: &VecDeque<DisplayRow>, cap: usize) {
        let max_off = rows.len().saturating_sub(cap);
        if self.offset > max_off {
            self.offset = max_off;
        }
        if self.offset == 0 {
            self.anchor_key = None;
            self.missed_live_count = 0;
        } else {
            self.anchor_key = rows.get(self.offset).map(|r| r.key);
        }
    }

    pub fn reconcile_after_batch(
        &mut self,
        rows: &VecDeque<DisplayRow>,
        cap: usize,
        delta: LaneDelta,
    ) {
        if self.offset == 0 {
            self.anchor_key = None;
            self.missed_live_count = 0;
            return;
        }
        let max_off = rows.len().saturating_sub(cap);
        if delta.inserted_front > 0 {
            self.missed_live_count = self.missed_live_count.saturating_add(delta.inserted_front);
        }
        if let Some(anchor) = self.anchor_key {
            let hinted = self.offset.saturating_add(delta.inserted_front);
            if rows.get(hinted).is_some_and(|r| r.key == anchor) {
                self.offset = hinted.min(max_off);
                if self.offset == 0 {
                    self.anchor_key = None;
                    self.missed_live_count = 0;
                } else {
                    self.anchor_key = rows.get(self.offset).map(|r| r.key);
                }
                return;
            }
            if let Some(found) = rows.iter().position(|r| r.key == anchor) {
                self.offset = found.min(max_off);
                if self.offset == 0 {
                    self.anchor_key = None;
                    self.missed_live_count = 0;
                } else {
                    self.anchor_key = rows.get(self.offset).map(|r| r.key);
                }
                return;
            }
        }
        self.offset = self.offset.min(max_off);
        if self.offset == 0 {
            self.anchor_key = None;
            self.missed_live_count = 0;
        } else {
            self.anchor_key = rows.get(self.offset).map(|r| r.key);
        }
    }
}

#[derive(Clone, Debug)]
pub struct TradeEngine {
    raw: VecDeque<RawTrade>,
    id_timestamps: AHashMap<u64, UnixMillis>,
    raw_buy_qty: Decimal,
    raw_sell_qty: Decimal,
    aggregate_trades: bool,
    min_notional: MinNotionalFilter,
    agg_head: Option<DisplayRow>,
    agg_head_emitted: bool,
    unified: VecDeque<DisplayRow>,
    buys: VecDeque<DisplayRow>,
    sells: VecDeque<DisplayRow>,
    scale_metrics: ScaleMetrics,
    scale_scratch: Vec<f64>,
    live_since_scale_refresh: u32,
    projection_rebuild_count: u64,
}

impl Default for TradeEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl TradeEngine {
    pub fn new() -> Self {
        Self {
            raw: VecDeque::with_capacity(MAX_RAW_TRADES),
            id_timestamps: AHashMap::with_capacity(MAX_RAW_TRADES),
            raw_buy_qty: Decimal::ZERO,
            raw_sell_qty: Decimal::ZERO,
            aggregate_trades: false,
            min_notional: MinNotionalFilter::All,
            agg_head: None,
            agg_head_emitted: false,
            unified: VecDeque::with_capacity(MAX_RAW_TRADES),
            buys: VecDeque::with_capacity(MAX_RAW_TRADES / 2),
            sells: VecDeque::with_capacity(MAX_RAW_TRADES / 2),
            scale_metrics: ScaleMetrics::default(),
            scale_scratch: Vec::with_capacity(MAX_RAW_TRADES),
            live_since_scale_refresh: 0,
            projection_rebuild_count: 0,
        }
    }

    pub fn clear(&mut self) {
        self.raw.clear();
        self.id_timestamps.clear();
        self.raw_buy_qty = Decimal::ZERO;
        self.raw_sell_qty = Decimal::ZERO;
        self.agg_head = None;
        self.agg_head_emitted = false;
        self.unified.clear();
        self.buys.clear();
        self.sells.clear();
        self.scale_metrics = ScaleMetrics::default();
        self.live_since_scale_refresh = 0;
    }

    pub fn raw_len(&self) -> usize {
        self.raw.len()
    }

    pub fn is_raw_empty(&self) -> bool {
        self.raw.is_empty()
    }

    pub const fn aggregate_trades(&self) -> bool {
        self.aggregate_trades
    }

    pub const fn min_notional(&self) -> MinNotionalFilter {
        self.min_notional
    }

    pub const fn scale_metrics(&self) -> ScaleMetrics {
        self.scale_metrics
    }

    pub const fn projection_rebuild_count(&self) -> u64 {
        self.projection_rebuild_count
    }

    pub const fn unified_rows(&self) -> &VecDeque<DisplayRow> {
        &self.unified
    }

    pub const fn buy_rows(&self) -> &VecDeque<DisplayRow> {
        &self.buys
    }

    pub const fn sell_rows(&self) -> &VecDeque<DisplayRow> {
        &self.sells
    }

    pub fn rows_for_filter(&self, side_filter: Option<TradeSide>) -> &VecDeque<DisplayRow> {
        match side_filter {
            None => &self.unified,
            Some(TradeSide::Buy) => &self.buys,
            Some(TradeSide::Sell) => &self.sells,
        }
    }

    pub fn buy_sell_ratios(&self) -> (f32, f32) {
        let total = self.raw_buy_qty.saturating_add(self.raw_sell_qty);
        if total <= Decimal::ZERO {
            return (0.5, 0.5);
        }
        let buy_f = self.raw_buy_qty.to_f64().unwrap_or(0.0).max(0.0);
        let total_f = total.to_f64().unwrap_or(0.0);
        if total_f <= 0.0 || !buy_f.is_finite() || !total_f.is_finite() {
            return (0.5, 0.5);
        }
        let bid_r = (buy_f / total_f).clamp(0.0, 1.0) as f32;
        (bid_r, (1.0 - bid_r).clamp(0.0, 1.0))
    }

    pub fn set_projection_config(
        &mut self,
        aggregate_trades: bool,
        min_notional: MinNotionalFilter,
    ) -> bool {
        if self.aggregate_trades == aggregate_trades && self.min_notional == min_notional {
            return false;
        }
        self.aggregate_trades = aggregate_trades;
        self.min_notional = min_notional;
        self.rebuild_projections();
        true
    }

    pub fn update_metadata(&mut self, meta: Option<&ListingDisplayMeta>) {
        if self.raw.is_empty() {
            return;
        }
        for item in &mut self.raw {
            item.notional = compute_notional(item.price, item.quantity, meta);
        }
        self.rebuild_projections();
    }

    pub fn replace_with_history_and_live(
        &mut self,
        history: &[MarketTrade],
        buffered: &[MarketTrade],
        meta: Option<&ListingDisplayMeta>,
    ) {
        self.clear();
        let mut combined: Vec<RawTrade> = Vec::with_capacity(history.len() + buffered.len());
        let mut seen: AHashMap<u64, usize> =
            AHashMap::with_capacity((history.len() + buffered.len()).min(MAX_RAW_TRADES * 2));

        for trade in history.iter().chain(buffered.iter()) {
            if !is_valid_trade(trade) {
                continue;
            }
            let raw = RawTrade::from_market(trade, meta);
            if let Some(&idx) = seen.get(&raw.id) {
                combined[idx] = raw;
            } else {
                let idx = combined.len();
                seen.insert(raw.id, idx);
                combined.push(raw);
            }
        }

        combined.sort_unstable_by_key(|b| std::cmp::Reverse(b.sort_key()));
        if combined.len() > MAX_RAW_TRADES {
            combined.truncate(MAX_RAW_TRADES);
        }

        for raw in combined {
            self.add_raw_qty(raw.side, raw.quantity);
            self.id_timestamps.insert(raw.id, raw.timestamp);
            self.raw.push_back(raw);
        }

        self.rebuild_projections();
    }

    pub fn ingest_live_batch(
        &mut self,
        batch: &[MarketTrade],
        meta: Option<&ListingDisplayMeta>,
        out_flash: &mut Vec<FlashCandidate>,
    ) -> LiveBatchOutcome {
        out_flash.clear();
        if batch.is_empty() {
            return LiveBatchOutcome::default();
        }

        let mut outcome = LiveBatchOutcome::default();
        let mut needs_rebuild = false;
        let mut needs_scale_refresh = false;
        let threshold = self.min_notional.threshold_decimal();

        for trade in batch {
            if !is_valid_trade(trade) {
                continue;
            }
            let raw = RawTrade::from_market(trade, meta);
            let incoming_key = raw.sort_key();

            let is_monotonic_new = !self.id_timestamps.contains_key(&raw.id)
                && self
                    .raw
                    .front()
                    .is_none_or(|front| incoming_key > front.sort_key());

            if is_monotonic_new {
                outcome.changed = true;
                self.id_timestamps.insert(raw.id, raw.timestamp);
                self.raw.push_front(raw);
                self.add_raw_qty(raw.side, raw.quantity);

                let mut evicted = None;
                if self.raw.len() > MAX_RAW_TRADES
                    && let Some(old) = self.raw.pop_back()
                {
                    self.id_timestamps.remove(&old.id);
                    self.sub_raw_qty(old.side, old.quantity);
                    evicted = Some(old);
                }

                if !needs_rebuild {
                    let row_for_flash = self.push_monotonic_projected(raw, threshold, &mut outcome);
                    if let Some(ev) = evicted {
                        self.evict_projected_tail(ev, threshold);
                    }
                    if let Some(row) = row_for_flash {
                        if row.qty_f64 > self.scale_metrics.bar_cap_qty {
                            needs_scale_refresh = true;
                        }
                        out_flash.push(FlashCandidate {
                            key: row.key,
                            is_buy: row.side == TradeSide::Buy,
                            is_whale: false,
                        });
                    }
                }
                self.live_since_scale_refresh = self.live_since_scale_refresh.saturating_add(1);
                if self.live_since_scale_refresh >= SCALE_REFRESH_STRIDE {
                    needs_scale_refresh = true;
                }
            } else if self.insert_non_monotonic(raw) {
                outcome.changed = true;
                needs_rebuild = true;
                out_flash.push(FlashCandidate {
                    key: raw.id,
                    is_buy: raw.side == TradeSide::Buy,
                    is_whale: false,
                });
            }
        }

        if needs_rebuild {
            self.rebuild_projections();
            outcome.unified.structural_reset = true;
            outcome.buys.structural_reset = true;
            outcome.sells.structural_reset = true;
            self.tag_flash_candidates(out_flash);
        } else if needs_scale_refresh || self.scale_metrics.sample_count < MIN_WHALE_SAMPLES {
            self.refresh_scale_metrics_from_raw();
            self.tag_flash_candidates(out_flash);
        } else {
            self.tag_flash_candidates(out_flash);
        }

        outcome
    }

    fn tag_flash_candidates(&self, out_flash: &mut [FlashCandidate]) {
        if out_flash.is_empty() {
            return;
        }
        let metrics = self.scale_metrics;
        let scan_limit = out_flash.len().saturating_add(32);
        for cand in out_flash.iter_mut() {
            if let Some(row) = self
                .unified
                .iter()
                .take(scan_limit)
                .find(|r| r.key == cand.key || r.latest_id == cand.key)
            {
                cand.key = row.key;
                cand.is_buy = row.side == TradeSide::Buy;
                cand.is_whale = metrics.is_whale(row.qty_f64);
            }
        }
    }

    fn push_monotonic_projected(
        &mut self,
        raw: RawTrade,
        threshold: Decimal,
        outcome: &mut LiveBatchOutcome,
    ) -> Option<DisplayRow> {
        if self.aggregate_trades
            && let Some(head) = self.agg_head.as_mut()
            && head.can_merge_newer(raw)
        {
            let was_emitted = self.agg_head_emitted;
            head.merge_newer(raw);
            let updated = *head;
            if was_emitted {
                if let Some(front) = self.unified.front_mut()
                    && front.key == updated.key
                {
                    *front = updated;
                }
                let side_deque = match updated.side {
                    TradeSide::Buy => &mut self.buys,
                    TradeSide::Sell => &mut self.sells,
                };
                if let Some(front) = side_deque.front_mut()
                    && front.key == updated.key
                {
                    *front = updated;
                }
                return Some(updated);
            }
            if updated.notional >= threshold {
                self.agg_head_emitted = true;
                self.push_front_projected_row(updated, outcome);
                return Some(updated);
            }
            return None;
        }

        let row = DisplayRow::from_raw(raw);
        let passes = row.notional >= threshold;
        self.agg_head = Some(row);
        self.agg_head_emitted = passes;
        if passes {
            self.push_front_projected_row(row, outcome);
            Some(row)
        } else {
            None
        }
    }

    fn push_front_projected_row(&mut self, row: DisplayRow, outcome: &mut LiveBatchOutcome) {
        self.unified.push_front(row);
        outcome.unified.inserted_front = outcome.unified.inserted_front.saturating_add(1);
        match row.side {
            TradeSide::Buy => {
                self.buys.push_front(row);
                outcome.buys.inserted_front = outcome.buys.inserted_front.saturating_add(1);
            }
            TradeSide::Sell => {
                self.sells.push_front(row);
                outcome.sells.inserted_front = outcome.sells.inserted_front.saturating_add(1);
            }
        }
    }

    fn evict_projected_tail(&mut self, evicted: RawTrade, threshold: Decimal) {
        evict_from_deque_tail(&mut self.unified, evicted, self.aggregate_trades, threshold);
        match evicted.side {
            TradeSide::Buy => {
                evict_from_deque_tail(&mut self.buys, evicted, self.aggregate_trades, threshold);
            }
            TradeSide::Sell => {
                evict_from_deque_tail(&mut self.sells, evicted, self.aggregate_trades, threshold);
            }
        }
    }

    fn insert_non_monotonic(&mut self, raw: RawTrade) -> bool {
        if let Some(&prev_ts) = self.id_timestamps.get(&raw.id) {
            let prev_key = (prev_ts, raw.id);
            if let Ok(idx) = self
                .raw
                .binary_search_by(|probe| raw_cmp_desc(probe.sort_key(), prev_key))
            {
                let old = self.raw.remove(idx).expect("index exists");
                self.sub_raw_qty(old.side, old.quantity);
            } else if let Some(pos) = self.raw.iter().position(|r| r.id == raw.id) {
                let old = self.raw.remove(pos).expect("position exists");
                self.sub_raw_qty(old.side, old.quantity);
            }
        } else if self.raw.len() >= MAX_RAW_TRADES
            && let Some(oldest) = self.raw.back()
            && raw.sort_key() <= oldest.sort_key()
        {
            return false;
        }

        let pos = match self
            .raw
            .binary_search_by(|probe| raw_cmp_desc(probe.sort_key(), raw.sort_key()))
        {
            Ok(idx) | Err(idx) => idx,
        };
        self.raw.insert(pos, raw);
        self.id_timestamps.insert(raw.id, raw.timestamp);
        self.add_raw_qty(raw.side, raw.quantity);

        while self.raw.len() > MAX_RAW_TRADES {
            if let Some(old) = self.raw.pop_back() {
                self.id_timestamps.remove(&old.id);
                self.sub_raw_qty(old.side, old.quantity);
            }
        }
        true
    }

    fn rebuild_projections(&mut self) {
        self.projection_rebuild_count = self.projection_rebuild_count.wrapping_add(1);
        self.unified.clear();
        self.buys.clear();
        self.sells.clear();
        self.agg_head = None;
        self.agg_head_emitted = false;
        self.scale_scratch.clear();

        if self.raw.is_empty() {
            self.scale_metrics = ScaleMetrics::default();
            self.live_since_scale_refresh = 0;
            return;
        }

        let pass_all = self.min_notional == MinNotionalFilter::All;
        let threshold = self.min_notional.threshold_decimal();
        let mut current: Option<DisplayRow> = None;
        let mut is_first_bucket = true;
        let mut sum_qty_f64 = 0.0_f64;

        for &raw in &self.raw {
            if self.aggregate_trades {
                if let Some(bucket) = current.as_mut() {
                    if bucket.can_merge_older(raw) {
                        bucket.merge_older(raw);
                        continue;
                    }
                    let mut finished = *bucket;
                    if finished.fill_count > 1 {
                        finished.qty_f64 = finished.quantity.to_f64().unwrap_or(0.0).max(0.0);
                    }
                    self.scale_scratch.push(finished.qty_f64);
                    sum_qty_f64 += finished.qty_f64;
                    let passes = pass_all || finished.notional >= threshold;
                    if is_first_bucket {
                        self.agg_head = Some(finished);
                        self.agg_head_emitted = passes;
                        is_first_bucket = false;
                    }
                    if passes {
                        self.unified.push_back(finished);
                        match finished.side {
                            TradeSide::Buy => self.buys.push_back(finished),
                            TradeSide::Sell => self.sells.push_back(finished),
                        }
                    }
                    *bucket = DisplayRow::from_raw(raw);
                } else {
                    current = Some(DisplayRow::from_raw(raw));
                }
            } else {
                let row = DisplayRow::from_raw(raw);
                self.scale_scratch.push(row.qty_f64);
                sum_qty_f64 += row.qty_f64;
                let passes = pass_all || row.notional >= threshold;
                if is_first_bucket {
                    self.agg_head = Some(row);
                    self.agg_head_emitted = passes;
                    is_first_bucket = false;
                }
                if passes {
                    self.unified.push_back(row);
                    match row.side {
                        TradeSide::Buy => self.buys.push_back(row),
                        TradeSide::Sell => self.sells.push_back(row),
                    }
                }
            }
        }

        if let Some(mut finished) = current {
            if finished.fill_count > 1 {
                finished.qty_f64 = finished.quantity.to_f64().unwrap_or(0.0).max(0.0);
            }
            self.scale_scratch.push(finished.qty_f64);
            sum_qty_f64 += finished.qty_f64;
            let passes = pass_all || finished.notional >= threshold;
            if is_first_bucket {
                self.agg_head = Some(finished);
                self.agg_head_emitted = passes;
            }
            if passes {
                self.unified.push_back(finished);
                match finished.side {
                    TradeSide::Buy => self.buys.push_back(finished),
                    TradeSide::Sell => self.sells.push_back(finished),
                }
            }
        }

        self.scale_metrics = compute_scale_metrics(&mut self.scale_scratch, sum_qty_f64);
        self.live_since_scale_refresh = 0;
    }

    fn refresh_scale_metrics_from_raw(&mut self) {
        self.live_since_scale_refresh = 0;
        self.scale_scratch.clear();
        if self.aggregate_trades && self.min_notional == MinNotionalFilter::All {
            let mut sum = 0.0_f64;
            for row in &self.unified {
                self.scale_scratch.push(row.qty_f64);
                sum += row.qty_f64;
            }
            self.scale_metrics = compute_scale_metrics(&mut self.scale_scratch, sum);
            return;
        }
        let mut sum = 0.0_f64;
        for raw in &self.raw {
            self.scale_scratch.push(raw.qty_f64);
            sum += raw.qty_f64;
        }
        self.scale_metrics = compute_scale_metrics(&mut self.scale_scratch, sum);
    }

    fn add_raw_qty(&mut self, side: TradeSide, qty: Decimal) {
        match side {
            TradeSide::Buy => self.raw_buy_qty = self.raw_buy_qty.saturating_add(qty),
            TradeSide::Sell => self.raw_sell_qty = self.raw_sell_qty.saturating_add(qty),
        }
    }

    fn sub_raw_qty(&mut self, side: TradeSide, qty: Decimal) {
        match side {
            TradeSide::Buy => {
                self.raw_buy_qty = self.raw_buy_qty.saturating_sub(qty).max(Decimal::ZERO);
            }
            TradeSide::Sell => {
                self.raw_sell_qty = self.raw_sell_qty.saturating_sub(qty).max(Decimal::ZERO);
            }
        }
    }
}

fn evict_from_deque_tail(
    deque: &mut VecDeque<DisplayRow>,
    evicted: RawTrade,
    aggregate_trades: bool,
    threshold: Decimal,
) {
    let Some(tail) = deque.back_mut() else {
        return;
    };
    if !aggregate_trades {
        if tail.key == evicted.id {
            deque.pop_back();
        }
        return;
    }
    if tail.fill_count <= 1 {
        if tail.key == evicted.id {
            deque.pop_back();
        }
        return;
    }
    if tail.side == evicted.side
        && tail.price == evicted.price
        && evicted.timestamp >= tail.oldest_timestamp
        && evicted.timestamp <= tail.timestamp
    {
        tail.fill_count -= 1;
        tail.quantity = tail.quantity.saturating_sub(evicted.quantity);
        tail.notional = tail.notional.saturating_sub(evicted.notional);
        tail.qty_f64 = tail.quantity.to_f64().unwrap_or(0.0).max(0.0);
        if tail.fill_count == 1 {
            tail.key = tail.latest_id;
            tail.oldest_timestamp = tail.timestamp;
        }
        if tail.fill_count == 0 || tail.quantity <= Decimal::ZERO || tail.notional < threshold {
            deque.pop_back();
        }
    }
}

fn raw_cmp_desc(probe: TradeSortKey, target: TradeSortKey) -> std::cmp::Ordering {
    target.cmp(&probe)
}

fn compute_scale_metrics(scratch: &mut [f64], sum_qty: f64) -> ScaleMetrics {
    let n = scratch.len();
    if n == 0 {
        return ScaleMetrics::default();
    }
    let mean_qty = (sum_qty / n as f64).max(0.0);
    let p95_idx = ((n - 1) * 95) / 100;
    let (_, p95_val, _) = scratch.select_nth_unstable_by(p95_idx, |a, b| a.total_cmp(b));
    let p95_qty = (*p95_val).max(0.0);
    let bar_cap_qty = p95_qty.max(mean_qty * 2.0).max(1e-12);
    let whale_threshold = (mean_qty * WHALE_MEAN_MULTIPLIER).max(p95_qty);
    ScaleMetrics {
        mean_qty,
        p95_qty,
        bar_cap_qty,
        whale_threshold,
        sample_count: n,
    }
}

pub fn format_trade_price(price: Decimal, precision: Option<ListingPrecision>) -> SmolStr {
    match precision {
        Some(p) => format_decimal_places(price, p.price_decimals),
        None => format_smolstr!("{}", price.normalize()),
    }
}

pub fn format_trade_amount(quantity: Decimal, precision: Option<ListingPrecision>) -> SmolStr {
    match precision {
        Some(p) => format_decimal_places(quantity, p.qty_decimals),
        None => format_smolstr!("{}", quantity.normalize()),
    }
}

pub fn format_trade_notional(notional: Decimal, precision: Option<ListingPrecision>) -> SmolStr {
    let places = precision.map_or(2, |p| p.price_decimals.clamp(2, 4));
    format_decimal_places(notional, places)
}

pub fn format_ratio_percent(ratio: f32) -> SmolStr {
    let pct = if ratio.is_finite() {
        (ratio * 100.0).clamp(0.0, 100.0)
    } else {
        50.0
    };
    format_smolstr!("{pct:.1}%")
}

pub fn format_trade_time_ms(timestamp: UnixMillis, offset: UtcOffset) -> SmolStr {
    let raw_ms = timestamp.as_i64();
    if !(MIN_VALID_UTC_MS..=MAX_VALID_UTC_MS).contains(&raw_ms) {
        return SmolStr::new_static("--:--:--.---");
    }
    let Some(local_ms) = raw_ms.checked_add(i64::from(offset.whole_seconds()) * 1_000) else {
        return SmolStr::new_static("--:--:--.---");
    };
    let day_ms = local_ms.rem_euclid(86_400_000) as u32;
    let ms = day_ms % 1_000;
    let total_sec = day_ms / 1_000;
    let sec = total_sec % 60;
    let min = (total_sec / 60) % 60;
    let hour = total_sec / 3_600;
    let buf = [
        b'0' + (hour / 10) as u8,
        b'0' + (hour % 10) as u8,
        b':',
        b'0' + (min / 10) as u8,
        b'0' + (min % 10) as u8,
        b':',
        b'0' + (sec / 10) as u8,
        b'0' + (sec % 10) as u8,
        b'.',
        b'0' + (ms / 100) as u8,
        b'0' + ((ms / 10) % 10) as u8,
        b'0' + (ms % 10) as u8,
    ];
    let text = std::str::from_utf8(&buf).unwrap_or("--:--:--.---");
    SmolStr::new(text)
}

pub fn format_trade_time_sec(timestamp: UnixMillis, offset: UtcOffset) -> SmolStr {
    let raw_ms = timestamp.as_i64();
    if !(MIN_VALID_UTC_MS..=MAX_VALID_UTC_MS).contains(&raw_ms) {
        return SmolStr::new_static("--:--:--");
    }
    let Some(local_ms) = raw_ms.checked_add(i64::from(offset.whole_seconds()) * 1_000) else {
        return SmolStr::new_static("--:--:--");
    };
    let day_ms = local_ms.rem_euclid(86_400_000) as u32;
    let total_sec = day_ms / 1_000;
    let sec = total_sec % 60;
    let min = (total_sec / 60) % 60;
    let hour = total_sec / 3_600;
    let buf = [
        b'0' + (hour / 10) as u8,
        b'0' + (hour % 10) as u8,
        b':',
        b'0' + (min / 10) as u8,
        b'0' + (min % 10) as u8,
        b':',
        b'0' + (sec / 10) as u8,
        b'0' + (sec % 10) as u8,
    ];
    let text = std::str::from_utf8(&buf).unwrap_or("--:--:--");
    SmolStr::new(text)
}
