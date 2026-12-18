use std::cmp::Ordering;

use ahash::{AHashMap, AHashSet};
use data_core::{decimal::Decimal, stream::StreamState};
use i18n::t;
use market_model::{
    error::MarketError,
    instrument::{CatalogSnapshot, InstrumentKind, ListingKey},
    market::Ticker,
    venue::{VenueId, VenueMask},
};
use smol_str::{SmolStr, format_smolstr};
use thiserror::Error;
use ui::kit::icon::IconName;
use widget::services::{LanguageState, WidgetHost};

use crate::{
    config::{
        DEFAULT_LIST_ID, MAX_WATCHLIST_ENTRIES, MAX_WATCHLISTS, SortDirection, WatchlistConfig,
        WatchlistGroupConfig, WatchlistSort, WatchlistSortColumn,
    },
    flash::FlashCandidate,
    format::{
        FormattedTickerMetrics, MarketTableKind, PriceDirection, decimal_to_f64,
        format_quantity_unit, format_ticker_metrics_with_decimals, market_table_kind,
        route_display_label, tick_decimals_from_opt, unloaded_route_notice, venue_brand_icon,
    },
    stream::{RowError, StreamHealth, accept_monotonic, format_market_error},
};

pub const SORT_THROTTLE_S: f64 = 0.50;
pub const SPARKLINE_CAPACITY: usize = 60;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct UniverseId(pub u16);

#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum WatchlistError {
    #[error("watchlist capacity exceeded (maximum {maximum})")]
    CapacityExceeded { maximum: usize },
    #[error("watchlist sub-list capacity exceeded (maximum {maximum})")]
    ListCapacityExceeded { maximum: usize },
    #[error("listing is already in the watchlist")]
    DuplicateEntry,
    #[error("listing is no longer in the watchlist")]
    EntryNotActive,
    #[error(transparent)]
    Market(#[from] MarketError),
}

