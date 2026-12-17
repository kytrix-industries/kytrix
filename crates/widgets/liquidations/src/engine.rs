use std::{cmp::Ordering, collections::VecDeque};

use ahash::{AHashMap, AHashSet};
use data_core::{Decimal, UnixMillis};
use market_model::{
    CapabilityId, CatalogSnapshot, ForceOrder, InstrumentKind, ListingInfo, ListingKey,
    PositionSide, QuantityKind, VenueId, VenueRoute, venues_supporting,
};
use rust_decimal::prelude::ToPrimitive as _;
use smol_str::{SmolStr, format_smolstr};
use ui::kit::icon::IconName;

use crate::{
    config::{LiquidationsConfig, MinNotionalFilter, StatsTimeWindow},
    flash::FlashCandidate,
    format::venue_brand_icon,
};

pub const MAX_RAW_ORDERS: usize = 2_000;
pub const MAX_STATS_EVENTS: usize = 65_536;
pub const LARGE_ADAPTIVE_FLOOR_USD: f64 = 50_000.0;
pub const LARGE_FIXED_USD: f64 = 100_000.0;
pub const WHALE_FIXED_USD: f64 = 500_000.0;
pub const MIN_ADAPTIVE_SAMPLES: usize = 12;
pub const ADAPTIVE_MEAN_MULTIPLIER: f64 = 4.0;
const SCALE_REFRESH_STRIDE: u32 = 32;
const WINDOW_5M_MS: i64 = 300_000;
const WINDOW_15M_MS: i64 = 900_000;
const WINDOW_1H_MS: i64 = 3_600_000;

