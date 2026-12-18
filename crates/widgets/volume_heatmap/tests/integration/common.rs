use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use ahash::AHashMap;
use data_core::{
    decimal::{Decimal, parse_decimal},
    download::BoxFuture,
    stream::DataStream,
    time::UnixMillis,
};
use market_model::{
    error::MarketError,
    instrument::{
        CatalogSnapshot, Instrument, ListingInfo, ListingKey, ListingStatus, QuantityKind,
    },
    market::{
        Adjustment, Candle, CandleQuery, ForceOrder, LongShortRatioPoint, MarketTrade,
        OpenInterestPoint, OrderBookSnapshot, OrderBookUpdate, StatsQuery, TakerVolumePoint,
        Ticker, TimeFrame,
    },
    memory::InMemoryMarketHub,
    ports::{CatalogReader, MarketDataSource},
    prediction::{
        PredictionEventDetail, PredictionEventRef, PredictionEventsPage, PredictionEventsQuery,
        PredictionLegRef, PredictionOrderBook, PredictionOrderBookUpdate, PredictionRange,
        PredictionSeries,
    },
    venue::{
        BINANCE_SPOT, BINANCE_USD_M_PERP, CapabilityId, CapabilitySet, HYPERLIQUID_CORE_PERP,
        HYPERLIQUID_CORE_SPOT, OKX_SPOT, OKX_SWAP, ScopeDescriptor, VenueId, VenueRoute,
    },
};
use parking_lot::Mutex;
use smol_str::SmolStr;
use tokio::sync::watch;
use ui::{
    finance::treemap::{TILE_PAD_X, TILE_PAD_Y},
    text::shaper::TextShaper,
};
use widget::{
    headless::{assertions::find_node_by_a11y, harness::WidgetHarness},
    services::ServiceMap,
};

pub const ALL_TICKERS_CAPS: CapabilitySet = CapabilitySet::EMPTY
    .with(CapabilityId::Tickers)
    .with(CapabilityId::AllTickers);

pub type RouteTickersAnswer = Result<Vec<Ticker>, MarketError>;

pub struct FakeHeatmapRig {
    pub hub: InMemoryMarketHub,
    pub binance_spot: VenueRoute,
    pub binance_perp: VenueRoute,
    pub okx_spot: VenueRoute,
    pub okx_swap: VenueRoute,
    pub hl_spot: VenueRoute,
    pub hl_perp: VenueRoute,
    pub scopes: Mutex<Vec<ScopeDescriptor>>,
    pub listings: Mutex<Vec<ListingInfo>>,
    pub answers: Arc<Mutex<AHashMap<VenueRoute, RouteTickersAnswer>>>,
    pub fetch_counts: Arc<Mutex<AHashMap<VenueRoute, usize>>>,
    pub delay_ms: Arc<AtomicUsize>,
    pub block_binance: Arc<AtomicBool>,
}

pub struct UnblockGuard(Arc<AtomicBool>);