impl WatchlistError {
    pub fn localize(&self, lang: &LanguageState) -> SmolStr {
        match self {
            Self::CapacityExceeded { maximum } => {
                t!(
                    lang.translate(),
                    "error.watchlist.capacity",
                    maximum = maximum
                )
            }
            Self::ListCapacityExceeded { maximum } => {
                t!(
                    lang.translate(),
                    "error.watchlist.list_capacity",
                    maximum = maximum
                )
            }
            Self::DuplicateEntry => lang.text("error.watchlist.duplicate_entry"),
            Self::EntryNotActive => lang.text("error.watchlist.entry_not_active"),
            Self::Market(error) => format_market_error(error, lang),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct SparklineRing {
    samples: [f32; SPARKLINE_CAPACITY],
    head: u8,
    len: u8,
    min: f32,
    max: f32,
    version: u64,
}

impl Default for SparklineRing {
    fn default() -> Self {
        Self {
            samples: [0.0; SPARKLINE_CAPACITY],
            head: 0,
            len: 0,
            min: 0.0,
            max: 0.0,
            version: 0,
        }
    }
}

impl SparklineRing {
    pub fn push(&mut self, value: f32) {
        if !value.is_finite() {
            return;
        }
        let cap = SPARKLINE_CAPACITY;
        let len = self.len as usize;
        if len < cap {
            let idx = (self.head as usize + len) % cap;
            self.samples[idx] = value;
            self.len = (len + 1) as u8;
            if len == 0 {
                self.min = value;
                self.max = value;
            } else {
                self.min = self.min.min(value);
                self.max = self.max.max(value);
            }
        } else {
            let evicted = self.samples[self.head as usize];
            self.samples[self.head as usize] = value;
            self.head = ((self.head as usize + 1) % cap) as u8;
            if value <= self.min {
                self.min = value;
            }
            if value >= self.max {
                self.max = value;
            }
            if evicted <= self.min || evicted >= self.max {
                self.recompute_extrema();
            }
        }
        self.version = self.version.wrapping_add(1).max(1);
    }

    fn recompute_extrema(&mut self) {
        let len = self.len as usize;
        if len == 0 {
            self.min = 0.0;
            self.max = 0.0;
            return;
        }
        let mut lo = f32::INFINITY;
        let mut hi = f32::NEG_INFINITY;
        for i in 0..len {
            let v = self.samples[(self.head as usize + i) % SPARKLINE_CAPACITY];
            lo = lo.min(v);
            hi = hi.max(v);
        }
        self.min = lo;
        self.max = hi;
    }

    pub const fn len(&self) -> usize {
        self.len as usize
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub const fn min(&self) -> f32 {
        self.min
    }

    pub const fn max(&self) -> f32 {
        self.max
    }

    pub const fn version(&self) -> u64 {
        self.version
    }

    pub fn get(&self, index: usize) -> f32 {
        self.samples[(self.head as usize + index) % SPARKLINE_CAPACITY]
    }
}

pub struct ExtractedWatchlist {
    pub group: WatchlistGroupConfig,
    pub snapshots: AHashMap<ListingKey, Ticker>,
    pub sparklines: AHashMap<ListingKey, SparklineRing>,
    pub stop_streams: Vec<ListingKey>,
    pub source_now_empty: bool,
}

#[derive(Clone, Debug, Default)]
pub struct WatchlistWarm {
    pub snapshots: AHashMap<ListingKey, Ticker>,
    pub sparklines: AHashMap<ListingKey, SparklineRing>,
    pub active_list_id: Option<SmolStr>,
    pub scroll_y: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FilterPolarity {
    #[default]
    All,
    UpOnly,
    DownOnly,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ActiveMarketWindow {
    #[default]
    AllContinuous,
    AllUsSession,
    Mixed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BreadthStats {
    pub up: usize,
    pub flat: usize,
    pub down: usize,
    pub failed: usize,
    pub active_count: usize,
    pub unique_count: usize,
}

impl BreadthStats {
    pub fn ratios(self) -> (f32, f32, f32) {
        let total = self.up + self.flat + self.down;
        if total == 0 {
            return (0.0, 0.0, 0.0);
        }
        let t = total as f32;
        (
            self.up as f32 / t,
            self.flat as f32 / t,
            self.down as f32 / t,
        )
    }
}

#[derive(Clone, Debug)]
pub struct UniverseEntry {
    pub id: UniverseId,
    pub key: ListingKey,
    pub route_loaded: bool,
    pub route_label: SmolStr,
    pub unloaded_notice: SmolStr,
    pub instrument_label: SmolStr,
    pub kind: Option<InstrumentKind>,
    pub table_kind: MarketTableKind,
    pub venue_icon: IconName,
    pub quote_code: SmolStr,
    pub quantity_unit_label: SmolStr,
    pub price_tick: Option<Decimal>,
    pub tick_decimals: usize,
    pub last_ticker: Option<Ticker>,
    pub last_monotonic_id: Option<i64>,
    pub metrics: Option<FormattedTickerMetrics>,
    pub sparkline: SparklineRing,
    pub health: StreamHealth,
    pub stream_generation: u64,
    pub stream_running: bool,
    pub ref_count: u16,
}

impl UniverseEntry {
    fn new(
        id: UniverseId,
        key: ListingKey,
        warm_ticker: Option<Ticker>,
        warm_sparkline: Option<SparklineRing>,
        host: &WidgetHost,
    ) -> Self {
        let last_monotonic_id = warm_ticker.as_ref().and_then(|t| t.monotonic_id);
        let route_label = route_display_label(&key.route, &host.language);
        let unloaded_notice = unloaded_route_notice(&key.route, &host.language);
        let instrument_label = key.symbol.clone();
        let table_kind = market_table_kind(&key.route);
        let venue_icon = venue_brand_icon(key.route.venue);
        let mut sparkline = warm_sparkline.unwrap_or_default();
        if sparkline.is_empty()
            && let Some(t) = &warm_ticker
        {
            sparkline.push(decimal_to_f64(t.last) as f32);
        }
        let metrics = warm_ticker
            .as_ref()
            .map(|t| format_ticker_metrics_with_decimals(t, 2));
        Self {
            id,
            key,
            route_loaded: false,
            route_label,
            unloaded_notice,
            instrument_label,
            kind: None,
            table_kind,
            venue_icon,
            quote_code: SmolStr::new_static(""),
            quantity_unit_label: SmolStr::new_static(""),
            price_tick: None,
            tick_decimals: 2,
            last_ticker: warm_ticker,
            last_monotonic_id,
            metrics,
            sparkline,
            health: StreamHealth::Unloaded,
            stream_generation: 0,
            stream_running: false,
            ref_count: 0,
        }
    }

    pub fn resolve_metadata(&mut self, snapshot: Option<&CatalogSnapshot>, host: &WidgetHost) {
        self.route_label = route_display_label(&self.key.route, &host.language);
        self.unloaded_notice = unloaded_route_notice(&self.key.route, &host.language);
        let Some(snapshot) = snapshot else {
            self.route_loaded = false;
            self.health = StreamHealth::Unloaded;
            return;
        };
        let loaded = snapshot.is_route_loaded(&self.key.route);
        self.route_loaded = loaded;
        if !loaded {
            self.health = StreamHealth::Unloaded;
            return;
        }
        if matches!(self.health, StreamHealth::Unloaded) {
            self.health = if self.last_ticker.is_some() {
                StreamHealth::Live
            } else {
                StreamHealth::Loading
            };
        }
        self.instrument_label = self.key.symbol.clone();
        if let Some(info) = snapshot.get(&self.key) {
            self.kind = Some(info.kind());
            self.price_tick = (info.price_tick > Decimal::ZERO).then_some(info.price_tick);
            self.tick_decimals = tick_decimals_from_opt(self.price_tick);
            self.quote_code = SmolStr::new(info.quote());
            self.quantity_unit_label = format_quantity_unit(info, &host.language);
        }
        self.recompute_metrics();
    }

    pub fn recompute_metrics(&mut self) {
        self.metrics = self
            .last_ticker
            .as_ref()
            .map(|t| format_ticker_metrics_with_decimals(t, self.tick_decimals));
    }

    pub fn apply_ticker(&mut self, ticker: Ticker, samples: &[f32]) -> Option<PriceDirection> {
        if !accept_monotonic(&mut self.last_monotonic_id, ticker.monotonic_id) {
            return None;
        }
        let tick_direction = self
            .last_ticker
            .as_ref()
            .map_or(PriceDirection::Flat, |prev| {
                match ticker.last.cmp(&prev.last) {
                    Ordering::Greater => PriceDirection::Up,
                    Ordering::Less => PriceDirection::Down,
                    Ordering::Equal => PriceDirection::Flat,
                }
            });
        if samples.is_empty() {
            let last_f = decimal_to_f64(ticker.last) as f32;
            if self.sparkline.is_empty() || !matches!(tick_direction, PriceDirection::Flat) {
                self.sparkline.push(last_f);
            }
        } else {
            for &sample in samples {
                if self.sparkline.is_empty()
                    || (self.sparkline.get(self.sparkline.len() - 1) - sample).abs() > f32::EPSILON
                {
                    self.sparkline.push(sample);
                }
            }
        }
        self.last_ticker = Some(ticker);
        self.health = StreamHealth::Live;
        self.recompute_metrics();
        Some(tick_direction)
    }
}

#[derive(Clone, Debug)]
pub struct WatchlistTabState {
    pub id: SmolStr,
    pub name: SmolStr,
    pub entries: Vec<UniverseId>,
    pub pinned: AHashSet<UniverseId>,
    pub sort: Option<WatchlistSort>,
}

impl WatchlistTabState {
    pub fn display_name(&self, lang: &LanguageState) -> SmolStr {
        if self.name.trim().is_empty() {
            lang.text("widget.watchlist.default_list_name")
        } else {
            self.name.clone()
        }
    }

    pub fn is_pinned(&self, id: UniverseId) -> bool {
        self.pinned.contains(&id)
    }
}

#[derive(Clone, Debug, Default)]
pub struct CatalogReconcileOutcome {
    pub start_streams: Vec<(ListingKey, u64)>,
    pub stop_streams: Vec<ListingKey>,
    pub pruned_any: bool,
    pub changed: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct BatchApplyOutcome {
    pub any_updated: bool,
    pub active_tab_touched: bool,
    pub reprojected: bool,
}

pub struct WatchlistEngine {
    universe: Vec<Option<UniverseEntry>>,
    free_ids: Vec<UniverseId>,
    key_to_id: AHashMap<ListingKey, UniverseId>,
    unique_count: usize,
    lists: Vec<WatchlistTabState>,
    active_list: usize,
    next_list_seq: u32,
    polarity: FilterPolarity,
    projected: Vec<UniverseId>,
    pinned_projected_len: usize,
    breadth: BreadthStats,
    active_window: ActiveMarketWindow,
    last_sort_s: f64,
    sort_pending: bool,
    projection_rebuilds: u64,
}

impl WatchlistEngine {
    pub fn from_config(
        config: WatchlistConfig,
        mut warm: Option<WatchlistWarm>,
        host: &WidgetHost,
    ) -> Self {
        let mut engine = Self {
            universe: Vec::with_capacity(MAX_WATCHLIST_ENTRIES),
            free_ids: Vec::new(),
            key_to_id: AHashMap::with_capacity(MAX_WATCHLIST_ENTRIES),
            unique_count: 0,
            lists: Vec::with_capacity(config.lists.len().max(1)),
            active_list: 0,
            next_list_seq: 1,
            polarity: FilterPolarity::All,
            projected: Vec::with_capacity(MAX_WATCHLIST_ENTRIES),
            pinned_projected_len: 0,
            breadth: BreadthStats::default(),
            active_window: ActiveMarketWindow::AllContinuous,
            last_sort_s: -10.0,
            sort_pending: false,
            projection_rebuilds: 0,
        };

        let raw_lists = if config.lists.is_empty() {
            vec![WatchlistGroupConfig::default_empty()]
        } else {
            config.lists
        };

        for group in raw_lists.into_iter().take(MAX_WATCHLISTS) {
            let mut entries = Vec::with_capacity(group.entries.len());
            let mut local_seen: AHashSet<UniverseId> = AHashSet::with_capacity(group.entries.len());
            for key in group.entries {
                if let Some(id) = engine.get_or_alloc_entry(&key, warm.as_mut(), host)
                    && local_seen.insert(id)
                {
                    if let Some(slot) = engine.universe[id.0 as usize].as_mut() {
                        slot.ref_count = slot.ref_count.saturating_add(1);
                    }
                    entries.push(id);
                }
            }
            let mut pinned = AHashSet::with_capacity(group.pinned.len());
            for pin_key in group.pinned {
                if let Some(&id) = engine.key_to_id.get(&pin_key)
                    && local_seen.contains(&id)
                {
                    pinned.insert(id);
                }
            }
            engine.lists.push(WatchlistTabState {
                id: group.id,
                name: group.name,
                entries,
                pinned,
                sort: group.sort,
            });
        }

        if engine.lists.is_empty() {
            engine.lists.push(WatchlistTabState {
                id: SmolStr::new_static(DEFAULT_LIST_ID),
                name: SmolStr::new_static(""),
                entries: Vec::new(),
                pinned: AHashSet::new(),
                sort: None,
            });
        }

        engine.next_list_seq = (engine.lists.len() as u32) + 1;

        let desired_active_id = warm
            .as_ref()
            .and_then(|w| w.active_list_id.as_deref())
            .unwrap_or(config.active_list_id.as_str());
        if let Some(idx) = engine
            .lists
            .iter()
            .position(|l| l.id.as_str() == desired_active_id)
        {
            engine.active_list = idx;
        }

        engine.rebuild_projection_and_stats(0.0);
        engine
    }

    fn get_or_alloc_entry(
        &mut self,
        key: &ListingKey,
        warm: Option<&mut WatchlistWarm>,
        host: &WidgetHost,
    ) -> Option<UniverseId> {
        if let Some(&existing) = self.key_to_id.get(key) {
            return Some(existing);
        }
        if self.unique_count >= MAX_WATCHLIST_ENTRIES {
            return None;
        }
        let id = if let Some(reused) = self.free_ids.pop() {
            reused
        } else {
            let next = UniverseId(self.universe.len() as u16);
            self.universe.push(None);
            next
        };
        let (warm_ticker, warm_spark) = match warm {
            Some(w) => (w.snapshots.remove(key), w.sparklines.remove(key)),
            None => (None, None),
        };
        let entry = UniverseEntry::new(id, key.clone(), warm_ticker, warm_spark, host);
        self.universe[id.0 as usize] = Some(entry);
        self.key_to_id.insert(key.clone(), id);
        self.unique_count += 1;
        Some(id)
    }

    fn release_entry_ref(&mut self, id: UniverseId) -> Option<ListingKey> {
        let should_free = {
            let slot = self.universe.get_mut(id.0 as usize)?.as_mut()?;
            slot.ref_count = slot.ref_count.saturating_sub(1);
            slot.ref_count == 0
        };
        if !should_free {
            return None;
        }
        let removed = self.universe[id.0 as usize].take()?;
        self.key_to_id.remove(&removed.key);
        self.free_ids.push(id);
        self.unique_count = self.unique_count.saturating_sub(1);
        Some(removed.key)
    }

    pub fn entry(&self, id: UniverseId) -> Option<&UniverseEntry> {
        self.universe.get(id.0 as usize).and_then(Option::as_ref)
    }

    pub fn entry_mut(&mut self, id: UniverseId) -> Option<&mut UniverseEntry> {
        self.universe
            .get_mut(id.0 as usize)
            .and_then(Option::as_mut)
    }

    pub fn id_for_key(&self, key: &ListingKey) -> Option<UniverseId> {
        self.key_to_id.get(key).copied()
    }

    pub fn iter_universe(&self) -> impl Iterator<Item = &UniverseEntry> {
        self.universe.iter().filter_map(Option::as_ref)
    }

    pub fn lists(&self) -> &[WatchlistTabState] {
        &self.lists
    }

    pub fn active_list_index(&self) -> usize {
        self.active_list
    }

    pub fn active_list(&self) -> &WatchlistTabState {
        &self.lists[self.active_list]
    }

    pub const fn unique_count(&self) -> usize {
        self.unique_count
    }

    pub fn projected(&self) -> &[UniverseId] {
        &self.projected
    }

    pub const fn pinned_projected_len(&self) -> usize {
        self.pinned_projected_len
    }

    pub const fn breadth(&self) -> BreadthStats {
        self.breadth
    }

    pub const fn active_window(&self) -> ActiveMarketWindow {
        self.active_window
    }

    pub const fn polarity(&self) -> FilterPolarity {
        self.polarity
    }

    pub const fn sort_pending(&self) -> bool {
        self.sort_pending
    }

    pub const fn projection_rebuilds(&self) -> u64 {
        self.projection_rebuilds
    }

    pub const fn has_active_filter(&self) -> bool {
        !matches!(self.polarity, FilterPolarity::All)
    }

    pub fn can_drag_reorder(&self) -> bool {
        self.active_list().sort.is_none() && !self.has_active_filter() && self.projected.len() >= 2
    }

    pub fn is_pinned_in_active(&self, id: UniverseId) -> bool {
        self.active_list().is_pinned(id)
    }

    pub fn any_loaded_entry(&self) -> bool {
        self.iter_universe().any(|e| e.route_loaded)
    }

    pub fn referenced_venues(&self) -> VenueMask {
        let mut mask = VenueMask::EMPTY;
        for entry in self.iter_universe() {
            mask.insert(entry.key.route.venue);
        }
        mask
    }

    pub fn distinct_referenced_venues(&self, limit: usize) -> Vec<VenueId> {
        let mut out = Vec::with_capacity(limit.min(VenueId::ALL.len()));
        for &id in &self.active_list().entries {
            if let Some(entry) = self.entry(id) {
                let venue = entry.key.route.venue;
                if !out.contains(&venue) {
                    out.push(venue);
                    if out.len() >= limit {
                        return out;
                    }
                }
            }
        }
        for entry in self.iter_universe() {
            let venue = entry.key.route.venue;
            if !out.contains(&venue) {
                out.push(venue);
                if out.len() >= limit {
                    break;
                }
            }
        }
        out
    }

    pub fn reconcile_catalog(
        &mut self,
        snapshot: Option<&CatalogSnapshot>,
        host: &WidgetHost,
        now_s: f64,
    ) -> CatalogReconcileOutcome {
        let mut out = CatalogReconcileOutcome::default();
        let Some(snapshot) = snapshot else {
            for slot in self.universe.iter_mut().flatten() {
                if slot.stream_running {
                    out.stop_streams.push(slot.key.clone());
                    slot.stream_running = false;
                }
                slot.resolve_metadata(None, host);
                out.changed = true;
            }
            self.rebuild_projection_and_stats(now_s);
            return out;
        };

        let mut pruned_ids: Vec<UniverseId> = Vec::new();
        for slot in self.universe.iter().flatten() {
            if !snapshot.is_route_loaded(&slot.key.route) {
                continue;
            }
            let keep = snapshot
                .get(&slot.key)
                .is_some_and(|listing| !listing.status.is_terminal());
            if !keep {
                pruned_ids.push(slot.id);
            }
        }

        if !pruned_ids.is_empty() {
            out.pruned_any = true;
            out.changed = true;
            for id in pruned_ids {
                for list in &mut self.lists {
                    list.entries.retain(|&eid| eid != id);
                    list.pinned.remove(&id);
                }
                if let Some(removed) = self.universe[id.0 as usize].take() {
                    if removed.stream_running {
                        out.stop_streams.push(removed.key.clone());
                    }
                    self.key_to_id.remove(&removed.key);
                    self.free_ids.push(id);
                    self.unique_count = self.unique_count.saturating_sub(1);
                }
            }
        }

        for slot in self.universe.iter_mut().flatten() {
            let was_loaded = slot.route_loaded;
            slot.resolve_metadata(Some(snapshot), host);
            if slot.route_loaded && !slot.stream_running {
                slot.stream_generation = slot.stream_generation.wrapping_add(1).max(1);
                slot.stream_running = true;
                slot.health = if slot.last_ticker.is_some() {
                    StreamHealth::Live
                } else {
                    StreamHealth::Loading
                };
                out.start_streams
                    .push((slot.key.clone(), slot.stream_generation));
                out.changed = true;
            } else if !slot.route_loaded && slot.stream_running {
                slot.stream_running = false;
                out.stop_streams.push(slot.key.clone());
                out.changed = true;
            } else if was_loaded != slot.route_loaded {
                out.changed = true;
            }
        }

        self.rebuild_projection_and_stats(now_s);
        out
    }

    pub fn refresh_locale(&mut self, snapshot: Option<&CatalogSnapshot>, host: &WidgetHost) {
        for slot in self.universe.iter_mut().flatten() {
            slot.resolve_metadata(snapshot, host);
        }
    }

    pub fn add_entry_to_active(
        &mut self,
        key: ListingKey,
        snapshot: Option<&CatalogSnapshot>,
        host: &WidgetHost,
        now_s: f64,
    ) -> Result<(UniverseId, Option<(ListingKey, u64)>), WatchlistError> {
        if let Some(&existing_id) = self.key_to_id.get(&key) {
            if self.lists[self.active_list].entries.contains(&existing_id) {
                return Err(WatchlistError::DuplicateEntry);
            }
            if let Some(slot) = self.universe[existing_id.0 as usize].as_mut() {
                slot.ref_count = slot.ref_count.saturating_add(1);
            }
            self.lists[self.active_list].entries.push(existing_id);
            self.rebuild_projection_and_stats(now_s);
            return Ok((existing_id, None));
        }

        if self.unique_count >= MAX_WATCHLIST_ENTRIES {
            return Err(WatchlistError::CapacityExceeded {
                maximum: MAX_WATCHLIST_ENTRIES,
            });
        }

        let id =
            self.get_or_alloc_entry(&key, None, host)
                .ok_or(WatchlistError::CapacityExceeded {
                    maximum: MAX_WATCHLIST_ENTRIES,
                })?;
        let mut start = None;
        if let Some(slot) = self.universe[id.0 as usize].as_mut() {
            slot.ref_count = 1;
            slot.resolve_metadata(snapshot, host);
            if slot.route_loaded {
                slot.stream_generation = 1;
                slot.stream_running = true;
                slot.health = StreamHealth::Loading;
                start = Some((slot.key.clone(), slot.stream_generation));
            }
        }
        self.lists[self.active_list].entries.push(id);
        self.rebuild_projection_and_stats(now_s);
        Ok((id, start))
    }

    pub fn remove_from_active(&mut self, id: UniverseId, now_s: f64) -> Option<ListingKey> {
        let list = &mut self.lists[self.active_list];
        let pos = list.entries.iter().position(|&eid| eid == id)?;
        list.entries.remove(pos);
        list.pinned.remove(&id);
        let stopped = self.release_entry_ref(id);
        self.rebuild_projection_and_stats(now_s);
        stopped
    }

    pub fn remove_from_all(&mut self, id: UniverseId, now_s: f64) -> Option<ListingKey> {
        let mut removed_any = false;
        for list in &mut self.lists {
            let before = list.entries.len();
            list.entries.retain(|&eid| eid != id);
            list.pinned.remove(&id);
            if list.entries.len() != before {
                removed_any = true;
            }
        }
        if !removed_any {
            return None;
        }
        let stopped = if let Some(removed) = self.universe[id.0 as usize].take() {
            self.key_to_id.remove(&removed.key);
            self.free_ids.push(id);
            self.unique_count = self.unique_count.saturating_sub(1);
            Some(removed.key)
        } else {
            None
        };
        self.rebuild_projection_and_stats(now_s);
        stopped
    }

    pub fn toggle_pin_in_active(&mut self, id: UniverseId, now_s: f64) -> bool {
        let list = &mut self.lists[self.active_list];
        if !list.entries.contains(&id) {
            return false;
        }
        if !list.pinned.remove(&id) {
            list.pinned.insert(id);
        }
        self.rebuild_projection(now_s);
        true
    }

    pub fn copy_to_list(
        &mut self,
        id: UniverseId,
        target_list_idx: usize,
        now_s: f64,
    ) -> Result<(), WatchlistError> {
        if target_list_idx >= self.lists.len() || self.entry(id).is_none() {
            return Err(WatchlistError::EntryNotActive);
        }
        if self.lists[target_list_idx].entries.contains(&id) {
            return Err(WatchlistError::DuplicateEntry);
        }
        if let Some(slot) = self.universe[id.0 as usize].as_mut() {
            slot.ref_count = slot.ref_count.saturating_add(1);
        }
        self.lists[target_list_idx].entries.push(id);
        if target_list_idx == self.active_list {
            self.rebuild_projection_and_stats(now_s);
        }
        Ok(())
    }

    pub fn move_to_list(
        &mut self,
        id: UniverseId,
        target_list_idx: usize,
        now_s: f64,
    ) -> Result<(), WatchlistError> {
        if target_list_idx >= self.lists.len() || target_list_idx == self.active_list {
            return Err(WatchlistError::EntryNotActive);
        }
        let src = self.active_list;
        let Some(pos) = self.lists[src].entries.iter().position(|&eid| eid == id) else {
            return Err(WatchlistError::EntryNotActive);
        };
        let was_pinned = self.lists[src].pinned.remove(&id);
        self.lists[src].entries.remove(pos);

        if self.lists[target_list_idx].entries.contains(&id) {
            let _ = self.release_entry_ref(id);
        } else {
            self.lists[target_list_idx].entries.push(id);
            if was_pinned {
                self.lists[target_list_idx].pinned.insert(id);
            }
        }
        self.rebuild_projection_and_stats(now_s);
        Ok(())
    }

    pub fn reorder_in_active(
        &mut self,
        source_id: UniverseId,
        target_projected_index: usize,
        now_s: f64,
    ) -> bool {
        if !self.can_drag_reorder() {
            return false;
        }
        let is_pinned = self.lists[self.active_list].is_pinned(source_id);
        let pin_len = self.pinned_projected_len;
        let (band_start, band_end) = if is_pinned {
            (0, pin_len)
        } else {
            (pin_len, self.projected.len())
        };
        if band_end <= band_start + 1 {
            return false;
        }
        let clamped_target = target_projected_index.clamp(band_start, band_end - 1);
        let Some(cur_proj_idx) = self.projected.iter().position(|&id| id == source_id) else {
            return false;
        };
        if cur_proj_idx == clamped_target {
            return false;
        }
        let mut band: Vec<UniverseId> = self.projected[band_start..band_end].to_vec();
        let local_from = cur_proj_idx - band_start;
        let local_to = clamped_target - band_start;
        let moved = band.remove(local_from);
        band.insert(local_to, moved);

        let mut next_entries = Vec::with_capacity(self.lists[self.active_list].entries.len());
        if is_pinned {
            next_entries.extend_from_slice(&band);
            next_entries.extend_from_slice(&self.projected[pin_len..]);
        } else {
            next_entries.extend_from_slice(&self.projected[..pin_len]);
            next_entries.extend_from_slice(&band);
        }
        self.lists[self.active_list].entries = next_entries;
        self.rebuild_projection(now_s);
        true
    }

    pub fn list_index_by_id(&self, id: &str) -> Option<usize> {
        self.lists.iter().position(|l| l.id.as_str() == id)
    }

    pub fn reorder_list(&mut self, from_idx: usize, to_idx: usize) -> bool {
        if from_idx >= self.lists.len() || to_idx >= self.lists.len() || from_idx == to_idx {
            return false;
        }
        let active_id = self.lists[self.active_list].id.clone();
        let moved = self.lists.remove(from_idx);
        self.lists.insert(to_idx, moved);
        if let Some(next_active) = self.lists.iter().position(|l| l.id == active_id) {
            self.active_list = next_active;
        }
        true
    }

    pub fn list_keys(&self, list_idx: usize) -> Vec<ListingKey> {
        let Some(list) = self.lists.get(list_idx) else {
            return Vec::new();
        };
        list.entries
            .iter()
            .filter_map(|&id| self.entry(id).map(|e| e.key.clone()))
            .collect()
    }

    pub fn can_merge_list(&self, incoming_keys: &[ListingKey]) -> bool {
        if self.lists.len() >= MAX_WATCHLISTS {
            return false;
        }
        let mut unseen = AHashSet::with_capacity(incoming_keys.len());
        for key in incoming_keys {
            if !self.key_to_id.contains_key(key) {
                unseen.insert(key);
            }
        }
        self.unique_count + unseen.len() <= MAX_WATCHLIST_ENTRIES
    }

    pub fn extract_list(
        &mut self,
        list_idx: usize,
        allow_last: bool,
        now_s: f64,
    ) -> Option<ExtractedWatchlist> {
        if list_idx >= self.lists.len() || (!allow_last && self.lists.len() <= 1) {
            return None;
        }
        let list = &self.lists[list_idx];
        let mut entries = Vec::with_capacity(list.entries.len());
        let mut pinned = Vec::with_capacity(list.pinned.len());
        let mut snapshots = AHashMap::with_capacity(list.entries.len());
        let mut sparklines = AHashMap::with_capacity(list.entries.len());
        for &id in &list.entries {
            if let Some(entry) = self.entry(id) {
                entries.push(entry.key.clone());
                if list.pinned.contains(&id) {
                    pinned.push(entry.key.clone());
                }
                if let Some(ticker) = &entry.last_ticker {
                    snapshots.insert(entry.key.clone(), ticker.clone());
                }
                if !entry.sparkline.is_empty() {
                    sparklines.insert(entry.key.clone(), entry.sparkline);
                }
            }
        }
        let group = WatchlistGroupConfig {
            id: list.id.clone(),
            name: list.name.clone(),
            entries,
            pinned,
            sort: list.sort,
        };
        let removed = self.lists.remove(list_idx);
        let mut stop_streams = Vec::new();
        for id in removed.entries {
            if let Some(key) = self.release_entry_ref(id) {
                stop_streams.push(key);
            }
        }
        let source_now_empty = self.lists.is_empty();
        if source_now_empty {
            self.active_list = 0;
            self.projected.clear();
            self.pinned_projected_len = 0;
            self.breadth = BreadthStats::default();
        } else {
            if self.active_list >= self.lists.len() {
                self.active_list = self.lists.len() - 1;
            } else if self.active_list > list_idx {
                self.active_list -= 1;
            }
            self.rebuild_projection_and_stats(now_s);
        }
        Some(ExtractedWatchlist {
            group,
            snapshots,
            sparklines,
            stop_streams,
            source_now_empty,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn insert_merged_list(
        &mut self,
        mut group: WatchlistGroupConfig,
        insert_at: Option<usize>,
        snapshots: AHashMap<ListingKey, Ticker>,
        sparklines: AHashMap<ListingKey, SparklineRing>,
        snapshot: Option<&CatalogSnapshot>,
        host: &WidgetHost,
        now_s: f64,
    ) -> Result<Vec<(ListingKey, u64)>, WatchlistError> {
        if self.lists.len() >= MAX_WATCHLISTS {
            return Err(WatchlistError::ListCapacityExceeded {
                maximum: MAX_WATCHLISTS,
            });
        }
        if !self.can_merge_list(&group.entries) {
            return Err(WatchlistError::CapacityExceeded {
                maximum: MAX_WATCHLIST_ENTRIES,
            });
        }
        if group.id.is_empty() || self.lists.iter().any(|l| l.id == group.id) {
            group.id = loop {
                let candidate = format_smolstr!("list-{}", self.next_list_seq);
                self.next_list_seq = self.next_list_seq.wrapping_add(1).max(1);
                if !self.lists.iter().any(|l| l.id == candidate) {
                    break candidate;
                }
            };
        }

        let mut warm = WatchlistWarm {
            snapshots,
            sparklines,
            active_list_id: None,
            scroll_y: 0.0,
        };
        let mut entries = Vec::with_capacity(group.entries.len());
        let mut local_seen = AHashSet::with_capacity(group.entries.len());
        let mut start_streams = Vec::new();
        for key in &group.entries {
            let existed = self.key_to_id.contains_key(key);
            let Some(id) = self.get_or_alloc_entry(key, Some(&mut warm), host) else {
                continue;
            };
            if !local_seen.insert(id) {
                continue;
            }
            if let Some(slot) = self.universe[id.0 as usize].as_mut() {
                slot.ref_count = slot.ref_count.saturating_add(1);
                if existed {
                    if slot.sparkline.is_empty()
                        && let Some(sp) = warm.sparklines.remove(key)
                    {
                        slot.sparkline = sp;
                    }
                    if slot.last_ticker.is_none()
                        && let Some(t) = warm.snapshots.remove(key)
                    {
                        slot.last_monotonic_id = t.monotonic_id;
                        slot.metrics =
                            Some(format_ticker_metrics_with_decimals(&t, slot.tick_decimals));
                        slot.last_ticker = Some(t);
                    }
                } else {
                    slot.resolve_metadata(snapshot, host);
                    if slot.route_loaded {
                        slot.stream_generation = 1;
                        slot.stream_running = true;
                        slot.health = StreamHealth::Loading;
                        start_streams.push((slot.key.clone(), slot.stream_generation));
                    }
                }
            }
            entries.push(id);
        }

        let mut pinned = AHashSet::with_capacity(group.pinned.len());
        for pin_key in &group.pinned {
            if let Some(&id) = self.key_to_id.get(pin_key)
                && local_seen.contains(&id)
            {
                pinned.insert(id);
            }
        }

        let pos = insert_at.unwrap_or(self.lists.len()).min(self.lists.len());
        self.lists.insert(
            pos,
            WatchlistTabState {
                id: group.id,
                name: group.name,
                entries,
                pinned,
                sort: group.sort,
            },
        );
        self.active_list = pos;
        self.rebuild_projection_and_stats(now_s);
        Ok(start_streams)
    }

    pub fn create_list(&mut self, name: SmolStr, now_s: f64) -> Result<usize, WatchlistError> {
        if self.lists.len() >= MAX_WATCHLISTS {
            return Err(WatchlistError::ListCapacityExceeded {
                maximum: MAX_WATCHLISTS,
            });
        }
        let id = loop {
            let candidate = format_smolstr!("list-{}", self.next_list_seq);
            self.next_list_seq = self.next_list_seq.wrapping_add(1).max(1);
            if !self.lists.iter().any(|l| l.id == candidate) {
                break candidate;
            }
        };
        self.lists.push(WatchlistTabState {
            id,
            name,
            entries: Vec::new(),
            pinned: AHashSet::new(),
            sort: None,
        });
        self.active_list = self.lists.len() - 1;
        self.rebuild_projection_and_stats(now_s);
        Ok(self.active_list)
    }

    pub fn rename_list(&mut self, list_idx: usize, name: SmolStr) -> bool {
        let trimmed = name.trim();
        let Some(list) = self.lists.get_mut(list_idx) else {
            return false;
        };
        if trimmed.is_empty() || list.name.as_str() == trimmed {
            return false;
        }
        list.name = SmolStr::new(trimmed);
        true
    }

    pub fn delete_list(&mut self, list_idx: usize, now_s: f64) -> Option<Vec<ListingKey>> {
        if self.lists.len() <= 1 || list_idx >= self.lists.len() {
            return None;
        }
        let removed = self.lists.remove(list_idx);
        let mut stopped = Vec::new();
        for id in removed.entries {
            if let Some(key) = self.release_entry_ref(id) {
                stopped.push(key);
            }
        }
        if self.active_list >= self.lists.len() {
            self.active_list = self.lists.len() - 1;
        } else if self.active_list > list_idx {
            self.active_list -= 1;
        }
        self.rebuild_projection_and_stats(now_s);
        Some(stopped)
    }

    pub fn switch_list(&mut self, list_idx: usize, now_s: f64) -> bool {
        if list_idx >= self.lists.len() || list_idx == self.active_list {
            return false;
        }
        self.active_list = list_idx;
        self.rebuild_projection_and_stats(now_s);
        true
    }

    pub fn toggle_sort_column(&mut self, column: WatchlistSortColumn, now_s: f64) {
        let cur = self.lists[self.active_list].sort;
        self.lists[self.active_list].sort = WatchlistSort::cycle(cur, column);
        self.rebuild_projection(now_s);
    }

    pub fn set_sort(&mut self, sort: Option<WatchlistSort>, now_s: f64) {
        self.lists[self.active_list].sort = sort;
        self.rebuild_projection(now_s);
    }

    pub fn set_polarity(&mut self, polarity: FilterPolarity, now_s: f64) -> bool {
        if self.polarity == polarity {
            return false;
        }
        self.polarity = polarity;
        self.rebuild_projection(now_s);
        true
    }

    pub fn apply_ticker_update(
        &mut self,
        key: &ListingKey,
        generation: u64,
        ticker: Ticker,
        samples: &[f32],
        out_flashes: &mut Vec<FlashCandidate>,
    ) -> Option<UniverseId> {
        let &id = self.key_to_id.get(key)?;
        let entry = self.universe[id.0 as usize].as_mut()?;
        if entry.stream_generation != generation {
            return None;
        }
        let dir = entry.apply_ticker(ticker, samples)?;
        if !matches!(dir, PriceDirection::Flat) {
            out_flashes.push(FlashCandidate {
                key: id.0,
                is_up: matches!(dir, PriceDirection::Up),
            });
        }
        Some(id)
    }

    pub fn apply_stream_status(
        &mut self,
        key: &ListingKey,
        generation: u64,
        state: StreamState,
    ) -> Option<UniverseId> {
        let &id = self.key_to_id.get(key)?;
        let entry = self.universe[id.0 as usize].as_mut()?;
        if entry.stream_generation != generation {
            return None;
        }
        entry.health = match state {
            StreamState::Connecting => {
                if entry.last_ticker.is_some() {
                    StreamHealth::Live
                } else {
                    StreamHealth::Loading
                }
            }
            StreamState::Live => StreamHealth::Live,
            StreamState::Reconnecting { attempt } => StreamHealth::Reconnecting(attempt),
            StreamState::Resyncing => StreamHealth::Resyncing,
            StreamState::Closed(reason) => {
                entry.stream_running = false;
                StreamHealth::Failed(RowError::StreamClosed(reason))
            }
        };
        Some(id)
    }

    pub fn apply_stream_failed(
        &mut self,
        key: &ListingKey,
        generation: u64,
        error: RowError,
    ) -> Option<UniverseId> {
        let &id = self.key_to_id.get(key)?;
        let entry = self.universe[id.0 as usize].as_mut()?;
        if entry.stream_generation != generation {
            return None;
        }
        entry.health = StreamHealth::Failed(error);
        entry.stream_running = false;
        Some(id)
    }

    pub fn prepare_retry(&mut self, id: UniverseId) -> Option<(ListingKey, u64)> {
        let entry = self.universe.get_mut(id.0 as usize)?.as_mut()?;
        if !entry.route_loaded {
            return None;
        }
        entry.last_monotonic_id = None;
        entry.stream_generation = entry.stream_generation.wrapping_add(1).max(1);
        entry.stream_running = true;
        entry.health = if entry.last_ticker.is_some() {
            StreamHealth::Resyncing
        } else {
            StreamHealth::Loading
        };
        Some((entry.key.clone(), entry.stream_generation))
    }

    pub fn failed_ids_in_active(&self) -> Vec<UniverseId> {
        self.lists[self.active_list]
            .entries
            .iter()
            .copied()
            .filter(|&id| {
                self.entry(id)
                    .is_some_and(|e| e.route_loaded && e.health.is_failed())
            })
            .collect()
    }

    pub fn finish_live_batch(
        &mut self,
        touched_any: bool,
        now_s: f64,
        hover_frozen: bool,
    ) -> BatchApplyOutcome {
        if !touched_any {
            return BatchApplyOutcome::default();
        }
        self.recompute_breadth_and_window();
        let needs_dynamic_sort = self.lists[self.active_list]
            .sort
            .is_some_and(|s| s.column.is_dynamic());
        let needs_polarity_filter = !matches!(self.polarity, FilterPolarity::All);

        if needs_dynamic_sort || needs_polarity_filter {
            if hover_frozen {
                self.sort_pending = true;
                return BatchApplyOutcome {
                    any_updated: true,
                    active_tab_touched: true,
                    reprojected: false,
                };
            }
            if now_s - self.last_sort_s >= SORT_THROTTLE_S {
                self.rebuild_projection(now_s);
                return BatchApplyOutcome {
                    any_updated: true,
                    active_tab_touched: true,
                    reprojected: true,
                };
            }
            self.sort_pending = true;
        }

        BatchApplyOutcome {
            any_updated: true,
            active_tab_touched: true,
            reprojected: false,
        }
    }

    pub fn flush_pending_sort(&mut self, now_s: f64, hover_frozen: bool, force_now: bool) -> bool {
        if !self.sort_pending || hover_frozen {
            return false;
        }
        if !force_now && now_s - self.last_sort_s < SORT_THROTTLE_S {
            return false;
        }
        self.rebuild_projection(now_s);
        true
    }

    fn rebuild_projection_and_stats(&mut self, now_s: f64) {
        self.recompute_breadth_and_window();
        self.rebuild_projection(now_s);
    }

    pub fn rebuild_projection(&mut self, now_s: f64) {
        self.projected.clear();
        self.sort_pending = false;
        self.last_sort_s = now_s;
        self.projection_rebuilds = self.projection_rebuilds.wrapping_add(1);

        let list = &self.lists[self.active_list];
        let polarity = self.polarity;
        let pinned_count = if matches!(polarity, FilterPolarity::All) {
            if list.pinned.is_empty() {
                self.projected.extend_from_slice(&list.entries);
                0
            } else {
                let mut pinned = 0usize;
                for &id in &list.entries {
                    if list.pinned.contains(&id) {
                        self.projected.push(id);
                        pinned += 1;
                    }
                }
                for &id in &list.entries {
                    if !list.pinned.contains(&id) {
                        self.projected.push(id);
                    }
                }
                pinned
            }
        } else if list.pinned.is_empty() {
            for &id in &list.entries {
                if self.matches_polarity(id, polarity) {
                    self.projected.push(id);
                }
            }
            0
        } else {
            let mut pinned = 0usize;
            for &id in &list.entries {
                if list.pinned.contains(&id) && self.matches_polarity(id, polarity) {
                    self.projected.push(id);
                    pinned += 1;
                }
            }
            for &id in &list.entries {
                if !list.pinned.contains(&id) && self.matches_polarity(id, polarity) {
                    self.projected.push(id);
                }
            }
            pinned
        };
        self.pinned_projected_len = pinned_count;

        if let Some(sort) = list.sort {
            let universe = &self.universe;
            let cmp = |a: &UniverseId, b: &UniverseId| compare_entries(universe, *a, *b, sort);
            self.projected[..pinned_count].sort_by(cmp);
            self.projected[pinned_count..].sort_by(cmp);
        }
    }

    fn matches_polarity(&self, id: UniverseId, polarity: FilterPolarity) -> bool {
        let Some(entry) = self.entry(id) else {
            return false;
        };
        let Some(metrics) = entry.metrics.as_ref() else {
            return false;
        };
        match polarity {
            FilterPolarity::All => true,
            FilterPolarity::UpOnly => matches!(metrics.direction, PriceDirection::Up),
            FilterPolarity::DownOnly => matches!(metrics.direction, PriceDirection::Down),
        }
    }

    fn recompute_breadth_and_window(&mut self) {
        let list = &self.lists[self.active_list];
        let mut up = 0usize;
        let mut flat = 0usize;
        let mut down = 0usize;
        let mut failed = 0usize;
        let mut saw_cont = false;
        let mut saw_us = false;

        for &id in &list.entries {
            let Some(entry) = self.entry(id) else {
                continue;
            };
            match entry.table_kind {
                MarketTableKind::Continuous => saw_cont = true,
                MarketTableKind::UsSession => saw_us = true,
            }
            if entry.route_loaded && entry.health.is_failed() {
                failed += 1;
            }
            if let Some(metrics) = &entry.metrics {
                match metrics.direction {
                    PriceDirection::Up => up += 1,
                    PriceDirection::Down => down += 1,
                    PriceDirection::Flat => flat += 1,
                }
            }
        }

        self.breadth = BreadthStats {
            up,
            flat,
            down,
            failed,
            active_count: list.entries.len(),
            unique_count: self.unique_count,
        };
        self.active_window = match (saw_cont, saw_us) {
            (true, true) => ActiveMarketWindow::Mixed,
            (false, true) => ActiveMarketWindow::AllUsSession,
            _ => ActiveMarketWindow::AllContinuous,
        };
    }

    pub fn export_config(&self) -> WatchlistConfig {
        let lists = self
            .lists
            .iter()
            .map(|l| {
                let entries: Vec<ListingKey> = l
                    .entries
                    .iter()
                    .filter_map(|&id| self.entry(id).map(|e| e.key.clone()))
                    .collect();
                let pinned: Vec<ListingKey> = l
                    .entries
                    .iter()
                    .filter(|id| l.pinned.contains(id))
                    .filter_map(|&id| self.entry(id).map(|e| e.key.clone()))
                    .collect();
                WatchlistGroupConfig {
                    id: l.id.clone(),
                    name: l.name.clone(),
                    entries,
                    pinned,
                    sort: l.sort,
                }
            })
            .collect();
        let active_list_id = self
            .lists
            .get(self.active_list)
            .map_or_else(|| SmolStr::new_static(DEFAULT_LIST_ID), |l| l.id.clone());
        WatchlistConfig {
            lists,
            active_list_id,
        }
    }

    pub fn dehydrate(&self, scroll_y: f32) -> Option<WatchlistWarm> {
        let mut snapshots = AHashMap::with_capacity(self.unique_count);
        let mut sparklines = AHashMap::with_capacity(self.unique_count);
        for entry in self.iter_universe() {
            if let Some(ticker) = &entry.last_ticker {
                snapshots.insert(entry.key.clone(), ticker.clone());
            }
            if !entry.sparkline.is_empty() {
                sparklines.insert(entry.key.clone(), entry.sparkline);
            }
        }
        if snapshots.is_empty() && sparklines.is_empty() {
            return None;
        }
        Some(WatchlistWarm {
            snapshots,
            sparklines,
            active_list_id: Some(self.lists[self.active_list].id.clone()),
            scroll_y,
        })
    }
}

fn compare_entries(
    universe: &[Option<UniverseEntry>],
    a: UniverseId,
    b: UniverseId,
    sort: WatchlistSort,
) -> Ordering {
    let ea = universe.get(a.0 as usize).and_then(Option::as_ref);
    let eb = universe.get(b.0 as usize).and_then(Option::as_ref);
    let (Some(ea), Some(eb)) = (ea, eb) else {
        return Ordering::Equal;
    };

    if matches!(sort.column, WatchlistSortColumn::Instrument) {
        let loaded_ord = eb.route_loaded.cmp(&ea.route_loaded);
        if loaded_ord != Ordering::Equal {
            return loaded_ord;
        }
        let raw = ea
            .instrument_label
            .as_str()
            .cmp(eb.instrument_label.as_str())
            .then_with(|| ea.key.cmp(&eb.key));
        return match sort.direction {
            SortDirection::Asc => raw,
            SortDirection::Desc => raw.reverse(),
        };
    }

    let val_a = numeric_sort_key(ea, sort.column);
    let val_b = numeric_sort_key(eb, sort.column);
    match (val_a, val_b) {
        (Some(va), Some(vb)) => {
            let ord = va
                .total_cmp(&vb)
                .then_with(|| ea.instrument_label.cmp(&eb.instrument_label));
            match sort.direction {
                SortDirection::Asc => ord,
                SortDirection::Desc => ord.reverse(),
            }
        }
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => eb
            .route_loaded
            .cmp(&ea.route_loaded)
            .then_with(|| ea.instrument_label.cmp(&eb.instrument_label)),
    }
}

fn numeric_sort_key(entry: &UniverseEntry, col: WatchlistSortColumn) -> Option<f64> {
    if !entry.route_loaded {
        return None;
    }
    let m = entry.metrics.as_ref()?;
    let val = match col {
        WatchlistSortColumn::Instrument => return None,
        WatchlistSortColumn::Price => m.last_f64,
        WatchlistSortColumn::Change => m.change_f64,
        WatchlistSortColumn::ChangePercent => m.change_pct_f64?,
        WatchlistSortColumn::Volume => m.volume_f64,
        WatchlistSortColumn::Notional => m.notional_f64?,
    };
    val.is_finite().then_some(val)
}
