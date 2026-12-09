use std::collections::BTreeMap;

use market_participants_model::{
    decimal::{Price, Quantity, Tick},
    listing::rules::ListingPrecision,
    market::book::{
        ListingOrderBook, ListingOrderBookLevel, ListingOrderBookUpdate, MarketSequence,
    },
};
use smol_str::{SmolStr, format_smolstr};

pub const MAX_RAW_LEVELS_PER_SIDE: usize = 5_000;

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
        snapshot: ListingOrderBook,
        buffered: Vec<ListingOrderBookUpdate>,
    },
    SnapshotBehind,
    BufferGap,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GroupedLevel {
    pub price: Price,
    pub amount: Quantity,
    pub total: Quantity,
    pub price_text: SmolStr,
    pub amount_text: SmolStr,
    pub total_text: SmolStr,
    pub depth_ratio: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GroupedBookSnapshot {
    pub asks: Vec<GroupedLevel>,
    pub bids: Vec<GroupedLevel>,
    pub mid_price: Option<Price>,
    pub spread: Option<Price>,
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
    asks: BTreeMap<Price, Quantity>,
    bids: BTreeMap<Price, Quantity>,
    sequence: Option<MarketSequence>,
    last_mid: Option<Price>,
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

    pub fn sequence(&self) -> Option<&MarketSequence> {
        self.sequence.as_ref()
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

    pub fn best_ask(&self) -> Option<Price> {
        self.asks.keys().next().copied()
    }

    pub fn best_bid(&self) -> Option<Price> {
        self.bids.keys().next_back().copied()
    }

    pub fn mid_price(&self) -> Option<Price> {
        match (self.best_bid(), self.best_ask()) {
            (Some(bid), Some(ask)) => Some(average_price(bid, ask)),
            (Some(bid), None) => Some(bid),
            (None, Some(ask)) => Some(ask),
            (None, None) => None,
        }
    }

    pub fn spread(&self) -> Option<Price> {
        let bid = self.best_bid()?;
        let ask = self.best_ask()?;
        ask.checked_sub(bid)
    }

    pub const fn tick_direction(&self) -> TickDirection {
        self.tick_direction
    }

    pub fn apply_snapshot(&mut self, snapshot: &ListingOrderBook) -> Option<TickDirection> {
        self.asks.clear();
        self.bids.clear();
        apply_side_levels(&mut self.asks, &snapshot.asks);
        apply_side_levels(&mut self.bids, &snapshot.bids);
        trim_asks(&mut self.asks);
        trim_bids(&mut self.bids);
        self.sequence = Some(snapshot.sequence.clone());
        self.update_mid_tick()
    }

    pub fn apply_update(
        &mut self,
        update: &ListingOrderBookUpdate,
    ) -> (ContinuityOutcome, Option<TickDirection>) {
        if update.snapshot {
            self.asks.clear();
            self.bids.clear();
            apply_side_levels(&mut self.asks, &update.asks);
            apply_side_levels(&mut self.bids, &update.bids);
            trim_asks(&mut self.asks);
            trim_bids(&mut self.bids);
            self.sequence = Some(update.last_sequence.clone());
            return (ContinuityOutcome::Snapshot, self.update_mid_tick());
        }

        let outcome = match &self.sequence {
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
        self.sequence = Some(update.last_sequence.clone());
        (ContinuityOutcome::Contiguous, self.update_mid_tick())
    }

    pub fn apply_synced(
        &mut self,
        snapshot: &ListingOrderBook,
        buffered: &[ListingOrderBookUpdate],
    ) -> Option<TickDirection> {
        let mut tick = self.apply_snapshot(snapshot);
        for update in buffered {
            if update.snapshot {
                self.asks.clear();
                self.bids.clear();
            }
            apply_side_levels(&mut self.asks, &update.asks);
            apply_side_levels(&mut self.bids, &update.bids);
            trim_asks(&mut self.asks);
            trim_bids(&mut self.bids);
            self.sequence = Some(update.last_sequence.clone());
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
        let qty_tick = precision.quantity_tick;

        let mut grouped_asks: BTreeMap<Price, Quantity> = BTreeMap::new();
        for (&price, &qty) in &self.asks {
            let bucket = ceil_to_step(price, step);
            let entry = grouped_asks.entry(bucket).or_insert(Quantity::ZERO);
            *entry = saturating_add_qty(*entry, qty);
        }

        let mut grouped_bids: BTreeMap<Price, Quantity> = BTreeMap::new();
        for (&price, &qty) in &self.bids {
            let bucket = floor_to_step(price, step);
            let entry = grouped_bids.entry(bucket).or_insert(Quantity::ZERO);
            *entry = saturating_add_qty(*entry, qty);
        }

        let mut asks = Vec::with_capacity(window_size.min(grouped_asks.len()));
        let mut ask_cum = Quantity::ZERO;
        for (price, amount) in grouped_asks.into_iter().take(window_size) {
            ask_cum = saturating_add_qty(ask_cum, amount);
            asks.push(GroupedLevel {
                price,
                amount,
                total: ask_cum,
                price_text: price.format_and_round_tick(step),
                amount_text: amount.format_and_round_tick(qty_tick),
                total_text: ask_cum.format_and_round_tick(qty_tick),
                depth_ratio: 0.0,
            });
        }
        let ask_max = ask_cum.inner() as f64;
        if ask_max > 0.0 {
            for level in &mut asks {
                level.depth_ratio = ((level.total.inner() as f64) / ask_max).clamp(0.0, 1.0) as f32;
            }
        }

        let mut bids = Vec::with_capacity(window_size.min(grouped_bids.len()));
        let mut bid_cum = Quantity::ZERO;
        for (price, amount) in grouped_bids.into_iter().rev().take(window_size) {
            bid_cum = saturating_add_qty(bid_cum, amount);
            bids.push(GroupedLevel {
                price,
                amount,
                total: bid_cum,
                price_text: price.format_and_round_tick(step),
                amount_text: amount.format_and_round_tick(qty_tick),
                total_text: bid_cum.format_and_round_tick(qty_tick),
                depth_ratio: 0.0,
            });
        }
        let bid_max = bid_cum.inner() as f64;
        if bid_max > 0.0 {
            for level in &mut bids {
                level.depth_ratio = ((level.total.inner() as f64) / bid_max).clamp(0.0, 1.0) as f32;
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
            |price| price.format_and_round_tick(precision.price_tick),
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

pub fn effective_price_step(base_tick: Tick, multiplier: u32) -> Tick {
    let mult = u128::from(multiplier.max(1));
    base_tick
        .inner()
        .checked_mul(mult)
        .and_then(|scaled| Tick::from_inner(scaled).ok())
        .unwrap_or(base_tick)
}

pub fn ceil_to_step(price: Price, step: Tick) -> Price {
    price.checked_ceil_to_tick(step).unwrap_or(price)
}

pub fn floor_to_step(price: Price, step: Tick) -> Price {
    price.checked_floor_to_tick(step)
}

pub fn format_step_label(base_tick: Tick, multiplier: u32) -> SmolStr {
    let step = effective_price_step(base_tick, multiplier);
    format_smolstr!("{step}")
}

pub fn format_mid_price(price: Price, base_tick: Tick) -> SmolStr {
    let base_places = base_tick.decimal_places();
    let needed_places = price.decimal_places();
    if needed_places <= base_places {
        return price.format_and_round_tick(base_tick);
    }
    let display_places = (base_places + 1).min(18);
    format_fixed_places(price.inner(), display_places)
}

fn format_fixed_places(raw: u128, places: usize) -> SmolStr {
    const SCALE: u128 = 1_000_000_000_000_000_000;
    let integer = raw / SCALE;
    if places == 0 {
        return format_smolstr!("{integer}");
    }
    let frac_scale = 10_u128.pow((18 - places) as u32);
    let fractional = (raw % SCALE) / frac_scale;
    format_smolstr!("{integer}.{fractional:0>places$}")
}

fn average_price(bid: Price, ask: Price) -> Price {
    let a = bid.inner();
    let b = ask.inner();
    Price::from_inner((a / 2) + (b / 2) + ((a & 1) & (b & 1)))
}

fn saturating_add_qty(left: Quantity, right: Quantity) -> Quantity {
    Quantity::from_inner(left.inner().saturating_add(right.inner()))
}

fn apply_side_levels(side: &mut BTreeMap<Price, Quantity>, levels: &[ListingOrderBookLevel]) {
    for level in levels {
        if level.quantity.value.is_zero() {
            side.remove(&level.price.value);
        } else {
            side.insert(level.price.value, level.quantity.value);
        }
    }
}

fn trim_asks(asks: &mut BTreeMap<Price, Quantity>) {
    while asks.len() > MAX_RAW_LEVELS_PER_SIDE {
        asks.pop_last();
    }
}

fn trim_bids(bids: &mut BTreeMap<Price, Quantity>) {
    while bids.len() > MAX_RAW_LEVELS_PER_SIDE {
        bids.pop_first();
    }
}

pub fn check_live_continuity(
    current: &MarketSequence,
    update: &ListingOrderBookUpdate,
) -> ContinuityOutcome {
    if update.snapshot {
        return ContinuityOutcome::Snapshot;
    }
    match (current, &update.first_sequence, &update.last_sequence) {
        (
            MarketSequence::Numeric(cur),
            MarketSequence::Numeric(first),
            MarketSequence::Numeric(last),
        ) => {
            if *last <= *cur {
                return ContinuityOutcome::Stale;
            }
            if let Some(MarketSequence::Numeric(prev)) = &update.previous_sequence {
                if *prev == *cur {
                    ContinuityOutcome::Contiguous
                } else {
                    ContinuityOutcome::GapDetected
                }
            } else if *first <= cur.saturating_add(1) {
                ContinuityOutcome::Contiguous
            } else {
                ContinuityOutcome::GapDetected
            }
        }
        (MarketSequence::Native(cur), MarketSequence::Native(_), MarketSequence::Native(last)) => {
            if last <= cur {
                return ContinuityOutcome::Stale;
            }
            if let Some(MarketSequence::Native(prev)) = &update.previous_sequence {
                if prev == cur {
                    ContinuityOutcome::Contiguous
                } else {
                    ContinuityOutcome::GapDetected
                }
            } else {
                ContinuityOutcome::Contiguous
            }
        }
        _ => ContinuityOutcome::GapDetected,
    }
}

pub fn reconcile_snapshot_and_buffer(
    snapshot: ListingOrderBook,
    buffered: &[ListingOrderBookUpdate],
) -> SyncReconcile {
    let mut start_idx = 0usize;
    if let Some(ws_snap_idx) = buffered.iter().rposition(|u| u.snapshot) {
        let ws_snap = &buffered[ws_snap_idx];
        if ws_snap.last_sequence.is_after(&snapshot.sequence) == Some(true)
            || ws_snap.last_sequence == snapshot.sequence
        {
            start_idx = ws_snap_idx;
            let mut applied = Vec::with_capacity(buffered.len() - start_idx);
            let mut cursor = ws_snap.last_sequence.clone();
            applied.push(ws_snap.clone());
            for update in &buffered[(start_idx + 1)..] {
                match check_live_continuity(&cursor, update) {
                    ContinuityOutcome::Snapshot | ContinuityOutcome::Contiguous => {
                        cursor = update.last_sequence.clone();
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

    let relevant: Vec<&ListingOrderBookUpdate> = buffered[start_idx..]
        .iter()
        .filter(|u| u.last_sequence.is_after(&snapshot.sequence) == Some(true))
        .collect();

    let Some(first_update) = relevant.first() else {
        return SyncReconcile::Synced {
            snapshot,
            buffered: Vec::new(),
        };
    };

    if !snapshot_bridges_first_update(&snapshot.sequence, first_update) {
        return SyncReconcile::SnapshotBehind;
    }

    let mut applied = Vec::with_capacity(relevant.len());
    let mut cursor = first_update.last_sequence.clone();
    applied.push((*first_update).clone());

    for update in relevant.into_iter().skip(1) {
        match check_live_continuity(&cursor, update) {
            ContinuityOutcome::Snapshot | ContinuityOutcome::Contiguous => {
                cursor = update.last_sequence.clone();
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

fn snapshot_bridges_first_update(
    snapshot_seq: &MarketSequence,
    update: &ListingOrderBookUpdate,
) -> bool {
    if update.snapshot {
        return true;
    }
    match (snapshot_seq, &update.first_sequence, &update.last_sequence) {
        (
            MarketSequence::Numeric(snap),
            MarketSequence::Numeric(first),
            MarketSequence::Numeric(last),
        ) => {
            if *last <= *snap {
                return true;
            }
            if let Some(MarketSequence::Numeric(prev)) = &update.previous_sequence {
                *prev <= *snap || *first <= snap.saturating_add(1)
            } else {
                *first <= snap.saturating_add(1)
            }
        }
        (
            MarketSequence::Native(snap),
            MarketSequence::Native(first),
            MarketSequence::Native(last),
        ) => {
            if last <= snap {
                return true;
            }
            if let Some(MarketSequence::Native(prev)) = &update.previous_sequence {
                prev <= snap || first <= snap
            } else {
                true
            }
        }
        _ => false,
    }
}