impl Drop for UnblockGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl FakeHeatmapRig {
    pub fn new() -> Self {
        Self {
            hub: InMemoryMarketHub::new(),
            binance_spot: VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT),
            binance_perp: VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP),
            okx_spot: VenueRoute::new_static(VenueId::Okx, OKX_SPOT),
            okx_swap: VenueRoute::new_static(VenueId::Okx, OKX_SWAP),
            hl_spot: VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT),
            hl_perp: VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP),
            scopes: Mutex::new(Vec::new()),
            listings: Mutex::new(Vec::new()),
            answers: Arc::new(Mutex::new(AHashMap::new())),
            fetch_counts: Arc::new(Mutex::new(AHashMap::new())),
            delay_ms: Arc::new(AtomicUsize::new(0)),
            block_binance: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn upsert_venue(
        &self,
        venue: VenueId,
        new_scopes: Vec<ScopeDescriptor>,
        new_listings: Vec<ListingInfo>,
    ) {
        let mut scopes = self.scopes.lock();
        scopes.retain(|s| s.route.venue != venue);
        scopes.extend(new_scopes);
        let mut listings = self.listings.lock();
        listings.retain(|l| l.key.route.venue != venue);
        listings.extend(new_listings);
        self.hub.set_catalog(scopes.clone(), listings.clone());
    }

    pub fn remove_venue(&self, venue: VenueId) {
        self.upsert_venue(venue, Vec::new(), Vec::new());
    }

    pub fn clear_all(&self) {
        self.scopes.lock().clear();
        self.listings.lock().clear();
        self.hub.set_catalog(Vec::new(), Vec::new());
    }

    pub fn load_binance(&self, spot_entries: Vec<ListingInfo>, perp_entries: Vec<ListingInfo>) {
        let mut combined = spot_entries;
        combined.extend(perp_entries);
        self.upsert_venue(
            VenueId::Binance,
            vec![
                ScopeDescriptor {
                    route: self.binance_spot.clone(),
                    capabilities: ALL_TICKERS_CAPS,
                    has_catalog: true,
                },
                ScopeDescriptor {
                    route: self.binance_perp.clone(),
                    capabilities: ALL_TICKERS_CAPS,
                    has_catalog: true,
                },
            ],
            combined,
        );
    }

    pub fn load_okx(&self, spot_entries: Vec<ListingInfo>, swap_entries: Vec<ListingInfo>) {
        let mut combined = spot_entries;
        combined.extend(swap_entries);
        self.upsert_venue(
            VenueId::Okx,
            vec![
                ScopeDescriptor {
                    route: self.okx_spot.clone(),
                    capabilities: ALL_TICKERS_CAPS,
                    has_catalog: true,
                },
                ScopeDescriptor {
                    route: self.okx_swap.clone(),
                    capabilities: ALL_TICKERS_CAPS,
                    has_catalog: true,
                },
            ],
            combined,
        );
    }

    pub fn load_hyperliquid(&self, spot_entries: Vec<ListingInfo>, perp_entries: Vec<ListingInfo>) {
        let mut combined = spot_entries;
        combined.extend(perp_entries);
        self.upsert_venue(
            VenueId::Hyperliquid,
            vec![
                ScopeDescriptor {
                    route: self.hl_spot.clone(),
                    capabilities: ALL_TICKERS_CAPS,
                    has_catalog: true,
                },
                ScopeDescriptor {
                    route: self.hl_perp.clone(),
                    capabilities: ALL_TICKERS_CAPS,
                    has_catalog: true,
                },
            ],
            combined,
        );
    }

    pub fn set_route_tickers(&self, route: VenueRoute, tickers: Vec<Ticker>) {
        self.answers.lock().insert(route, Ok(tickers));
    }

    pub fn set_route_error(&self, route: VenueRoute, error: MarketError) {
        self.answers.lock().insert(route, Err(error));
    }

    pub fn fetch_count(&self, route: &VenueRoute) -> usize {
        self.fetch_counts.lock().get(route).copied().unwrap_or(0)
    }

    pub fn total_spot_fetches(&self) -> usize {
        self.fetch_count(&self.binance_spot)
            + self.fetch_count(&self.okx_spot)
            + self.fetch_count(&self.hl_spot)
    }

    pub fn total_perp_fetches(&self) -> usize {
        self.fetch_count(&self.binance_perp)
            + self.fetch_count(&self.okx_swap)
            + self.fetch_count(&self.hl_perp)
    }

    pub fn set_delay_ms(&self, ms: usize) {
        self.delay_ms.store(ms, Ordering::Release);
    }

    pub fn block_binance_guard(&self) -> UnblockGuard {
        self.block_binance.store(true, Ordering::Release);
        UnblockGuard(Arc::clone(&self.block_binance))
    }
}

impl CatalogReader for FakeHeatmapRig {
    fn snapshot(&self) -> Arc<CatalogSnapshot> {
        self.hub.snapshot()
    }

