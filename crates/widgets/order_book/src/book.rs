use std::collections::BTreeMap;

use data_core::decimal::{
    Decimal, decimal_ceil_to_tick, decimal_floor_to_tick, format_decimal_places,
};
use market_model::{
    market::{OrderBookLevel, OrderBookSnapshot, OrderBookUpdate},
    venue::VenueId,
};
use rust_decimal::prelude::ToPrimitive as _;
use smol_str::{SmolStr, format_smolstr};

use crate::{depth::AdaptiveDepthState, grouping::AdaptiveGroupingState};

pub const MAX_RAW_LEVELS_PER_SIDE: usize = 5_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BookSide {
    Ask,
    Bid,
}

impl BookSide {
    pub const fn opposite(self) -> Self {
        match self {
            Self::Ask => Self::Bid,
            Self::Bid => Self::Ask,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ListingPrecision {
    pub price_tick: Decimal,
    pub quantity_tick: Decimal,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TickDirection {
    Up,
    Down,
    #[default]
    Flat,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContinuityOutcome {
    Snapshot,
    Contiguous,
    Stale,
    GapDetected,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SyncReconcile {
    Synced {
        snapshot: OrderBookSnapshot,
        buffered: Vec<OrderBookUpdate>,
    },
    SnapshotBehind,
    BufferGap,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GroupedLevel {
    pub price: Decimal,
    pub amount: Decimal,
    pub total: Decimal,
    pub notional_cum: Decimal,
    pub depth_ratio: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RangeSummary {
    pub avg_price: Decimal,
    pub sum_amount: Decimal,
    pub sum_notional: Decimal,
    pub levels: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GroupedBookSnapshot {
    pub asks: Vec<GroupedLevel>,
    pub bids: Vec<GroupedLevel>,
    pub mid_price: Option<Decimal>,
    pub spread: Option<Decimal>,
    pub tick_direction: TickDirection,
    pub bid_ratio: f32,
    pub ask_ratio: f32,
    pub step_places: u32,
    pub qty_places: u32,
    pub tick_places: u32,
    pub is_empty: bool,
}

impl Default for GroupedBookSnapshot {
    fn default() -> Self {
        Self {
            asks: Vec::new(),
            bids: Vec::new(),
            mid_price: None,
            spread: None,
            tick_direction: TickDirection::Flat,
            bid_ratio: 0.5,
            ask_ratio: 0.5,
            step_places: 0,
            qty_places: 0,
            tick_places: 0,
            is_empty: true,
        }
    }
}

impl GroupedBookSnapshot {
    pub fn side_levels(&self, side: BookSide) -> &[GroupedLevel] {
        match side {
            BookSide::Ask => &self.asks,
            BookSide::Bid => &self.bids,
        }
    }

    pub fn range_summary(&self, side: BookSide, max_rank: usize) -> Option<RangeSummary> {
        let levels = self.side_levels(side);
        if levels.is_empty() {
            return None;
        }
        let idx = max_rank.min(levels.len() - 1);
        let level = levels[idx];
        let avg_price = if level.total > Decimal::ZERO {
            level
                .notional_cum
                .checked_div(level.total)
                .unwrap_or(level.price)
        } else {
            level.price
        };
        Some(RangeSummary {
            avg_price,
            sum_amount: level.total,
            sum_notional: level.notional_cum,
            levels: idx + 1,
        })
    }

    pub fn window_cutoffs(&self, window_size: usize) -> (Option<Decimal>, Option<Decimal>) {
        let ask_cutoff = (window_size > 0 && self.asks.len() >= window_size)
            .then(|| self.asks.last().map(|l| l.price))
            .flatten();
        let bid_cutoff = (window_size > 0 && self.bids.len() >= window_size)
            .then(|| self.bids.last().map(|l| l.price))
            .flatten();
        (ask_cutoff, bid_cutoff)
    }

    pub fn format_mid_price_text(&self) -> SmolStr {
        self.mid_price.map_or_else(
            || SmolStr::new_static("--"),
            |price| format_mid_price_places(price, self.tick_places),
        )
    }

    pub fn format_spread_text(&self) -> SmolStr {
        self.spread.map_or_else(
            || SmolStr::new_static("--"),
            |price| format_decimal_places(price, self.tick_places),
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QuantityUnitLabel {
    Asset(SmolStr),
    Contracts,
    OutcomeTokens,
}

#[derive(Clone, Debug)]
pub struct ListingDisplayMeta {
    pub venue: VenueId,
    pub precision: ListingPrecision,
    pub quote_label: SmolStr,
    pub amount_unit: QuantityUnitLabel,
    pub route_depth: u16,
}

#[derive(Clone, Debug)]
pub struct OrderBookWarm {
    pub grouped: GroupedBookSnapshot,
    pub meta: ListingDisplayMeta,
    pub grouping: AdaptiveGroupingState,
    pub depth: AdaptiveDepthState,
}

#[derive(Clone, Debug, Default)]
pub struct OrderBookEngine {
    asks: BTreeMap<Decimal, Decimal>,
    bids: BTreeMap<Decimal, Decimal>,
    sequence: Option<u64>,
    last_mid: Option<Decimal>,
    tick_direction: TickDirection,
}

impl OrderBookEngine {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.asks.clear();
        self.bids.clear();
        self.sequence = None;
        self.last_mid = None;
        self.tick_direction = TickDirection::Flat;
    }

    pub const fn sequence(&self) -> Option<u64> {
        self.sequence
    }

    pub fn is_empty(&self) -> bool {
        self.asks.is_empty() && self.bids.is_empty()
    }

    pub fn raw_ask_count(&self) -> usize {
        self.asks.len()
    }

    pub fn raw_bid_count(&self) -> usize {
        self.bids.len()
    }

    pub fn raw_depth(&self) -> usize {
        self.asks.len().max(self.bids.len())
    }

    pub fn best_ask(&self) -> Option<Decimal> {
        self.asks.keys().next().copied()
    }

    pub fn best_bid(&self) -> Option<Decimal> {
        self.bids.keys().next_back().copied()
    }

    pub fn mid_price(&self) -> Option<Decimal> {
        match (self.best_bid(), self.best_ask()) {
            (Some(bid), Some(ask)) => Some(average_price(bid, ask)),
            (Some(bid), None) => Some(bid),
            (None, Some(ask)) => Some(ask),
            (None, None) => None,
        }
    }

    pub fn spread(&self) -> Option<Decimal> {
        let bid = self.best_bid()?;
        let ask = self.best_ask()?;
        ask.checked_sub(bid).filter(|s| *s >= Decimal::ZERO)
    }

    pub fn raw_book_span(&self) -> Decimal {
        side_span_asks(&self.asks).max(side_span_bids(&self.bids))
    }

    pub const fn tick_direction(&self) -> TickDirection {
        self.tick_direction
    }

    pub fn update_affects_window(
        &self,
        update: &OrderBookUpdate,
        ask_cutoff: Option<Decimal>,
        bid_cutoff: Option<Decimal>,
    ) -> bool {
        if update.is_snapshot {
            return true;
        }
        let ask_hit = !update.asks.is_empty()
            && match ask_cutoff {
                Some(cutoff) => update.asks.iter().any(|l| l.price <= cutoff),
                None => true,
            };
        if ask_hit {
            return true;
        }
        !update.bids.is_empty()
            && match bid_cutoff {
                Some(cutoff) => update.bids.iter().any(|l| l.price >= cutoff),
                None => true,
            }
    }

    pub fn apply_snapshot(&mut self, snapshot: &OrderBookSnapshot) -> Option<TickDirection> {
        self.asks.clear();
        self.bids.clear();
        apply_side_levels(&mut self.asks, &snapshot.asks);
        apply_side_levels(&mut self.bids, &snapshot.bids);
        trim_asks(&mut self.asks);
        trim_bids(&mut self.bids);
        self.sequence = Some(snapshot.sequence);
        self.update_mid_tick()
    }

    pub fn apply_update(
        &mut self,
        update: &OrderBookUpdate,
    ) -> (ContinuityOutcome, Option<TickDirection>) {
        if update.is_snapshot {
            self.asks.clear();
            self.bids.clear();
            apply_side_levels(&mut self.asks, &update.asks);
            apply_side_levels(&mut self.bids, &update.bids);
            trim_asks(&mut self.asks);
            trim_bids(&mut self.bids);
            self.sequence = Some(update.last_sequence);
            return (ContinuityOutcome::Snapshot, self.update_mid_tick());
        }

        let outcome = match self.sequence {
            Some(current) => check_live_continuity(current, update),
            None => ContinuityOutcome::Contiguous,
        };
        if !matches!(outcome, ContinuityOutcome::Contiguous) {
            return (outcome, None);
        }

        apply_side_levels(&mut self.asks, &update.asks);
        apply_side_levels(&mut self.bids, &update.bids);
        trim_asks(&mut self.asks);
        trim_bids(&mut self.bids);
        self.sequence = Some(update.last_sequence);
        (ContinuityOutcome::Contiguous, self.update_mid_tick())
    }

    pub fn apply_synced(
        &mut self,
        snapshot: &OrderBookSnapshot,
        buffered: &[OrderBookUpdate],
    ) -> Option<TickDirection> {
        let mut tick = self.apply_snapshot(snapshot);
        for update in buffered {
            if update.is_snapshot {
                self.asks.clear();
                self.bids.clear();
            }
            apply_side_levels(&mut self.asks, &update.asks);
            apply_side_levels(&mut self.bids, &update.bids);
            trim_asks(&mut self.asks);
            trim_bids(&mut self.bids);
            self.sequence = Some(update.last_sequence);
            if let Some(next_tick) = self.update_mid_tick() {
                tick = Some(next_tick);
            }
        }
        tick
    }

    pub fn group(
        &self,
        precision: ListingPrecision,
        price_step: Decimal,
        effective_tick: Decimal,
        window_size: usize,
    ) -> GroupedBookSnapshot {
        let mut out = GroupedBookSnapshot::default();
        self.group_into(precision, price_step, effective_tick, window_size, &mut out);
        out
    }

    pub fn group_into(
        &self,
        precision: ListingPrecision,
        price_step: Decimal,
        effective_tick: Decimal,
        window_size: usize,
        out: &mut GroupedBookSnapshot,
    ) {
        let tick = if effective_tick > Decimal::ZERO {
            effective_tick.normalize()
        } else {
            precision.price_tick.normalize()
        };
        let step = if price_step > Decimal::ZERO {
            price_step.normalize()
        } else {
            tick
        };
        let step_places = step.scale();
        let qty_places = precision.quantity_tick.normalize().scale();
        let tick_places = tick.scale();

        let ask_max = group_side_stream(
            self.asks.iter().map(|(&p, &q)| (p, q)),
            step,
            window_size,
            ceil_to_step,
            &mut out.asks,
        );
        let bid_max = group_side_stream(
            self.bids.iter().rev().map(|(&p, &q)| (p, q)),
            step,
            window_size,
            floor_to_step,
            &mut out.bids,
        );

        let total_sum = ask_max + bid_max;
        let (bid_ratio, ask_ratio) = if total_sum <= 0.0 {
            (0.5, 0.5)
        } else {
            let bid = (bid_max / total_sum).clamp(0.0, 1.0) as f32;
            (bid, (1.0 - bid).clamp(0.0, 1.0))
        };

        let is_empty = out.asks.is_empty() && out.bids.is_empty();
        out.mid_price = self.mid_price();
        out.spread = self.spread();
        out.tick_direction = if is_empty {
            TickDirection::Flat
        } else {
            self.tick_direction
        };
        out.bid_ratio = bid_ratio;
        out.ask_ratio = ask_ratio;
        out.step_places = step_places;
        out.qty_places = qty_places;
        out.tick_places = tick_places;
        out.is_empty = is_empty;
    }

    fn update_mid_tick(&mut self) -> Option<TickDirection> {
        let next_mid = self.mid_price();
        let previous = self.last_mid;
        self.last_mid = next_mid;
        match (previous, next_mid) {
            (Some(prev), Some(next)) if next > prev => {
                self.tick_direction = TickDirection::Up;
                Some(TickDirection::Up)
            }
            (Some(prev), Some(next)) if next < prev => {
                self.tick_direction = TickDirection::Down;
                Some(TickDirection::Down)
            }
            (_, None) => {
                self.tick_direction = TickDirection::Flat;
                None
            }
            _ => None,
        }
    }
}

fn group_side_stream(
    iter: impl Iterator<Item = (Decimal, Decimal)>,
    step: Decimal,
    window_size: usize,
    bucket_fn: fn(Decimal, Decimal) -> Decimal,
    out: &mut Vec<GroupedLevel>,
) -> f64 {
    out.clear();
    if window_size == 0 {
        return 0.0;
    }
    if out.capacity() < window_size {
        out.reserve(window_size - out.capacity());
    }
    let mut cur_bucket: Option<(Decimal, Decimal)> = None;
    let mut cum_qty = Decimal::ZERO;
    let mut cum_notional = Decimal::ZERO;

    for (price, qty) in iter {
        let bucket = bucket_fn(price, step);
        match cur_bucket {
            Some((bp, ref mut bq)) if bp == bucket => {
                *bq = bq.saturating_add(qty);
            }
            Some((bp, bq)) => {
                cum_qty = cum_qty.saturating_add(bq);
                cum_notional = cum_notional.saturating_add(bp.saturating_mul(bq));
                out.push(GroupedLevel {
                    price: bp,
                    amount: bq,
                    total: cum_qty,
                    notional_cum: cum_notional,
                    depth_ratio: 0.0,
                });
                if out.len() >= window_size {
                    cur_bucket = None;
                    break;
                }
                cur_bucket = Some((bucket, qty));
            }
            None => {
                cur_bucket = Some((bucket, qty));
            }
        }
    }

    if let Some((bp, bq)) = cur_bucket
        && out.len() < window_size
    {
        cum_qty = cum_qty.saturating_add(bq);
        cum_notional = cum_notional.saturating_add(bp.saturating_mul(bq));
        out.push(GroupedLevel {
            price: bp,
            amount: bq,
            total: cum_qty,
            notional_cum: cum_notional,
            depth_ratio: 0.0,
        });
    }

    let max_total = cum_qty.to_f64().unwrap_or(0.0);
    if max_total > 0.0 {
        let inv = 1.0 / max_total;
        for level in out.iter_mut() {
            level.depth_ratio = (level.total.to_f64().unwrap_or(0.0) * inv).clamp(0.0, 1.0) as f32;
        }
    }
    max_total
}

pub fn ceil_to_step(price: Decimal, step: Decimal) -> Decimal {
    decimal_ceil_to_tick(price, step).unwrap_or(price)
}

pub fn floor_to_step(price: Decimal, step: Decimal) -> Decimal {
    decimal_floor_to_tick(price, step).unwrap_or(price)
}

fn side_span_asks(asks: &BTreeMap<Decimal, Decimal>) -> Decimal {
    let Some(&best) = asks.keys().next() else {
        return Decimal::ZERO;
    };
    let far = if asks.len() >= 8 {
        asks.keys().rev().nth(1).copied()
    } else {
        asks.keys().next_back().copied()
    };
    far.and_then(|f| f.checked_sub(best))
        .filter(|d| *d > Decimal::ZERO)
        .unwrap_or(Decimal::ZERO)
}

fn side_span_bids(bids: &BTreeMap<Decimal, Decimal>) -> Decimal {
    let Some(&best) = bids.keys().next_back() else {
        return Decimal::ZERO;
    };
    let far = if bids.len() >= 8 {
        bids.keys().nth(1).copied()
    } else {
        bids.keys().next().copied()
    };
    far.and_then(|f| best.checked_sub(f))
        .filter(|d| *d > Decimal::ZERO)
        .unwrap_or(Decimal::ZERO)
}

pub fn format_mid_price(price: Decimal, base_tick: Decimal) -> SmolStr {
    format_mid_price_places(price, base_tick.normalize().scale())
}

pub fn format_mid_price_places(price: Decimal, base_places: u32) -> SmolStr {
    let needed_places = price.normalize().scale();
    if needed_places <= base_places {
        return format_decimal_places(price, base_places);
    }
    let display_places = (base_places + 1).min(18);
    format_decimal_places(price, display_places)
}

pub fn format_ratio_percent(ratio: f32) -> SmolStr {
    let pct = if ratio.is_finite() {
        (ratio * 100.0).clamp(0.0, 100.0)
    } else {
        50.0
    };
    format_smolstr!("{pct:.1}%")
}

pub fn format_notional(value: Decimal, tick_places: u32) -> SmolStr {
    let places = tick_places.clamp(2, 4);
    format_decimal_places(value.round_dp(places), places)
}

fn average_price(bid: Decimal, ask: Decimal) -> Decimal {
    bid.checked_add(ask).map_or_else(
        || (bid / Decimal::TWO) + (ask / Decimal::TWO),
        |sum| sum / Decimal::TWO,
    )
}

fn apply_side_levels(side: &mut BTreeMap<Decimal, Decimal>, levels: &[OrderBookLevel]) {
    for level in levels {
        if level.quantity <= Decimal::ZERO {
            side.remove(&level.price);
        } else {
            side.insert(level.price, level.quantity);
        }
    }
}

fn trim_asks(asks: &mut BTreeMap<Decimal, Decimal>) {
    while asks.len() > MAX_RAW_LEVELS_PER_SIDE {
        asks.pop_last();
    }
}

fn trim_bids(bids: &mut BTreeMap<Decimal, Decimal>) {
    while bids.len() > MAX_RAW_LEVELS_PER_SIDE {
        bids.pop_first();
    }
}

pub fn check_live_continuity(current: u64, update: &OrderBookUpdate) -> ContinuityOutcome {
    if update.is_snapshot {
        return ContinuityOutcome::Snapshot;
    }
    if update.last_sequence <= current {
        return ContinuityOutcome::Stale;
    }
    if let Some(prev) = update.previous_sequence {
        if prev == current {
            ContinuityOutcome::Contiguous
        } else {
            ContinuityOutcome::GapDetected
        }
    } else if update.first_sequence <= current.saturating_add(1) {
        ContinuityOutcome::Contiguous
    } else {
        ContinuityOutcome::GapDetected
    }
}

pub fn reconcile_snapshot_and_buffer(
    snapshot: OrderBookSnapshot,
    buffered: &[OrderBookUpdate],
) -> SyncReconcile {
    let mut start_idx = 0usize;
    if let Some(ws_snap_idx) = buffered.iter().rposition(|u| u.is_snapshot) {
        let ws_snap = &buffered[ws_snap_idx];
        if ws_snap.last_sequence >= snapshot.sequence {
            start_idx = ws_snap_idx;
            let mut applied = Vec::with_capacity(buffered.len() - start_idx);
            let mut cursor = ws_snap.last_sequence;
            applied.push(ws_snap.clone());
            for update in &buffered[(start_idx + 1)..] {
                match check_live_continuity(cursor, update) {
                    ContinuityOutcome::Snapshot | ContinuityOutcome::Contiguous => {
                        cursor = update.last_sequence;
                        applied.push(update.clone());
                    }
                    ContinuityOutcome::Stale => {}
                    ContinuityOutcome::GapDetected => return SyncReconcile::BufferGap,
                }
            }
            return SyncReconcile::Synced {
                snapshot,
                buffered: applied,
            };
        }
        start_idx = ws_snap_idx + 1;
    }

    let relevant: Vec<&OrderBookUpdate> = buffered[start_idx..]
        .iter()
        .filter(|u| u.last_sequence > snapshot.sequence)
        .collect();

    let Some(first_update) = relevant.first() else {
        return SyncReconcile::Synced {
            snapshot,
            buffered: Vec::new(),
        };
    };

    if !snapshot_bridges_first_update(snapshot.sequence, first_update) {
        return SyncReconcile::SnapshotBehind;
    }

    let mut applied = Vec::with_capacity(relevant.len());
    let mut cursor = first_update.last_sequence;
    applied.push((*first_update).clone());

    for update in relevant.into_iter().skip(1) {
        match check_live_continuity(cursor, update) {
            ContinuityOutcome::Snapshot | ContinuityOutcome::Contiguous => {
                cursor = update.last_sequence;
                applied.push(update.clone());
            }
            ContinuityOutcome::Stale => {}
            ContinuityOutcome::GapDetected => return SyncReconcile::BufferGap,
        }
    }

    SyncReconcile::Synced {
        snapshot,
        buffered: applied,
    }
}

fn snapshot_bridges_first_update(snapshot_seq: u64, update: &OrderBookUpdate) -> bool {
    if update.is_snapshot {
        return true;
    }
    if update.last_sequence <= snapshot_seq {
        return true;
    }
    if let Some(prev) = update.previous_sequence {
        prev <= snapshot_seq || update.first_sequence <= snapshot_seq.saturating_add(1)
    } else {
        update.first_sequence <= snapshot_seq.saturating_add(1)
    }
}
