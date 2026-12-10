use std::collections::BTreeMap;

use data_core::{Decimal, decimal_ceil_to_tick, decimal_floor_to_tick, format_decimal_places};
use market_model::{OrderBookLevel, OrderBookSnapshot, OrderBookUpdate};
use rust_decimal::prelude::ToPrimitive as _;
use smol_str::{SmolStr, format_smolstr};

pub const MAX_RAW_LEVELS_PER_SIDE: usize = 5_000;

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

#[derive(Clone, Debug, PartialEq)]
pub struct GroupedLevel {
    pub price: Decimal,
    pub amount: Decimal,
    pub total: Decimal,
    pub price_text: SmolStr,
    pub amount_text: SmolStr,
    pub total_text: SmolStr,
    pub depth_ratio: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GroupedBookSnapshot {
    pub asks: Vec<GroupedLevel>,
    pub bids: Vec<GroupedLevel>,
    pub mid_price: Option<Decimal>,
    pub spread: Option<Decimal>,
    pub mid_price_text: SmolStr,
    pub spread_text: SmolStr,
    pub tick_direction: TickDirection,
    pub bid_ratio: f32,
    pub ask_ratio: f32,
    pub is_empty: bool,
}

impl Default for GroupedBookSnapshot {
    fn default() -> Self {
        Self {
            asks: Vec::new(),
            bids: Vec::new(),
            mid_price: None,
            spread: None,
            mid_price_text: SmolStr::new_static("--"),
            spread_text: SmolStr::new_static("--"),
            tick_direction: TickDirection::Flat,
            bid_ratio: 0.5,
            ask_ratio: 0.5,
            is_empty: true,
        }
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
    pub precision: ListingPrecision,
    pub quote_label: SmolStr,
    pub amount_unit: QuantityUnitLabel,
    pub route_depth: u16,
}

#[derive(Clone, Debug)]
pub struct OrderBookWarm {
    pub grouped: GroupedBookSnapshot,
    pub meta: ListingDisplayMeta,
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

    pub const fn tick_direction(&self) -> TickDirection {
        self.tick_direction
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
        price_multiplier: u32,
        window_size: usize,
    ) -> GroupedBookSnapshot {
        let step = effective_price_step(precision.price_tick, price_multiplier);
        let step_places = step.normalize().scale();
        let qty_places = precision.quantity_tick.normalize().scale();
        let tick_places = precision.price_tick.normalize().scale();

        let mut grouped_asks: BTreeMap<Decimal, Decimal> = BTreeMap::new();
        for (&price, &qty) in &self.asks {
            let bucket = ceil_to_step(price, step);
            let entry = grouped_asks.entry(bucket).or_insert(Decimal::ZERO);
            *entry = entry.saturating_add(qty);
        }

        let mut grouped_bids: BTreeMap<Decimal, Decimal> = BTreeMap::new();
        for (&price, &qty) in &self.bids {
            let bucket = floor_to_step(price, step);
            let entry = grouped_bids.entry(bucket).or_insert(Decimal::ZERO);
            *entry = entry.saturating_add(qty);
        }

        let mut asks = Vec::with_capacity(window_size.min(grouped_asks.len()));
        let mut ask_cum = Decimal::ZERO;
        for (price, amount) in grouped_asks.into_iter().take(window_size) {
            ask_cum = ask_cum.saturating_add(amount);
            asks.push(GroupedLevel {
                price,
                amount,
                total: ask_cum,
                price_text: format_decimal_places(price, step_places),
                amount_text: format_decimal_places(amount, qty_places),
                total_text: format_decimal_places(ask_cum, qty_places),
                depth_ratio: 0.0,
            });
        }
        let ask_max = ask_cum.to_f64().unwrap_or(0.0);
        if ask_max > 0.0 {
            for level in &mut asks {
                level.depth_ratio =
                    (level.total.to_f64().unwrap_or(0.0) / ask_max).clamp(0.0, 1.0) as f32;
            }
        }

        let mut bids = Vec::with_capacity(window_size.min(grouped_bids.len()));
        let mut bid_cum = Decimal::ZERO;
        for (price, amount) in grouped_bids.into_iter().rev().take(window_size) {
            bid_cum = bid_cum.saturating_add(amount);
            bids.push(GroupedLevel {
                price,
                amount,
                total: bid_cum,
                price_text: format_decimal_places(price, step_places),
                amount_text: format_decimal_places(amount, qty_places),
                total_text: format_decimal_places(bid_cum, qty_places),
                depth_ratio: 0.0,
            });
        }
        let bid_max = bid_cum.to_f64().unwrap_or(0.0);
        if bid_max > 0.0 {
            for level in &mut bids {
                level.depth_ratio =
                    (level.total.to_f64().unwrap_or(0.0) / bid_max).clamp(0.0, 1.0) as f32;
            }
        }

        let total_sum = ask_max + bid_max;
        let (bid_ratio, ask_ratio) = if total_sum <= 0.0 {
            (0.5, 0.5)
        } else {
            let bid = (bid_max / total_sum).clamp(0.0, 1.0) as f32;
            (bid, (1.0 - bid).clamp(0.0, 1.0))
        };

        let mid_price = self.mid_price();
        let spread = self.spread();
        let mid_price_text = mid_price.map_or_else(
            || SmolStr::new_static("--"),
            |price| format_mid_price(price, precision.price_tick),
        );
        let spread_text = spread.map_or_else(
            || SmolStr::new_static("--"),
            |price| format_decimal_places(price, tick_places),
        );
        let is_empty = asks.is_empty() && bids.is_empty();

        GroupedBookSnapshot {
            asks,
            bids,
            mid_price,
            spread,
            mid_price_text,
            spread_text,
            tick_direction: if is_empty {
                TickDirection::Flat
            } else {
                self.tick_direction
            },
            bid_ratio,
            ask_ratio,
            is_empty,
        }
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

pub fn effective_price_step(base_tick: Decimal, multiplier: u32) -> Decimal {
    let mult = Decimal::from(multiplier.max(1));
    base_tick.checked_mul(mult).unwrap_or(base_tick).normalize()
}

pub fn ceil_to_step(price: Decimal, step: Decimal) -> Decimal {
    decimal_ceil_to_tick(price, step).unwrap_or(price)
}

pub fn floor_to_step(price: Decimal, step: Decimal) -> Decimal {
    decimal_floor_to_tick(price, step).unwrap_or(price)
}

pub fn format_step_label(base_tick: Decimal, multiplier: u32) -> SmolStr {
    let step = effective_price_step(base_tick, multiplier);
    format_smolstr!("{}", step.normalize())
}

pub fn format_mid_price(price: Decimal, base_tick: Decimal) -> SmolStr {
    let base_places = base_tick.normalize().scale();
    let needed_places = price.normalize().scale();
    if needed_places <= base_places {
        return format_decimal_places(price, base_places);
    }
    let display_places = (base_places + 1).min(18);
    format_decimal_places(price, display_places)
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