    fn subscribe_generation(&self) -> watch::Receiver<u64> {
        self.hub.subscribe_generation()
    }

    fn supported_timeframes(&self, route: &VenueRoute) -> Result<Vec<TimeFrame>, MarketError> {
        self.hub.supported_timeframes(route)
    }

    fn supported_adjustments(&self, route: &VenueRoute) -> Result<Vec<Adjustment>, MarketError> {
        self.hub.supported_adjustments(route)
    }

    fn order_book_depth(&self, route: &VenueRoute) -> Result<u16, MarketError> {
        self.hub.order_book_depth(route)
    }
}

impl MarketDataSource for FakeHeatmapRig {
    fn candles(&self, query: CandleQuery) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
        self.hub.candles(query)
    }

    fn subscribe_candles(
        &self,
        listing: ListingKey,
        timeframe: TimeFrame,
        adjustment: Adjustment,
    ) -> BoxFuture<'_, Result<DataStream<Candle>, MarketError>> {
        self.hub.subscribe_candles(listing, timeframe, adjustment)
    }

    fn order_book(
        &self,
        listing: ListingKey,
        depth: u16,
    ) -> BoxFuture<'_, Result<OrderBookSnapshot, MarketError>> {
        self.hub.order_book(listing, depth)
    }

    fn subscribe_order_book(
        &self,
        listing: ListingKey,
        depth: u16,
    ) -> BoxFuture<'_, Result<DataStream<OrderBookUpdate>, MarketError>> {
        self.hub.subscribe_order_book(listing, depth)
    }

    fn trades(
        &self,
        listing: ListingKey,
        limit: usize,
    ) -> BoxFuture<'_, Result<Vec<MarketTrade>, MarketError>> {
        self.hub.trades(listing, limit)
    }

    fn subscribe_trades(
        &self,
        listing: ListingKey,
    ) -> BoxFuture<'_, Result<DataStream<MarketTrade>, MarketError>> {
        self.hub.subscribe_trades(listing)
    }

    fn subscribe_force_orders(
        &self,
        route: VenueRoute,
    ) -> BoxFuture<'_, Result<DataStream<ForceOrder>, MarketError>> {
        self.hub.subscribe_force_orders(route)
    }

    fn ticker(&self, listing: ListingKey) -> BoxFuture<'_, Result<Ticker, MarketError>> {
        self.hub.ticker(listing)
    }

    fn all_tickers(&self, route: VenueRoute) -> BoxFuture<'_, Result<Vec<Ticker>, MarketError>> {
        *self.fetch_counts.lock().entry(route.clone()).or_insert(0) += 1;
        let answers = Arc::clone(&self.answers);
        let delay_ref = Arc::clone(&self.delay_ms);
        let block_ref = Arc::clone(&self.block_binance);
        Box::pin(async move {
            let sleep_ms = delay_ref.load(Ordering::Acquire);
            if sleep_ms > 0 {
                tokio::time::sleep(Duration::from_millis(sleep_ms as u64)).await;
            }
            if route.venue == VenueId::Binance {
                let started = tokio::time::Instant::now();
                while block_ref.load(Ordering::Acquire)
                    && started.elapsed() < Duration::from_secs(3)
                {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            }
            answers
                .lock()
                .get(&route)
                .cloned()
                .unwrap_or_else(|| Ok(Vec::new()))
        })
    }

    fn subscribe_ticker(
        &self,
        listing: ListingKey,
    ) -> BoxFuture<'_, Result<DataStream<Ticker>, MarketError>> {
        self.hub.subscribe_ticker(listing)
    }

    fn open_interest(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<OpenInterestPoint>, MarketError>> {
        self.hub.open_interest(query)
    }

    fn top_trader_account_ratio(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        self.hub.top_trader_account_ratio(query)
    }

    fn top_trader_position_ratio(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        self.hub.top_trader_position_ratio(query)
    }

    fn long_short_account_ratio(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        self.hub.long_short_account_ratio(query)
    }

    fn taker_volume(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<TakerVolumePoint>, MarketError>> {
        self.hub.taker_volume(query)
    }

    fn prediction_events(
        &self,
        query: PredictionEventsQuery,
    ) -> BoxFuture<'_, Result<PredictionEventsPage, MarketError>> {
        self.hub.prediction_events(query)
    }

    fn prediction_event(
        &self,
        event: PredictionEventRef,
    ) -> BoxFuture<'_, Result<PredictionEventDetail, MarketError>> {
        self.hub.prediction_event(event)
    }

    fn prediction_series(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        range: PredictionRange,
    ) -> BoxFuture<'_, Result<Vec<PredictionSeries>, MarketError>> {
        self.hub.prediction_series(event, legs, range)
    }

    fn subscribe_prediction_series(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionSeries>>, MarketError>> {
        self.hub.subscribe_prediction_series(event, legs)
    }

    fn prediction_order_book(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<PredictionOrderBook, MarketError>> {
        self.hub.prediction_order_book(event, legs, leg)
    }

    fn subscribe_prediction_order_book(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionOrderBookUpdate>>, MarketError>> {
        self.hub.subscribe_prediction_order_book(event, legs, leg)
    }
}

pub fn register_rig(services: &ServiceMap, rig: &Arc<FakeHeatmapRig>) {
    services.insert::<dyn CatalogReader>(Arc::clone(rig) as Arc<dyn CatalogReader>);
    services.insert::<dyn MarketDataSource>(Arc::clone(rig) as Arc<dyn MarketDataSource>);
}

fn listing_entry(route: &VenueRoute, instrument: Instrument, symbol: &str) -> ListingInfo {
    ListingInfo {
        key: instrument.listing_key(route.clone()),
        instrument,
        status: ListingStatus::Trading,
        description: None,
        native_symbol: SmolStr::new(symbol),
        price_tick: parse_decimal("0.01").expect("price tick"),
        qty_step: parse_decimal("0.001").expect("qty step"),
        contract_size: None,
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: ALL_TICKERS_CAPS,
    }
}

pub fn spot_entry(route: &VenueRoute, base: &str, quote: &str, symbol: &str) -> ListingInfo {
    listing_entry(
        route,
        Instrument::Spot {
            base: SmolStr::new(base),
            quote: SmolStr::new(quote),
            disambiguator: None,
        },
        symbol,
    )
}

pub fn perp_entry(route: &VenueRoute, base: &str, symbol: &str) -> ListingInfo {
    listing_entry(
        route,
        Instrument::Perpetual {
            base: SmolStr::new(base),
            quote: SmolStr::new_static("USDT"),
            settle: SmolStr::new_static("USDT"),
        },
        symbol,
    )
}

pub fn make_ticker(key: ListingKey, open: &str, last: &str, quote_volume: &str) -> Ticker {
    Ticker {
        listing: key,
        timestamp: UnixMillis::ZERO,
        monotonic_id: Some(1),
        open: parse_decimal(open).expect("open"),
        high: None,
        low: None,
        last: parse_decimal(last).expect("last"),
        volume: Decimal::ZERO,
        quote_volume: Some(parse_decimal(quote_volume).expect("quote_volume")),
        mark_price: None,
        index_price: None,
    }
}

pub fn make_ticker_dec(
    key: ListingKey,
    monotonic_id: Option<i64>,
    open: Decimal,
    last: Decimal,
    quote_volume: Option<Decimal>,
) -> Ticker {
    Ticker {
        listing: key,
        timestamp: UnixMillis::ZERO,
        monotonic_id,
        open,
        high: None,
        low: None,
        last,
        volume: Decimal::ZERO,
        quote_volume,
        mark_price: None,
        index_price: None,
    }
}

pub fn treemap_tile_nodes(harness: &WidgetHarness) -> Vec<ui::headless::DomDumpNode> {
    let treemap_group = find_node_by_a11y(harness.window(), accesskit::Role::Group, "treemap")
        .expect("treemap group node");
    harness
        .dom_nodes()
        .into_iter()
        .filter(|n| {
            n.visible
                && n.parent == Some(treemap_group.id)
                && n.a11y_role == Some(accesskit::Role::Button)
        })
        .collect()
}

pub fn count_truncation_violations(harness: &WidgetHarness, shaper: &mut TextShaper) -> u64 {
    let window = harness.window();
    let mut violations = 0u64;
    for tile in treemap_tile_nodes(harness) {
        let children = window.children(tile.id);
        let title_node = children[0];
        let Some(content) = window.text_content(title_node) else {
            violations += 1;
            continue;
        };
        if content.text.contains('…') || content.text.contains("...") || content.text.contains('/')
        {
            violations += 1;
        }
        let Some(style) = content.style_override.as_ref() else {
            violations += 1;
            continue;
        };
        let shaped = shaper.shape(&content.text, &[], style, None);
        let avail_w = tile.width - 2.0 * TILE_PAD_X;
        let avail_h = tile.height - 2.0 * TILE_PAD_Y;
        if shaped.width > avail_w + 0.2 || shaped.height > avail_h + 0.2 {
            violations += 1;
        }
    }
    violations
}

pub fn build_multi_venue_rig(
    bases: &[(&str, &str, &str, &str, &str, &str)],
) -> Arc<FakeHeatmapRig> {
    let rig = Arc::new(FakeHeatmapRig::new());
    let mut b_entries = Vec::new();
    let mut b_tickers = Vec::new();
    let mut o_entries = Vec::new();
    let mut o_tickers = Vec::new();
    let mut h_entries = Vec::new();
    let mut h_tickers = Vec::new();

    for &(base, open, last, b_usdt, o_usdt, h_usdc) in bases {
        if b_usdt != "-" {
            let be = spot_entry(&rig.binance_spot, base, "USDT", &format!("{base}USDT"));
            b_tickers.push(make_ticker(be.key.clone(), open, last, b_usdt));
            b_entries.push(be);
        }

        if o_usdt != "-" {
            let oe = spot_entry(&rig.okx_spot, base, "USDT", &format!("{base}-USDT"));
            o_tickers.push(make_ticker(oe.key.clone(), open, last, o_usdt));
            o_entries.push(oe);
        }
        if h_usdc != "-" {
            let he = spot_entry(&rig.hl_spot, base, "USDC", &format!("{base}USDC"));
            h_tickers.push(make_ticker(he.key.clone(), open, last, h_usdc));
            h_entries.push(he);
        }
    }

    let b_perp = perp_entry(&rig.binance_perp, "PERPBTC", "BTCUSDT");
    let o_swap = perp_entry(&rig.okx_swap, "PERPETH", "ETH-USDT-SWAP");
    let h_perp = perp_entry(&rig.hl_perp, "PERPSOL", "SOL-PERP");
    rig.set_route_tickers(
        rig.binance_perp.clone(),
        vec![make_ticker(b_perp.key.clone(), "100", "110", "999999999")],
    );
    rig.set_route_tickers(
        rig.okx_swap.clone(),
        vec![make_ticker(o_swap.key.clone(), "100", "110", "888888888")],
    );
    rig.set_route_tickers(
        rig.hl_perp.clone(),
        vec![make_ticker(h_perp.key.clone(), "100", "110", "777777777")],
    );

    rig.set_route_tickers(rig.binance_spot.clone(), b_tickers);
    rig.set_route_tickers(rig.okx_spot.clone(), o_tickers);
    rig.set_route_tickers(rig.hl_spot.clone(), h_tickers);
    rig.load_binance(b_entries, vec![b_perp]);
    rig.load_okx(o_entries, vec![o_swap]);
    rig.load_hyperliquid(h_entries, vec![h_perp]);
    rig
}