const _: () = assert!(std::mem::size_of::<RawOrder>() <= 96);
const _: () = assert!(std::mem::size_of::<StatsEvent>() <= 32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ListingId(u32);

impl ListingId {
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LiquidationTier {
    #[default]
    Normal,
    Large,
    Whale,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StreamLane {
    Primary,
    SplitShort,
    SplitLong,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VenueMask(u16);

impl VenueMask {
    pub const ALL: Self = Self(u16::MAX);

    pub const fn bit(venue: VenueId) -> u16 {
        1u16 << (venue as u8)
    }

    pub fn from_selected(selected: &[VenueId]) -> Self {
        if selected.is_empty() {
            return Self::ALL;
        }
        let mut mask = 0u16;
        for &venue in selected {
            mask |= Self::bit(venue);
        }
        Self(mask)
    }

    pub const fn allows(self, venue: VenueId) -> bool {
        (self.0 & Self::bit(venue)) != 0
    }

    pub const fn intersects(self, other: Self) -> bool {
        (self.0 & other.0) != 0
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InternedListing {
    pub id: ListingId,
    pub key: ListingKey,
    pub venue: VenueId,
    pub venue_icon: IconName,
    pub quantity_kind: QuantityKind,
    pub contract_size: Option<Decimal>,
    pub is_inverse: bool,
    pub price_decimals: u32,
    pub qty_decimals: u32,
    pub base: SmolStr,
    pub quote: SmolStr,
    pub unified_symbol: SmolStr,
    pub matches_symbol_filter: bool,
}

impl InternedListing {
    fn from_info(id: ListingId, info: &ListingInfo, selected_symbols: &AHashSet<SmolStr>) -> Self {
        let is_inverse = info.quantity_kind == QuantityKind::Contracts
            && info
                .settle()
                .is_some_and(|s| !s.is_empty() && s.eq_ignore_ascii_case(info.base()));
        let base = if !info.base().is_empty() {
            SmolStr::new(info.base())
        } else {
            info.key.symbol.clone()
        };
        let quote = if !info.quote().is_empty() {
            SmolStr::new(info.quote())
        } else {
            SmolStr::new_static("USD")
        };
        let unified_symbol = info.unified_symbol();
        let matches_symbol_filter =
            selected_symbols.is_empty() || selected_symbols.contains(&unified_symbol);
        let price_decimals = if info.price_tick > Decimal::ZERO {
            info.price_decimals()
        } else {
            2
        };
        let qty_decimals = if info.qty_step > Decimal::ZERO {
            info.qty_decimals()
        } else {
            3
        };
        Self {
            id,
            key: info.key.clone(),
            venue: info.key.route.venue,
            venue_icon: venue_brand_icon(info.key.route.venue),
            quantity_kind: info.quantity_kind,
            contract_size: info.contract_size,
            is_inverse,
            price_decimals,
            qty_decimals,
            base,
            quote,
            unified_symbol,
            matches_symbol_filter,
        }
    }

    pub fn contract_unit_label(&self) -> SmolStr {
        let Some(ct) = self.contract_size else {
            return SmolStr::new_static("");
        };
        let unit = if self.is_inverse {
            self.quote.as_str()
        } else {
            self.base.as_str()
        };
        format_smolstr!("{} {unit}", ct.normalize())
    }
}

pub type OrderSortKey = (UnixMillis, u64);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RawOrder {
    pub id: u64,
    pub timestamp: UnixMillis,
    pub listing_id: ListingId,
    pub venue: VenueId,
    pub position_side: PositionSide,
    pub price: Decimal,
    pub raw_quantity: Decimal,
    pub base_quantity: Decimal,
    pub notional: Decimal,
    pub notional_f64: f64,
}

impl RawOrder {
    pub const fn sort_key(self) -> OrderSortKey {
        (self.timestamp, self.id)
    }

    pub const fn is_positive_impact(self) -> bool {
        matches!(self.position_side, PositionSide::Short)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StatsEvent {
    pub timestamp_ms: i64,
    pub notional_f64: f64,
    pub listing_id: ListingId,
    pub venue: VenueId,
    pub position_side: PositionSide,
    pub notional_bucket: u8,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WindowSummary {
    pub short_usd: f64,
    pub long_usd: f64,
    pub total_usd: f64,
    pub short_ratio: f32,
    pub long_ratio: f32,
}

impl WindowSummary {
    pub fn from_totals(short_usd: f64, long_usd: f64) -> Self {
        let s = if short_usd.is_finite() && short_usd > 0.0 {
            short_usd
        } else {
            0.0
        };
        let l = if long_usd.is_finite() && long_usd > 0.0 {
            long_usd
        } else {
            0.0
        };
        let total = s + l;
        let (short_ratio, long_ratio) = if total <= 0.0 {
            (0.5, 0.5)
        } else {
            let sr = (s / total).clamp(0.0, 1.0) as f32;
            (sr, (1.0 - sr).clamp(0.0, 1.0))
        };
        Self {
            short_usd: s,
            long_usd: l,
            total_usd: total,
            short_ratio,
            long_ratio,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct WindowAccum {
    short_usd: f64,
    long_usd: f64,
    short_count: u64,
    long_count: u64,
}

impl WindowAccum {
    fn clear(&mut self) {
        self.short_usd = 0.0;
        self.long_usd = 0.0;
        self.short_count = 0;
        self.long_count = 0;
    }

    fn add(&mut self, side: PositionSide, usd: f64) {
        if !usd.is_finite() || usd <= 0.0 {
            return;
        }
        match side {
            PositionSide::Short => {
                self.short_usd += usd;
                self.short_count = self.short_count.saturating_add(1);
            }
            PositionSide::Long => {
                self.long_usd += usd;
                self.long_count = self.long_count.saturating_add(1);
            }
        }
    }

    fn sub(&mut self, side: PositionSide, usd: f64) {
        if !usd.is_finite() || usd <= 0.0 {
            return;
        }
        match side {
            PositionSide::Short => {
                self.short_count = self.short_count.saturating_sub(1);
                if self.short_count == 0 {
                    self.short_usd = 0.0;
                } else {
                    self.short_usd = (self.short_usd - usd).max(0.0);
                }
            }
            PositionSide::Long => {
                self.long_count = self.long_count.saturating_sub(1);
                if self.long_count == 0 {
                    self.long_usd = 0.0;
                } else {
                    self.long_usd = (self.long_usd - usd).max(0.0);
                }
            }
        }
    }

    fn summary(self) -> WindowSummary {
        WindowSummary::from_totals(self.short_usd, self.long_usd)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct WindowAccumCompact {
    short_usd: f64,
    long_usd: f64,
    short_count: u32,
    long_count: u32,
}

impl WindowAccumCompact {
    #[inline]
    fn clear(&mut self) {
        self.short_usd = 0.0;
        self.long_usd = 0.0;
        self.short_count = 0;
        self.long_count = 0;
    }

    #[inline]
    fn add(&mut self, side: PositionSide, usd: f64) {
        if !usd.is_finite() || usd <= 0.0 {
            return;
        }
        match side {
            PositionSide::Short => {
                self.short_usd += usd;
                self.short_count = self.short_count.saturating_add(1);
            }
            PositionSide::Long => {
                self.long_usd += usd;
                self.long_count = self.long_count.saturating_add(1);
            }
        }
    }

    #[inline]
    fn sub(&mut self, side: PositionSide, usd: f64) {
        if !usd.is_finite() || usd <= 0.0 {
            return;
        }
        match side {
            PositionSide::Short => {
                self.short_count = self.short_count.saturating_sub(1);
                if self.short_count == 0 {
                    self.short_usd = 0.0;
                } else {
                    self.short_usd = (self.short_usd - usd).max(0.0);
                }
            }
            PositionSide::Long => {
                self.long_count = self.long_count.saturating_sub(1);
                if self.long_count == 0 {
                    self.long_usd = 0.0;
                } else {
                    self.long_usd = (self.long_usd - usd).max(0.0);
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct SlotStats {
    w5m: WindowAccumCompact,
    w15m: WindowAccumCompact,
    w1h: WindowAccumCompact,
    all_short_usd: f64,
    all_long_usd: f64,
    listing_id: u32,
    bucket: u32,
}

const _: () = assert!(std::mem::size_of::<SlotStats>() == 96);

impl SlotStats {
    fn new(listing_id: u32, bucket: u32) -> Self {
        Self {
            listing_id,
            bucket,
            ..Self::default()
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct CompactStatsEntry {
    notional_f64: f64,
    listing_id: u32,
    packed: u32,
}

const _: () = assert!(std::mem::size_of::<CompactStatsEntry>() == 16);

impl CompactStatsEntry {
    #[inline]
    fn from_event(ev: StatsEvent) -> Self {
        let notional_f64 = if ev.notional_f64.is_finite() && ev.notional_f64 > 0.0 {
            ev.notional_f64
        } else {
            0.0
        };
        let side_bit = match ev.position_side {
            PositionSide::Short => 1u32 << 24,
            PositionSide::Long => 0,
        };
        let packed =
            (VenueMask::bit(ev.venue) as u32) | ((ev.notional_bucket as u32) << 16) | side_bit;
        Self {
            notional_f64,
            listing_id: ev.listing_id.0,
            packed,
        }
    }

    #[inline]
    const fn position_side(self) -> PositionSide {
        if (self.packed & (1u32 << 24)) != 0 {
            PositionSide::Short
        } else {
            PositionSide::Long
        }
    }

    #[inline]
    const fn notional_bucket(self) -> u8 {
        ((self.packed >> 16) & 0xFF) as u8
    }

    #[inline]
    const fn venue_bit(self) -> u16 {
        self.packed as u16
    }
}

#[derive(Clone, Debug, Default)]
struct StatsTracker {
    rolling_ts: VecDeque<i64>,
    rolling_entries: VecDeque<CompactStatsEntry>,
    scratch_filter_bits: Vec<u64>,
    listing_slots: Vec<[u32; 7]>,
    slots: Vec<SlotStats>,
    base_seq: u64,
    head_5m: u64,
    head_15m: u64,
    head_1h: u64,
    accum_5m: WindowAccum,
    accum_15m: WindowAccum,
    accum_1h: WindowAccum,
    accum_all: WindowAccum,
    latest_event_ts_ms: Option<i64>,
    latest_clock_ms: Option<i64>,
    anchor_frame_s: f64,
}

impl StatsTracker {
    fn new() -> Self {
        Self {
            rolling_ts: VecDeque::with_capacity(4_096),
            rolling_entries: VecDeque::with_capacity(4_096),
            scratch_filter_bits: Vec::new(),
            listing_slots: Vec::with_capacity(256),
            slots: Vec::with_capacity(256),
            base_seq: 0,
            head_5m: 0,
            head_15m: 0,
            head_1h: 0,
            accum_5m: WindowAccum::default(),
            accum_15m: WindowAccum::default(),
            accum_1h: WindowAccum::default(),
            accum_all: WindowAccum::default(),
            latest_event_ts_ms: None,
            latest_clock_ms: None,
            anchor_frame_s: 0.0,
        }
    }

    fn clear(&mut self) {
        self.rolling_ts.clear();
        self.rolling_entries.clear();
        self.listing_slots.clear();
        self.slots.clear();
        self.base_seq = 0;
        self.head_5m = 0;
        self.head_15m = 0;
        self.head_1h = 0;
        self.accum_5m.clear();
        self.accum_15m.clear();
        self.accum_1h.clear();
        self.accum_all.clear();
        self.latest_event_ts_ms = None;
        self.latest_clock_ms = None;
        self.anchor_frame_s = 0.0;
    }

    #[inline]
    fn slot_index_or_insert(&mut self, listing_id: ListingId, bucket: u8) -> usize {
        let lidx = listing_id.index();
        let bidx = (bucket as usize).min(6);
        if lidx >= self.listing_slots.len() {
            self.listing_slots.resize(lidx + 1, [u32::MAX; 7]);
        }
        let existing = self.listing_slots[lidx][bidx];
        if existing != u32::MAX {
            return existing as usize;
        }
        let next_idx = self.slots.len() as u32;
        self.slots.push(SlotStats::new(listing_id.0, bidx as u32));
        self.listing_slots[lidx][bidx] = next_idx;
        next_idx as usize
    }

    #[inline]
    fn slot_index_for_entry(&self, entry: CompactStatsEntry) -> usize {
        let lidx = entry.listing_id as usize;
        let bidx = (entry.notional_bucket() as usize).min(6);
        self.listing_slots[lidx][bidx] as usize
    }

    fn effective_now_ms(&self, frame_s: f64) -> Option<i64> {
        let base_ts = self.latest_event_ts_ms?;
        let elapsed_ms = ((frame_s - self.anchor_frame_s).max(0.0) * 1_000.0) as i64;
        let derived = base_ts.saturating_add(elapsed_ms);
        Some(
            self.latest_clock_ms
                .map_or(derived, |prev| prev.max(derived)),
        )
    }

    fn record_event(
        &mut self,
        ev: StatsEvent,
        frame_s: f64,
        listings: &[InternedListing],
        venue_mask: VenueMask,
        min_bucket: u8,
    ) {
        let slot_idx = self.slot_index_or_insert(ev.listing_id, ev.notional_bucket);
        if ev.notional_f64.is_finite() && ev.notional_f64 > 0.0 {
            let slot = &mut self.slots[slot_idx];
            match ev.position_side {
                PositionSide::Short => slot.all_short_usd += ev.notional_f64,
                PositionSide::Long => slot.all_long_usd += ev.notional_f64,
            }
        }

        let matches = event_matches_filter(ev, listings, venue_mask, min_bucket);
        if matches {
            self.accum_all.add(ev.position_side, ev.notional_f64);
        }

        let prev_latest = self.latest_event_ts_ms;
        let next_latest = prev_latest.map_or(ev.timestamp_ms, |p| p.max(ev.timestamp_ms));
        if prev_latest.is_none() || ev.timestamp_ms >= next_latest {
            self.latest_event_ts_ms = Some(next_latest);
            self.anchor_frame_s = frame_s;
        }
        let now_ms = self
            .latest_clock_ms
            .map_or(next_latest, |prev| prev.max(next_latest));
        self.latest_clock_ms = Some(now_ms);

        let cutoff_1h = now_ms.saturating_sub(WINDOW_1H_MS);
        if ev.timestamp_ms < cutoff_1h {
            return;
        }

        let is_back_monotonic = self
            .rolling_ts
            .back()
            .is_none_or(|&last_ts| ev.timestamp_ms >= last_ts);

        let entry = CompactStatsEntry::from_event(ev);
        if is_back_monotonic {
            self.rolling_ts.push_back(ev.timestamp_ms);
            self.rolling_entries.push_back(entry);
            {
                let slot = &mut self.slots[slot_idx];
                slot.w1h.add(ev.position_side, entry.notional_f64);
                slot.w15m.add(ev.position_side, entry.notional_f64);
                slot.w5m.add(ev.position_side, entry.notional_f64);
            }
            if matches {
                self.accum_1h.add(ev.position_side, entry.notional_f64);
                self.accum_15m.add(ev.position_side, entry.notional_f64);
                self.accum_5m.add(ev.position_side, entry.notional_f64);
            }
            self.evict_and_advance(now_ms, listings, venue_mask, min_bucket);
        } else {
            let pos = self.rolling_ts.partition_point(|&ts| ts <= ev.timestamp_ms);
            self.rolling_ts.insert(pos, ev.timestamp_ms);
            self.rolling_entries.insert(pos, entry);
            let overflow = self.rolling_ts.len().saturating_sub(MAX_STATS_EVENTS);
            if overflow > 0 {
                self.rolling_ts.drain(..overflow);
                self.rolling_entries.drain(..overflow);
                self.base_seq = self.base_seq.saturating_add(overflow as u64);
            }
            self.recompute_rolling_windows(now_ms, listings, venue_mask, min_bucket);
        }
    }

    fn advance_clock(
        &mut self,
        now_ms: i64,
        active_window: StatsTimeWindow,
        listings: &[InternedListing],
        venue_mask: VenueMask,
        min_bucket: u8,
    ) -> bool {
        if let Some(prev) = self.latest_clock_ms
            && now_ms <= prev
        {
            return false;
        }
        self.latest_clock_ms = Some(now_ms);
        let before = self.summary_for(active_window);
        self.evict_and_advance(now_ms, listings, venue_mask, min_bucket);
        let after = self.summary_for(active_window);
        (before.short_usd - after.short_usd).abs() > 1e-6
            || (before.long_usd - after.long_usd).abs() > 1e-6
    }

    fn evict_and_advance(
        &mut self,
        now_ms: i64,
        listings: &[InternedListing],
        venue_mask: VenueMask,
        min_bucket: u8,
    ) {
        let cutoff_5m = now_ms.saturating_sub(WINDOW_5M_MS);
        let cutoff_15m = now_ms.saturating_sub(WINDOW_15M_MS);
        let cutoff_1h = now_ms.saturating_sub(WINDOW_1H_MS);
        let end_seq = self.base_seq.saturating_add(self.rolling_ts.len() as u64);

        while self.head_5m < end_seq {
            let idx = (self.head_5m - self.base_seq) as usize;
            if self.rolling_ts[idx] >= cutoff_5m {
                break;
            }
            let entry = self.rolling_entries[idx];
            let slot_idx = self.slot_index_for_entry(entry);
            self.slots[slot_idx]
                .w5m
                .sub(entry.position_side(), entry.notional_f64);
            if entry_matches_filter(entry, listings, venue_mask, min_bucket) {
                self.accum_5m.sub(entry.position_side(), entry.notional_f64);
            }
            self.head_5m = self.head_5m.saturating_add(1);
        }

        while self.head_15m < end_seq {
            let idx = (self.head_15m - self.base_seq) as usize;
            if self.rolling_ts[idx] >= cutoff_15m {
                break;
            }
            let entry = self.rolling_entries[idx];
            let slot_idx = self.slot_index_for_entry(entry);
            self.slots[slot_idx]
                .w15m
                .sub(entry.position_side(), entry.notional_f64);
            if entry_matches_filter(entry, listings, venue_mask, min_bucket) {
                self.accum_15m
                    .sub(entry.position_side(), entry.notional_f64);
            }
            self.head_15m = self.head_15m.saturating_add(1);
        }

        while self.head_1h < end_seq {
            let idx = (self.head_1h - self.base_seq) as usize;
            if self.rolling_ts[idx] >= cutoff_1h {
                break;
            }
            let entry = self.rolling_entries[idx];
            let slot_idx = self.slot_index_for_entry(entry);
            self.slots[slot_idx]
                .w1h
                .sub(entry.position_side(), entry.notional_f64);
            if entry_matches_filter(entry, listings, venue_mask, min_bucket) {
                self.accum_1h.sub(entry.position_side(), entry.notional_f64);
            }
            self.head_1h = self.head_1h.saturating_add(1);
        }

        while let Some(&front_ts) = self.rolling_ts.front() {
            let over_cap = self.rolling_ts.len() > MAX_STATS_EVENTS;
            let expired = front_ts < cutoff_1h;
            if !over_cap && !expired {
                break;
            }
            let seq = self.base_seq;
            let _ = self.rolling_ts.pop_front().expect("front exists");
            let entry = self.rolling_entries.pop_front().expect("front exists");
            self.base_seq = self.base_seq.saturating_add(1);
            let slot_idx = self.slot_index_for_entry(entry);
            let matched = entry_matches_filter(entry, listings, venue_mask, min_bucket);
            if self.head_5m == seq {
                self.slots[slot_idx]
                    .w5m
                    .sub(entry.position_side(), entry.notional_f64);
                if matched {
                    self.accum_5m.sub(entry.position_side(), entry.notional_f64);
                }
                self.head_5m = self.base_seq;
            }
            if self.head_15m == seq {
                self.slots[slot_idx]
                    .w15m
                    .sub(entry.position_side(), entry.notional_f64);
                if matched {
                    self.accum_15m
                        .sub(entry.position_side(), entry.notional_f64);
                }
                self.head_15m = self.base_seq;
            }
            if self.head_1h == seq {
                self.slots[slot_idx]
                    .w1h
                    .sub(entry.position_side(), entry.notional_f64);
                if matched {
                    self.accum_1h.sub(entry.position_side(), entry.notional_f64);
                }
                self.head_1h = self.base_seq;
            }
        }
    }

    fn recompute_all_filters(
        &mut self,
        listings: &[InternedListing],
        venue_mask: VenueMask,
        min_bucket: u8,
    ) {
        let now_ms = self
            .latest_clock_ms
            .or(self.latest_event_ts_ms)
            .unwrap_or(0);
        self.evict_and_advance(now_ms, listings, venue_mask, min_bucket);
        self.populate_filter_bits(listings, venue_mask);

        self.accum_5m.clear();
        self.accum_15m.clear();
        self.accum_1h.clear();
        self.accum_all.clear();

        let filter_bits = &self.scratch_filter_bits;
        let min_b = u32::from(min_bucket);
        for slot in &self.slots {
            if slot.bucket < min_b {
                continue;
            }
            let lidx = slot.listing_id as usize;
            let word = filter_bits.get(lidx >> 6).copied().unwrap_or(0);
            if (word & (1u64 << (lidx & 63))) == 0 {
                continue;
            }

            self.accum_5m.short_usd += slot.w5m.short_usd;
            self.accum_5m.long_usd += slot.w5m.long_usd;
            self.accum_5m.short_count = self
                .accum_5m
                .short_count
                .saturating_add(u64::from(slot.w5m.short_count));
            self.accum_5m.long_count = self
                .accum_5m
                .long_count
                .saturating_add(u64::from(slot.w5m.long_count));

            self.accum_15m.short_usd += slot.w15m.short_usd;
            self.accum_15m.long_usd += slot.w15m.long_usd;
            self.accum_15m.short_count = self
                .accum_15m
                .short_count
                .saturating_add(u64::from(slot.w15m.short_count));
            self.accum_15m.long_count = self
                .accum_15m
                .long_count
                .saturating_add(u64::from(slot.w15m.long_count));

            self.accum_1h.short_usd += slot.w1h.short_usd;
            self.accum_1h.long_usd += slot.w1h.long_usd;
            self.accum_1h.short_count = self
                .accum_1h
                .short_count
                .saturating_add(u64::from(slot.w1h.short_count));
            self.accum_1h.long_count = self
                .accum_1h
                .long_count
                .saturating_add(u64::from(slot.w1h.long_count));

            if slot.all_short_usd > 0.0 {
                self.accum_all.add(PositionSide::Short, slot.all_short_usd);
            }
            if slot.all_long_usd > 0.0 {
                self.accum_all.add(PositionSide::Long, slot.all_long_usd);
            }
        }
    }

    fn populate_filter_bits(&mut self, listings: &[InternedListing], venue_mask: VenueMask) {
        self.scratch_filter_bits.clear();
        self.scratch_filter_bits
            .resize(listings.len().div_ceil(64), 0);
        for (idx, listing) in listings.iter().enumerate() {
            if venue_mask.allows(listing.venue) && listing.matches_symbol_filter {
                self.scratch_filter_bits[idx >> 6] |= 1u64 << (idx & 63);
            }
        }
    }

    fn recompute_rolling_windows(
        &mut self,
        now_ms: i64,
        listings: &[InternedListing],
        venue_mask: VenueMask,
        min_bucket: u8,
    ) {
        let cutoff_5m = now_ms.saturating_sub(WINDOW_5M_MS);
        let cutoff_15m = now_ms.saturating_sub(WINDOW_15M_MS);
        let cutoff_1h = now_ms.saturating_sub(WINDOW_1H_MS);

        let drop_count = self.rolling_ts.partition_point(|&ts| ts < cutoff_1h);
        if drop_count > 0 {
            self.rolling_ts.drain(..drop_count);
            self.rolling_entries.drain(..drop_count);
            self.base_seq = self.base_seq.saturating_add(drop_count as u64);
        }

        let len = self.rolling_ts.len();
        let idx_15m = self.rolling_ts.partition_point(|&ts| ts < cutoff_15m);
        let idx_5m = self.rolling_ts.partition_point(|&ts| ts < cutoff_5m);

        for slot in &mut self.slots {
            slot.w5m.clear();
            slot.w15m.clear();
            slot.w1h.clear();
        }

        let (e0, e1) = self.rolling_entries.as_slices();
        let e0_len = e0.len();
        let listing_slots = &self.listing_slots;
        let slots = &mut self.slots;
        let mut add_range = |start: usize, end: usize, in_15m: bool, in_5m: bool| {
            if start >= end {
                return;
            }
            if start < e0_len {
                for &entry in &e0[start..end.min(e0_len)] {
                    let sidx = listing_slots[entry.listing_id as usize]
                        [(entry.notional_bucket() as usize).min(6)]
                        as usize;
                    let slot = &mut slots[sidx];
                    let side = entry.position_side();
                    slot.w1h.add(side, entry.notional_f64);
                    if in_15m {
                        slot.w15m.add(side, entry.notional_f64);
                    }
                    if in_5m {
                        slot.w5m.add(side, entry.notional_f64);
                    }
                }
            }
            if end > e0_len {
                for &entry in &e1[start.saturating_sub(e0_len)..end - e0_len] {
                    let sidx = listing_slots[entry.listing_id as usize]
                        [(entry.notional_bucket() as usize).min(6)]
                        as usize;
                    let slot = &mut slots[sidx];
                    let side = entry.position_side();
                    slot.w1h.add(side, entry.notional_f64);
                    if in_15m {
                        slot.w15m.add(side, entry.notional_f64);
                    }
                    if in_5m {
                        slot.w5m.add(side, entry.notional_f64);
                    }
                }
            }
        };

        add_range(0, idx_15m, false, false);
        add_range(idx_15m, idx_5m, true, false);
        add_range(idx_5m, len, true, true);

        self.head_5m = self.base_seq.saturating_add(idx_5m as u64);
        self.head_15m = self.base_seq.saturating_add(idx_15m as u64);
        self.head_1h = self.base_seq;

        self.populate_filter_bits(listings, venue_mask);
        self.accum_5m.clear();
        self.accum_15m.clear();
        self.accum_1h.clear();

        let filter_bits = &self.scratch_filter_bits;
        let min_b = u32::from(min_bucket);
        for slot in &self.slots {
            if slot.bucket < min_b {
                continue;
            }
            let lidx = slot.listing_id as usize;
            let word = filter_bits.get(lidx >> 6).copied().unwrap_or(0);
            if (word & (1u64 << (lidx & 63))) == 0 {
                continue;
            }
            self.accum_5m.short_usd += slot.w5m.short_usd;
            self.accum_5m.long_usd += slot.w5m.long_usd;
            self.accum_5m.short_count = self
                .accum_5m
                .short_count
                .saturating_add(u64::from(slot.w5m.short_count));
            self.accum_5m.long_count = self
                .accum_5m
                .long_count
                .saturating_add(u64::from(slot.w5m.long_count));

            self.accum_15m.short_usd += slot.w15m.short_usd;
            self.accum_15m.long_usd += slot.w15m.long_usd;
            self.accum_15m.short_count = self
                .accum_15m
                .short_count
                .saturating_add(u64::from(slot.w15m.short_count));
            self.accum_15m.long_count = self
                .accum_15m
                .long_count
                .saturating_add(u64::from(slot.w15m.long_count));

            self.accum_1h.short_usd += slot.w1h.short_usd;
            self.accum_1h.long_usd += slot.w1h.long_usd;
            self.accum_1h.short_count = self
                .accum_1h
                .short_count
                .saturating_add(u64::from(slot.w1h.short_count));
            self.accum_1h.long_count = self
                .accum_1h
                .long_count
                .saturating_add(u64::from(slot.w1h.long_count));
        }
    }

    fn summary_for(&self, window: StatsTimeWindow) -> WindowSummary {
        match window {
            StatsTimeWindow::Minute5 => self.accum_5m.summary(),
            StatsTimeWindow::Minute15 => self.accum_15m.summary(),
            StatsTimeWindow::Hour1 => self.accum_1h.summary(),
            StatsTimeWindow::All => self.accum_all.summary(),
        }
    }

    fn rolling_len(&self) -> usize {
        self.rolling_ts.len()
    }
}

#[inline]
fn entry_matches_filter(
    entry: CompactStatsEntry,
    listings: &[InternedListing],
    venue_mask: VenueMask,
    min_bucket: u8,
) -> bool {
    entry.notional_bucket() >= min_bucket
        && (venue_mask.0 & entry.venue_bit()) != 0
        && listings
            .get(entry.listing_id as usize)
            .is_some_and(|l| l.matches_symbol_filter)
}

#[inline]
fn event_matches_filter(
    ev: StatsEvent,
    listings: &[InternedListing],
    venue_mask: VenueMask,
    min_bucket: u8,
) -> bool {
    ev.notional_bucket >= min_bucket
        && venue_mask.allows(ev.venue)
        && listings
            .get(ev.listing_id.index())
            .is_some_and(|l| l.matches_symbol_filter)
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScaleMetrics {
    pub mean_notional: f64,
    pub p95_notional: f64,
    pub bar_cap_notional: f64,
    pub sample_count: usize,
}

impl ScaleMetrics {
    pub fn volume_ratio(self, notional_f64: f64) -> f32 {
        if self.bar_cap_notional <= 0.0 || !notional_f64.is_finite() || notional_f64 <= 0.0 {
            return 0.0;
        }
        (notional_f64 / self.bar_cap_notional).clamp(0.0, 1.0) as f32
    }

    pub fn tier_for(self, notional_f64: f64) -> LiquidationTier {
        if !notional_f64.is_finite() || notional_f64 <= 0.0 {
            return LiquidationTier::Normal;
        }
        if notional_f64 >= WHALE_FIXED_USD {
            return LiquidationTier::Whale;
        }
        if notional_f64 >= LARGE_FIXED_USD {
            return LiquidationTier::Large;
        }
        if self.sample_count >= MIN_ADAPTIVE_SAMPLES
            && notional_f64 >= LARGE_ADAPTIVE_FLOOR_USD
            && self.mean_notional > 0.0
            && notional_f64 >= self.mean_notional * ADAPTIVE_MEAN_MULTIPLIER
        {
            return LiquidationTier::Large;
        }
        LiquidationTier::Normal
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LaneDelta {
    pub inserted_front: usize,
    pub inserted_total: usize,
    pub structural_reset: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LiveBatchOutcome {
    pub changed: bool,
    pub stats_changed: bool,
    pub unified: LaneDelta,
    pub shorts: LaneDelta,
    pub longs: LaneDelta,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AudioCandidate {
    pub position_side: PositionSide,
    pub notional_f64: f64,
    pub tier: LiquidationTier,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StreamScrollState {
    pub offset: usize,
    pub anchor_id: Option<u64>,
    pub missed_live_count: usize,
}

impl StreamScrollState {
    pub fn reset(&mut self) {
        self.offset = 0;
        self.anchor_id = None;
        self.missed_live_count = 0;
    }

    pub const fn is_paused(&self) -> bool {
        self.offset > 0
    }

    pub fn scroll_by(&mut self, rows: &VecDeque<RawOrder>, cap: usize, delta_rows: isize) -> bool {
        let max_off = rows.len().saturating_sub(cap);
        let next = if delta_rows >= 0 {
            self.offset.saturating_add(delta_rows as usize).min(max_off)
        } else {
            self.offset.saturating_sub(delta_rows.unsigned_abs())
        };
        let changed = next != self.offset;
        self.offset = next;
        if self.offset == 0 {
            self.anchor_id = None;
            self.missed_live_count = 0;
        } else {
            self.anchor_id = rows.get(self.offset).map(|r| r.id);
        }
        changed
    }

    pub fn clamp_to(&mut self, rows: &VecDeque<RawOrder>, cap: usize) {
        let max_off = rows.len().saturating_sub(cap);
        if self.offset > max_off {
            self.offset = max_off;
        }
        if self.offset == 0 {
            self.anchor_id = None;
            self.missed_live_count = 0;
        } else {
            self.anchor_id = rows.get(self.offset).map(|r| r.id);
        }
    }

    pub fn reconcile_after_batch(
        &mut self,
        rows: &VecDeque<RawOrder>,
        cap: usize,
        delta: LaneDelta,
    ) {
        if self.offset == 0 {
            self.anchor_id = None;
            self.missed_live_count = 0;
            return;
        }
        let max_off = rows.len().saturating_sub(cap);
        let old_offset = self.offset;
        if let Some(anchor) = self.anchor_id {
            let hinted = old_offset.saturating_add(delta.inserted_front);
            if rows.get(hinted).is_some_and(|r| r.id == anchor) {
                let shifted = hinted.saturating_sub(old_offset);
                self.missed_live_count = self.missed_live_count.saturating_add(shifted);
                self.offset = hinted.min(max_off);
                if self.offset == 0 {
                    self.anchor_id = None;
                    self.missed_live_count = 0;
                } else {
                    self.anchor_id = rows.get(self.offset).map(|r| r.id);
                }
                return;
            }
            if let Some(found) = rows.iter().position(|r| r.id == anchor) {
                let shifted = found.saturating_sub(old_offset);
                self.missed_live_count = self.missed_live_count.saturating_add(shifted);
                self.offset = found.min(max_off);
                if self.offset == 0 {
                    self.anchor_id = None;
                    self.missed_live_count = 0;
                } else {
                    self.anchor_id = rows.get(self.offset).map(|r| r.id);
                }
                return;
            }
        }
        if delta.inserted_total > 0 {
            self.missed_live_count = self.missed_live_count.saturating_add(delta.inserted_total);
        }
        self.offset = self.offset.min(max_off);
        if self.offset == 0 {
            self.anchor_id = None;
            self.missed_live_count = 0;
        } else {
            self.anchor_id = rows.get(self.offset).map(|r| r.id);
        }
    }
}

#[derive(Clone, Debug)]
pub struct LiquidationsWarm {
    pub(crate) engine: LiquidationsEngine,
    pub(crate) primary_scroll: StreamScrollState,
    pub(crate) split_short_scroll: StreamScrollState,
    pub(crate) split_long_scroll: StreamScrollState,
}

#[derive(Clone, Debug)]
pub struct LiquidationsEngine {
    listings: Vec<InternedListing>,
    listing_index: AHashMap<ListingKey, ListingId>,
    available_venues: Vec<VenueId>,
    catalog_symbols: Vec<(SmolStr, VenueMask)>,
    venue_mask: VenueMask,
    selected_symbols: AHashSet<SmolStr>,
    min_notional: MinNotionalFilter,
    next_id: u64,
    raw: VecDeque<RawOrder>,
    unified: VecDeque<RawOrder>,
    shorts: VecDeque<RawOrder>,
    longs: VecDeque<RawOrder>,
    projected_notional_sum: f64,
    scale_metrics: ScaleMetrics,
    scale_scratch: Vec<f64>,
    live_since_scale_refresh: u32,
    stats: StatsTracker,
    projection_rebuild_count: u64,
}

impl Default for LiquidationsEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl LiquidationsEngine {
    pub fn new() -> Self {
        Self {
            listings: Vec::with_capacity(256),
            listing_index: AHashMap::with_capacity(256),
            available_venues: venues_supporting(CapabilityId::ForceOrder),
            catalog_symbols: Vec::new(),
            venue_mask: VenueMask::ALL,
            selected_symbols: AHashSet::new(),
            min_notional: MinNotionalFilter::All,
            next_id: 1,
            raw: VecDeque::with_capacity(MAX_RAW_ORDERS),
            unified: VecDeque::with_capacity(MAX_RAW_ORDERS),
            shorts: VecDeque::with_capacity(MAX_RAW_ORDERS / 2),
            longs: VecDeque::with_capacity(MAX_RAW_ORDERS / 2),
            projected_notional_sum: 0.0,
            scale_metrics: ScaleMetrics::default(),
            scale_scratch: Vec::with_capacity(MAX_RAW_ORDERS),
            live_since_scale_refresh: 0,
            stats: StatsTracker::new(),
            projection_rebuild_count: 0,
        }
    }

    pub fn from_config(config: &LiquidationsConfig) -> Self {
        let mut engine = Self::new();
        let _ = engine.apply_filters(
            &config.selected_venues,
            &config.selected_symbols,
            config.min_notional,
        );
        engine
    }

    pub fn clear_orders(&mut self) {
        self.raw.clear();
        self.unified.clear();
        self.shorts.clear();
        self.longs.clear();
        self.projected_notional_sum = 0.0;
        self.scale_metrics = ScaleMetrics::default();
        self.live_since_scale_refresh = 0;
        self.stats.clear();
    }

    pub fn raw_len(&self) -> usize {
        self.raw.len()
    }

    pub fn is_raw_empty(&self) -> bool {
        self.raw.is_empty()
    }

    pub fn stats_rolling_len(&self) -> usize {
        self.stats.rolling_len()
    }

    pub const fn projection_rebuild_count(&self) -> u64 {
        self.projection_rebuild_count
    }

    pub const fn scale_metrics(&self) -> ScaleMetrics {
        self.scale_metrics
    }

    pub const fn min_notional(&self) -> MinNotionalFilter {
        self.min_notional
    }

    pub const fn venue_mask(&self) -> VenueMask {
        self.venue_mask
    }

    pub fn available_venues(&self) -> &[VenueId] {
        &self.available_venues
    }

    pub fn available_symbols_iter(&self, mask: VenueMask) -> impl Iterator<Item = &SmolStr> + '_ {
        self.catalog_symbols
            .iter()
            .filter(move |(_, entry_mask)| entry_mask.intersects(mask))
            .map(|(symbol, _)| symbol)
    }

    pub fn available_symbols_for_mask(&self, mask: VenueMask) -> Vec<SmolStr> {
        self.available_symbols_iter(mask).cloned().collect()
    }

    pub fn is_symbol_available_for_mask(&self, symbol: &str, mask: VenueMask) -> bool {
        let Ok(idx) = self
            .catalog_symbols
            .binary_search_by(|(entry_sym, _)| entry_sym.as_str().cmp(symbol))
        else {
            return false;
        };
        self.catalog_symbols[idx].1.intersects(mask)
    }

    pub fn prune_symbols_for_selected_venues(
        &self,
        selected_venues: &[VenueId],
        selected_symbols: &mut Vec<SmolStr>,
    ) -> bool {
        if self.catalog_symbols.is_empty() || selected_symbols.is_empty() {
            return false;
        }
        let mask = VenueMask::from_selected(selected_venues);
        let before = selected_symbols.len();
        selected_symbols.retain(|sym| self.is_symbol_available_for_mask(sym.as_str(), mask));
        selected_symbols.len() != before
    }

    pub fn listing(&self, id: ListingId) -> Option<&InternedListing> {
        self.listings.get(id.index())
    }

    pub fn listing_id(&self, key: &ListingKey) -> Option<ListingId> {
        self.listing_index.get(key).copied()
    }

    pub const fn unified_rows(&self) -> &VecDeque<RawOrder> {
        &self.unified
    }

    pub const fn short_rows(&self) -> &VecDeque<RawOrder> {
        &self.shorts
    }

    pub const fn long_rows(&self) -> &VecDeque<RawOrder> {
        &self.longs
    }

    pub fn rows_for_filter(&self, side_filter: Option<PositionSide>) -> &VecDeque<RawOrder> {
        match side_filter {
            None => &self.unified,
            Some(PositionSide::Short) => &self.shorts,
            Some(PositionSide::Long) => &self.longs,
        }
    }

    pub fn window_summary(&self, window: StatsTimeWindow) -> WindowSummary {
        self.stats.summary_for(window)
    }

    pub fn effective_now_ms(&self, frame_s: f64) -> Option<i64> {
        self.stats.effective_now_ms(frame_s)
    }

    pub fn advance_stats_clock(&mut self, now_ms: i64, active_window: StatsTimeWindow) -> bool {
        self.stats.advance_clock(
            now_ms,
            active_window,
            &self.listings,
            self.venue_mask,
            self.min_notional.bucket_index(),
        )
    }

    pub fn intern_listing(&mut self, info: &ListingInfo) -> ListingId {
        if let Some(&existing_id) = self.listing_index.get(&info.key) {
            let updated = InternedListing::from_info(existing_id, info, &self.selected_symbols);
            self.listings[existing_id.index()] = updated;
            return existing_id;
        }
        let id = ListingId(self.listings.len() as u32);
        let entry = InternedListing::from_info(id, info, &self.selected_symbols);
        self.listing_index.insert(info.key.clone(), id);
        self.listings.push(entry);
        id
    }

    pub fn reconcile_catalog(&mut self, snapshot: &CatalogSnapshot) -> bool {
        let routes = discover_force_order_routes(snapshot);
        let mut venues: Vec<VenueId> = routes.iter().map(|r| r.venue).collect();
        venues.sort_unstable();
        venues.dedup();
        if venues.is_empty() {
            venues = venues_supporting(CapabilityId::ForceOrder);
        }
        self.available_venues = venues;

        let mut symbol_masks: AHashMap<SmolStr, u16> = AHashMap::with_capacity(256);
        let mut terms_changed = false;
        for route in &routes {
            let route_bit = VenueMask::bit(route.venue);
            for info in snapshot.listings_for_route(route) {
                if info.kind() != InstrumentKind::Perpetual || info.status.is_terminal() {
                    continue;
                }
                if let Some(&existing_id) = self.listing_index.get(&info.key) {
                    let prev = &self.listings[existing_id.index()];
                    let next =
                        InternedListing::from_info(existing_id, info, &self.selected_symbols);
                    if prev.quantity_kind != next.quantity_kind
                        || prev.contract_size != next.contract_size
                        || prev.is_inverse != next.is_inverse
                    {
                        terms_changed = true;
                    }
                    *symbol_masks.entry(next.unified_symbol.clone()).or_insert(0) |= route_bit;
                    self.listings[existing_id.index()] = next;
                } else {
                    let id = self.intern_listing(info);
                    let sym = self.listings[id.index()].unified_symbol.clone();
                    *symbol_masks.entry(sym).or_insert(0) |= route_bit;
                }
            }
        }

        self.catalog_symbols.clear();
        self.catalog_symbols.extend(
            symbol_masks
                .into_iter()
                .map(|(sym, bits)| (sym, VenueMask(bits))),
        );
        self.catalog_symbols.sort_unstable_by(|a, b| a.0.cmp(&b.0));

        if terms_changed && !self.raw.is_empty() {
            for row in &mut self.raw {
                if let Some(listing) = self.listings.get(row.listing_id.index()) {
                    let (base_qty, notional, notional_f64) =
                        normalize_order_quantities(row.price, row.raw_quantity, listing);
                    row.base_quantity = base_qty;
                    row.notional = notional;
                    row.notional_f64 = notional_f64;
                }
            }
            self.rebuild_projections();
        }
        terms_changed
    }

    pub fn apply_filters(
        &mut self,
        selected_venues: &[VenueId],
        selected_symbols: &[SmolStr],
        min_notional: MinNotionalFilter,
    ) -> bool {
        let next_mask = VenueMask::from_selected(selected_venues);
        let symbols_changed = !same_symbol_set(&self.selected_symbols, selected_symbols);
        if self.venue_mask == next_mask && !symbols_changed && self.min_notional == min_notional {
            return false;
        }
        self.venue_mask = next_mask;
        self.min_notional = min_notional;

        if symbols_changed {
            self.selected_symbols.clear();
            for raw in selected_symbols {
                let trimmed = raw.trim();
                if !trimmed.is_empty() {
                    self.selected_symbols.insert(SmolStr::new(trimmed));
                }
            }
            for listing in &mut self.listings {
                listing.matches_symbol_filter = self.selected_symbols.is_empty()
                    || self.selected_symbols.contains(&listing.unified_symbol);
            }
        }

        self.rebuild_projections();
        self.stats.recompute_all_filters(
            &self.listings,
            self.venue_mask,
            self.min_notional.bucket_index(),
        );
        true
    }

    pub fn ingest_live_batch(
        &mut self,
        batch: &[ForceOrder],
        frame_s: f64,
        out_flash: &mut Vec<FlashCandidate>,
        out_audio: &mut Vec<AudioCandidate>,
    ) -> LiveBatchOutcome {
        out_flash.clear();
        out_audio.clear();
        if batch.is_empty() {
            return LiveBatchOutcome::default();
        }

        let mut outcome = LiveBatchOutcome::default();
        let mut needs_scale_refresh = false;
        let threshold = self.min_notional.threshold_decimal();
        let min_bucket = self.min_notional.bucket_index();

        for order in batch {
            if !is_valid_liquidation(order) {
                continue;
            }
            let Some(&listing_id) = self.listing_index.get(&order.listing) else {
                continue;
            };
            let listing = &self.listings[listing_id.index()];
            let (base_quantity, notional, notional_f64) =
                normalize_order_quantities(order.price, order.quantity, listing);
            if notional <= Decimal::ZERO || !notional_f64.is_finite() {
                continue;
            }
            let venue = listing.venue;
            let matches_symbol = listing.matches_symbol_filter;

            let id = self.next_id;
            self.next_id = self.next_id.wrapping_add(1).max(1);
            let raw = RawOrder {
                id,
                timestamp: order.timestamp,
                listing_id,
                venue,
                position_side: order.position_side,
                price: order.price,
                raw_quantity: order.quantity,
                base_quantity,
                notional,
                notional_f64,
            };

            let bucket = MinNotionalFilter::bucket_for_notional(notional);
            let stats_ev = StatsEvent {
                timestamp_ms: order.timestamp.as_i64(),
                notional_f64,
                listing_id,
                venue,
                position_side: order.position_side,
                notional_bucket: bucket,
            };
            self.stats.record_event(
                stats_ev,
                frame_s,
                &self.listings,
                self.venue_mask,
                min_bucket,
            );

            let passes_filter =
                self.venue_mask.allows(venue) && matches_symbol && notional >= threshold;
            if passes_filter {
                outcome.stats_changed = true;
            }

            let incoming_key = raw.sort_key();
            let is_monotonic_front = self
                .raw
                .front()
                .is_none_or(|front| incoming_key > front.sort_key());

            if is_monotonic_front {
                outcome.changed = true;
                self.raw.push_front(raw);
                if self.raw.len() > MAX_RAW_ORDERS
                    && let Some(evicted) = self.raw.pop_back()
                {
                    self.evict_projected_tail(evicted);
                }
                if passes_filter {
                    self.push_front_projected(raw, &mut outcome);
                    if raw.notional_f64 > self.scale_metrics.bar_cap_notional {
                        needs_scale_refresh = true;
                    }
                    let tier = self.scale_metrics.tier_for(raw.notional_f64);
                    out_flash.push(FlashCandidate {
                        id: raw.id,
                        is_positive_impact: raw.is_positive_impact(),
                        tier,
                    });
                    out_audio.push(AudioCandidate {
                        position_side: raw.position_side,
                        notional_f64: raw.notional_f64,
                        tier,
                    });
                    self.live_since_scale_refresh = self.live_since_scale_refresh.saturating_add(1);
                    if self.live_since_scale_refresh >= SCALE_REFRESH_STRIDE {
                        needs_scale_refresh = true;
                    }
                }
            } else if self.insert_raw_non_monotonic(raw, passes_filter, &mut outcome) {
                outcome.changed = true;
                if passes_filter {
                    if raw.notional_f64 > self.scale_metrics.bar_cap_notional {
                        needs_scale_refresh = true;
                    }
                    let tier = self.scale_metrics.tier_for(raw.notional_f64);
                    out_flash.push(FlashCandidate {
                        id: raw.id,
                        is_positive_impact: raw.is_positive_impact(),
                        tier,
                    });
                    out_audio.push(AudioCandidate {
                        position_side: raw.position_side,
                        notional_f64: raw.notional_f64,
                        tier,
                    });
                    self.live_since_scale_refresh = self.live_since_scale_refresh.saturating_add(1);
                    if self.live_since_scale_refresh >= SCALE_REFRESH_STRIDE {
                        needs_scale_refresh = true;
                    }
                }
            }
        }

        self.sync_mean_metric();
        if needs_scale_refresh || self.scale_metrics.p95_notional <= 0.0 {
            self.refresh_p95_scale_metrics();
            retag_candidates(self.scale_metrics, out_flash, out_audio);
        }

        outcome
    }

    pub fn find_order_by_id(&self, id: u64) -> Option<RawOrder> {
        self.unified.iter().find(|r| r.id == id).copied()
    }

    fn push_front_projected(&mut self, row: RawOrder, outcome: &mut LiveBatchOutcome) {
        self.unified.push_front(row);
        self.projected_notional_sum += row.notional_f64;
        outcome.unified.inserted_front = outcome.unified.inserted_front.saturating_add(1);
        outcome.unified.inserted_total = outcome.unified.inserted_total.saturating_add(1);
        match row.position_side {
            PositionSide::Short => {
                self.shorts.push_front(row);
                outcome.shorts.inserted_front = outcome.shorts.inserted_front.saturating_add(1);
                outcome.shorts.inserted_total = outcome.shorts.inserted_total.saturating_add(1);
            }
            PositionSide::Long => {
                self.longs.push_front(row);
                outcome.longs.inserted_front = outcome.longs.inserted_front.saturating_add(1);
                outcome.longs.inserted_total = outcome.longs.inserted_total.saturating_add(1);
            }
        }
    }

    fn evict_projected_tail(&mut self, evicted: RawOrder) {
        if self.unified.back().is_some_and(|b| b.id == evicted.id) {
            let _ = self.unified.pop_back();
            self.projected_notional_sum =
                (self.projected_notional_sum - evicted.notional_f64).max(0.0);
        }
        let side_deque = match evicted.position_side {
            PositionSide::Short => &mut self.shorts,
            PositionSide::Long => &mut self.longs,
        };
        if side_deque.back().is_some_and(|b| b.id == evicted.id) {
            let _ = side_deque.pop_back();
        }
    }

    fn insert_raw_non_monotonic(
        &mut self,
        raw: RawOrder,
        passes_filter: bool,
        outcome: &mut LiveBatchOutcome,
    ) -> bool {
        if self.raw.len() >= MAX_RAW_ORDERS
            && self
                .raw
                .back()
                .is_some_and(|oldest| raw.sort_key() <= oldest.sort_key())
        {
            return false;
        }
        let pos = match self
            .raw
            .binary_search_by(|probe| order_cmp_desc(probe.sort_key(), raw.sort_key()))
        {
            Ok(idx) | Err(idx) => idx,
        };
        self.raw.insert(pos, raw);
        if self.raw.len() > MAX_RAW_ORDERS
            && let Some(evicted) = self.raw.pop_back()
        {
            self.evict_projected_tail(evicted);
        }

        if passes_filter {
            let u_pos = match self
                .unified
                .binary_search_by(|probe| order_cmp_desc(probe.sort_key(), raw.sort_key()))
            {
                Ok(idx) | Err(idx) => idx,
            };
            self.unified.insert(u_pos, raw);
            self.projected_notional_sum += raw.notional_f64;
            outcome.unified.inserted_total = outcome.unified.inserted_total.saturating_add(1);
            if u_pos == 0 {
                outcome.unified.inserted_front = outcome.unified.inserted_front.saturating_add(1);
            }
            let (side_deque, side_delta) = match raw.position_side {
                PositionSide::Short => (&mut self.shorts, &mut outcome.shorts),
                PositionSide::Long => (&mut self.longs, &mut outcome.longs),
            };
            let s_pos = match side_deque
                .binary_search_by(|probe| order_cmp_desc(probe.sort_key(), raw.sort_key()))
            {
                Ok(idx) | Err(idx) => idx,
            };
            side_deque.insert(s_pos, raw);
            side_delta.inserted_total = side_delta.inserted_total.saturating_add(1);
            if s_pos == 0 {
                side_delta.inserted_front = side_delta.inserted_front.saturating_add(1);
            }
        }
        true
    }

    fn rebuild_projections(&mut self) {
        self.projection_rebuild_count = self.projection_rebuild_count.wrapping_add(1);
        self.unified.clear();
        self.shorts.clear();
        self.longs.clear();
        self.projected_notional_sum = 0.0;

        let check_notional = self.min_notional != MinNotionalFilter::All;
        let threshold = self.min_notional.threshold_decimal();
        let check_symbol = !self.selected_symbols.is_empty();
        for &row in &self.raw {
            if !self.venue_mask.allows(row.venue) {
                continue;
            }
            if check_notional && row.notional < threshold {
                continue;
            }
            if check_symbol
                && !self
                    .listings
                    .get(row.listing_id.index())
                    .is_some_and(|l| l.matches_symbol_filter)
            {
                continue;
            }
            self.unified.push_back(row);
            self.projected_notional_sum += row.notional_f64;
            match row.position_side {
                PositionSide::Short => self.shorts.push_back(row),
                PositionSide::Long => self.longs.push_back(row),
            }
        }

        self.sync_mean_metric();
        self.refresh_p95_scale_metrics();
    }

    fn sync_mean_metric(&mut self) {
        let count = self.unified.len();
        self.scale_metrics.sample_count = count;
        if count == 0 {
            self.projected_notional_sum = 0.0;
            self.scale_metrics.mean_notional = 0.0;
        } else {
            self.scale_metrics.mean_notional = self.projected_notional_sum / (count as f64);
        }
    }

    fn refresh_p95_scale_metrics(&mut self) {
        self.live_since_scale_refresh = 0;
        let count = self.unified.len();
        if count == 0 {
            self.scale_metrics = ScaleMetrics::default();
            return;
        }
        self.scale_scratch.clear();
        self.scale_scratch
            .extend(self.unified.iter().map(|r| r.notional_f64));
        let p95_idx = ((count - 1) * 95) / 100;
        let (_, nth, _) = self
            .scale_scratch
            .select_nth_unstable_by(p95_idx, |a, b| a.total_cmp(b));
        let p95 = (*nth).max(1.0);
        self.scale_metrics.p95_notional = p95;
        self.scale_metrics.bar_cap_notional = p95;
        self.scale_metrics.sample_count = count;
        self.scale_metrics.mean_notional = self.projected_notional_sum / (count as f64);
    }
}

pub fn discover_force_order_routes(snapshot: &CatalogSnapshot) -> Vec<VenueRoute> {
    let mut routes: Vec<VenueRoute> = snapshot
        .scopes()
        .iter()
        .filter(|scope| scope.capabilities.contains(CapabilityId::ForceOrder))
        .map(|scope| scope.route.clone())
        .collect();
    routes.sort();
    routes
}

pub fn collect_perpetual_listing_keys(
    snapshot: &CatalogSnapshot,
    route: &VenueRoute,
) -> AHashSet<ListingKey> {
    let mut keys = AHashSet::new();
    for info in snapshot.listings_for_route(route) {
        if info.kind() == InstrumentKind::Perpetual && !info.status.is_terminal() {
            keys.insert(info.key.clone());
        }
    }
    keys
}

pub fn is_valid_liquidation(order: &ForceOrder) -> bool {
    order.price > Decimal::ZERO && order.quantity > Decimal::ZERO
}

pub fn normalize_order_quantities(
    price: Decimal,
    raw_qty: Decimal,
    listing: &InternedListing,
) -> (Decimal, Decimal, f64) {
    let (base_qty, notional) = match listing.quantity_kind {
        QuantityKind::BaseUnits | QuantityKind::OutcomeShares => {
            (raw_qty, price.saturating_mul(raw_qty))
        }
        QuantityKind::QuoteNotional => {
            let base = if price > Decimal::ZERO {
                raw_qty.checked_div(price).unwrap_or(Decimal::ZERO)
            } else {
                Decimal::ZERO
            };
            (base, raw_qty)
        }
        QuantityKind::Contracts => {
            let ct_val = listing.contract_size.unwrap_or(Decimal::ONE);
            let scaled = raw_qty.saturating_mul(ct_val);
            if listing.is_inverse {
                let base = if price > Decimal::ZERO {
                    scaled.checked_div(price).unwrap_or(Decimal::ZERO)
                } else {
                    Decimal::ZERO
                };
                (base, scaled)
            } else {
                (scaled, price.saturating_mul(scaled))
            }
        }
    };
    let notional_f64 = notional.to_f64().unwrap_or(0.0).max(0.0);
    (base_qty, notional, notional_f64)
}

fn same_symbol_set(current: &AHashSet<SmolStr>, next: &[SmolStr]) -> bool {
    if next.is_empty() {
        return current.is_empty();
    }
    if current.is_empty() {
        return next.iter().all(|s| s.trim().is_empty());
    }
    let mut matched_unique = 0usize;
    let mut seen: Option<AHashSet<&str>> = None;
    for (idx, raw) in next.iter().enumerate() {
        let sym = raw.trim();
        if sym.is_empty() {
            continue;
        }
        if !current.contains(sym) {
            return false;
        }
        if let Some(set) = &mut seen {
            if set.insert(sym) {
                matched_unique += 1;
            }
        } else if next[..idx].iter().any(|prev| prev.trim() == sym) {
            let mut set = AHashSet::with_capacity(current.len());
            for prev in &next[..idx] {
                let p = prev.trim();
                if !p.is_empty() {
                    set.insert(p);
                }
            }
            set.insert(sym);
            seen = Some(set);
        } else {
            matched_unique += 1;
            if idx >= 8 {
                let mut set = AHashSet::with_capacity(current.len());
                for prev in &next[..=idx] {
                    let p = prev.trim();
                    if !p.is_empty() {
                        set.insert(p);
                    }
                }
                seen = Some(set);
            }
        }
    }
    matched_unique == current.len()
}

fn order_cmp_desc(a: OrderSortKey, b: OrderSortKey) -> Ordering {
    b.cmp(&a)
}

fn retag_candidates(
    scale: ScaleMetrics,
    flash: &mut [FlashCandidate],
    audio: &mut [AudioCandidate],
) {
    for (f, a) in flash.iter_mut().zip(audio.iter_mut()) {
        let tier = scale.tier_for(a.notional_f64);
        f.tier = tier;
        a.tier = tier;
    }
}

#[cfg(test)]
mod tests {
    use data_core::parse_decimal;
    use market_model::{
        BINANCE_SPOT, BINANCE_USD_M_PERP, CapabilitySet, HYPERLIQUID_CORE_PERP, Instrument,
        ListingStatus, OKX_SWAP, ScopeDescriptor,
    };

    use super::*;

    fn dec(s: &str) -> Decimal {
        parse_decimal(s).expect("valid decimal")
    }

    fn ts(ms: i64) -> UnixMillis {
        UnixMillis::new(ms).expect("valid ts")
    }

    fn perp_listing(
        route: &VenueRoute,
        base: &str,
        quote: &str,
        settle: &str,
        status: ListingStatus,
    ) -> ListingInfo {
        let instrument = Instrument::Perpetual {
            base: SmolStr::new(base),
            quote: SmolStr::new(quote),
            settle: SmolStr::new(settle),
        };
        ListingInfo {
            key: instrument.listing_key(route.clone()),
            instrument,
            status,
            description: None,
            native_symbol: format_smolstr!("{base}{quote}"),
            price_tick: dec("0.1"),
            qty_step: dec("0.001"),
            contract_size: None,
            quantity_kind: QuantityKind::BaseUnits,
            capabilities: CapabilitySet::EMPTY.with(CapabilityId::ForceOrder),
        }
    }

    fn spot_listing(route: &VenueRoute, base: &str, quote: &str) -> ListingInfo {
        let instrument = Instrument::Spot {
            base: SmolStr::new(base),
            quote: SmolStr::new(quote),
            disambiguator: None,
        };
        ListingInfo {
            key: instrument.listing_key(route.clone()),
            instrument,
            status: ListingStatus::Trading,
            description: None,
            native_symbol: format_smolstr!("{base}{quote}"),
            price_tick: dec("0.1"),
            qty_step: dec("0.001"),
            contract_size: None,
            quantity_kind: QuantityKind::BaseUnits,
            capabilities: CapabilitySet::EMPTY.with(CapabilityId::Tickers),
        }
    }

    #[test]
    fn venue_mask_from_selected_and_intersects() {
        assert_eq!(VenueMask::from_selected(&[]), VenueMask::ALL);
        let binance_only = VenueMask::from_selected(&[VenueId::Binance]);
        assert!(binance_only.allows(VenueId::Binance));
        assert!(!binance_only.allows(VenueId::Okx));

        let okx_only = VenueMask::from_selected(&[VenueId::Okx]);
        assert!(!binance_only.intersects(okx_only));

        let both = VenueMask::from_selected(&[VenueId::Binance, VenueId::Okx]);
        assert!(both.intersects(binance_only));
        assert!(both.intersects(okx_only));
    }

    #[test]
    fn reconcile_catalog_dedup_excludes_terminal_spot_and_non_force_order() {
        let binance_perp = VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP);
        let binance_spot = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
        let okx_swap = VenueRoute::new_static(VenueId::Okx, OKX_SWAP);
        let hl_perp = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);

        let caps_fo = CapabilitySet::EMPTY.with(CapabilityId::ForceOrder);
        let caps_no_fo = CapabilitySet::EMPTY.with(CapabilityId::Tickers);

        let scopes = vec![
            ScopeDescriptor {
                route: binance_perp.clone(),
                capabilities: caps_fo,
                has_catalog: true,
            },
            ScopeDescriptor {
                route: binance_spot.clone(),
                capabilities: caps_no_fo,
                has_catalog: true,
            },
            ScopeDescriptor {
                route: okx_swap.clone(),
                capabilities: caps_fo,
                has_catalog: true,
            },
            ScopeDescriptor {
                route: hl_perp.clone(),
                capabilities: caps_no_fo,
                has_catalog: true,
            },
        ];

        let listings = vec![
            perp_listing(&binance_perp, "ETH", "USDT", "USDT", ListingStatus::Trading),
            perp_listing(&binance_perp, "BTC", "USDT", "USDT", ListingStatus::Trading),
            perp_listing(&binance_perp, "BTC", "USDC", "USDC", ListingStatus::Trading),
            perp_listing(&binance_perp, "OLD", "USDT", "USDT", ListingStatus::Expired),
            spot_listing(&binance_spot, "ADA", "USDT"),
            perp_listing(&okx_swap, "BTC", "USDT", "USDT", ListingStatus::Trading),
            perp_listing(&okx_swap, "SOL", "USDT", "USDT", ListingStatus::Trading),
            perp_listing(&okx_swap, "DEAD", "USDT", "USDT", ListingStatus::Settled),
            perp_listing(&hl_perp, "HYPE", "USDC", "USDC", ListingStatus::Trading),
        ];

        let snapshot = CatalogSnapshot::new(1, scopes, listings);
        let b_keys = collect_perpetual_listing_keys(&snapshot, &binance_perp);
        assert_eq!(b_keys.len(), 3);
        let o_keys = collect_perpetual_listing_keys(&snapshot, &okx_swap);
        assert_eq!(o_keys.len(), 2);

        let mut engine = LiquidationsEngine::new();
        let _ = engine.reconcile_catalog(&snapshot);

        assert_eq!(
            engine.available_symbols_for_mask(VenueMask::ALL),
            vec![
                SmolStr::new_static("BTC/USDC:USDC"),
                SmolStr::new_static("BTC/USDT:USDT"),
                SmolStr::new_static("ETH/USDT:USDT"),
                SmolStr::new_static("SOL/USDT:USDT"),
            ]
        );
        assert_eq!(
            engine.available_symbols_for_mask(VenueMask::from_selected(&[VenueId::Binance])),
            vec![
                SmolStr::new_static("BTC/USDC:USDC"),
                SmolStr::new_static("BTC/USDT:USDT"),
                SmolStr::new_static("ETH/USDT:USDT"),
            ]
        );
        assert_eq!(
            engine.available_symbols_for_mask(VenueMask::from_selected(&[VenueId::Okx])),
            vec![
                SmolStr::new_static("BTC/USDT:USDT"),
                SmolStr::new_static("SOL/USDT:USDT"),
            ]
        );
        assert!(engine.is_symbol_available_for_mask(
            "BTC/USDT:USDT",
            VenueMask::from_selected(&[VenueId::Okx])
        ));
        assert!(!engine.is_symbol_available_for_mask(
            "ETH/USDT:USDT",
            VenueMask::from_selected(&[VenueId::Okx])
        ));
        assert!(!engine.is_symbol_available_for_mask("HYPE/USDC:USDC", VenueMask::ALL));
        assert!(!engine.is_symbol_available_for_mask("OLD/USDT:USDT", VenueMask::ALL));
    }

    #[test]
    fn prune_and_apply_filters_exact_symbol_matching() {
        let binance_perp = VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP);
        let okx_swap = VenueRoute::new_static(VenueId::Okx, OKX_SWAP);
        let caps_fo = CapabilitySet::EMPTY.with(CapabilityId::ForceOrder);

        let mut engine = LiquidationsEngine::new();
        let mut persisted = vec![
            SmolStr::new_static("ETH/USDT:USDT"),
            SmolStr::new_static("SOL/USDT:USDT"),
        ];
        assert!(!engine.prune_symbols_for_selected_venues(&[VenueId::Okx], &mut persisted));
        assert_eq!(persisted.len(), 2);

        let snapshot = CatalogSnapshot::new(
            1,
            vec![
                ScopeDescriptor {
                    route: binance_perp.clone(),
                    capabilities: caps_fo,
                    has_catalog: true,
                },
                ScopeDescriptor {
                    route: okx_swap.clone(),
                    capabilities: caps_fo,
                    has_catalog: true,
                },
            ],
            vec![
                perp_listing(&binance_perp, "BTC", "USDT", "USDT", ListingStatus::Trading),
                perp_listing(&binance_perp, "BTC", "USDC", "USDC", ListingStatus::Trading),
                perp_listing(&binance_perp, "ETH", "USDT", "USDT", ListingStatus::Trading),
                perp_listing(&okx_swap, "SOL", "USDT", "USDT", ListingStatus::Trading),
            ],
        );
        let _ = engine.reconcile_catalog(&snapshot);

        assert!(engine.prune_symbols_for_selected_venues(&[VenueId::Okx], &mut persisted));
        assert_eq!(persisted, vec![SmolStr::new_static("SOL/USDT:USDT")]);

        let btc_usdt = ListingKey::new(binance_perp.clone(), "BTC/USDT:USDT");
        let btc_usdc = ListingKey::new(binance_perp, "BTC/USDC:USDC");
        let mut flash = Vec::new();
        let mut audio = Vec::new();
        let _ = engine.ingest_live_batch(
            &[
                ForceOrder {
                    listing: btc_usdt.clone(),
                    position_side: PositionSide::Short,
                    price: dec("50000"),
                    quantity: dec("1"),
                    timestamp: ts(1_000),
                },
                ForceOrder {
                    listing: btc_usdc,
                    position_side: PositionSide::Long,
                    price: dec("50000"),
                    quantity: dec("2"),
                    timestamp: ts(2_000),
                },
            ],
            1.0,
            &mut flash,
            &mut audio,
        );
        assert_eq!(engine.unified_rows().len(), 2);

        let filter_syms = vec![SmolStr::new_static("BTC/USDT:USDT")];
        assert!(engine.apply_filters(&[], &filter_syms, MinNotionalFilter::All));
        assert!(!engine.apply_filters(
            &[],
            &[
                SmolStr::new_static("BTC/USDT:USDT"),
                SmolStr::new_static("BTC/USDT:USDT"),
            ],
            MinNotionalFilter::All,
        ));
        assert_eq!(engine.unified_rows().len(), 1);
        assert_eq!(
            engine
                .listing(engine.unified_rows()[0].listing_id)
                .map(|l| &l.key),
            Some(&btc_usdt)
        );
    }
}
