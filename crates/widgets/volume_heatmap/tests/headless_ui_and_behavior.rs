use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use ahash::AHashMap;
use data_core::{BoxFuture, DataStream, Decimal, UnixMillis, parse_decimal};
use i18n::Locale;
use market_model::{
    Adjustment, BINANCE_SPOT, BINANCE_USD_M_PERP, Candle, CandleQuery, CapabilityId, CapabilitySet,
    CatalogReader, CatalogSnapshot, ForceOrder, Instrument, ListingInfo, ListingKey, ListingStatus,
    LongShortRatioPoint, MarketDataSource, MarketError, MarketTrade, OKX_SPOT, OpenInterestPoint,
    OrderBookSnapshot, OrderBookUpdate, PredictionEventDetail, PredictionEventRef,
    PredictionEventsPage, PredictionEventsQuery, PredictionLegRef, PredictionOrderBook,
    PredictionOrderBookUpdate, PredictionRange, PredictionSeries, QuantityKind, ScopeDescriptor,
    StatsQuery, TakerVolumePoint, Ticker, TimeFrame, VenueId, VenueRoute,
    test_support::FakeMarketHub,
};
use parking_lot::Mutex;
use smol_str::SmolStr;
use tokio::sync::watch;
use ui::{
    event::InputKind,
    headless::HeadlessBackend,
    kit::icon::IconName,
    math::{LogicalRect, LogicalSize, px},
};
use volume_heatmap::{
    DEFAULT_ATTEMPT_TIMEOUT, DEFAULT_REFRESH_INTERVAL, HeatmapTiming, MAX_TICKERS_PER_ROUTE,
    TILE_LIMIT, VolumeHeatmapConfig, VolumeHeatmapWidget,
};
use widget::{
    prelude::*,
    test_support::{
        WidgetTestHarness, assert_contained_within, assert_contains_text, assert_has_a11y_role,
        assert_no_visible_text_overlap, assert_non_zero_area, assert_not_blank,
        assert_not_contains_text, assert_region_changed, assert_region_non_uniform,
        find_node_by_a11y,
    },
};

const ALL_TICKERS_CAPS: CapabilitySet = CapabilitySet::EMPTY
    .with(CapabilityId::Tickers)
    .with(CapabilityId::AllTickers);

type RouteTickersAnswer = Result<Vec<Ticker>, MarketError>;

struct FakeHeatmapRig {
    hub: FakeMarketHub,
    binance_spot: VenueRoute,
    binance_perp: VenueRoute,
    okx_spot: VenueRoute,
    scopes: Mutex<Vec<ScopeDescriptor>>,
    listings: Mutex<Vec<ListingInfo>>,
    answers: Arc<Mutex<AHashMap<VenueRoute, RouteTickersAnswer>>>,
    fetch_counts: Arc<Mutex<AHashMap<VenueRoute, usize>>>,
    delay_ms: Arc<AtomicUsize>,
    block_binance: Arc<AtomicBool>,
}

struct UnblockGuard(Arc<AtomicBool>);

impl Drop for UnblockGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl FakeHeatmapRig {
    fn new() -> Self {
        Self {
            hub: FakeMarketHub::new(),
            binance_spot: VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT),
            binance_perp: VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP),
            okx_spot: VenueRoute::new_static(VenueId::Okx, OKX_SPOT),
            scopes: Mutex::new(Vec::new()),
            listings: Mutex::new(Vec::new()),
            answers: Arc::new(Mutex::new(AHashMap::new())),
            fetch_counts: Arc::new(Mutex::new(AHashMap::new())),
            delay_ms: Arc::new(AtomicUsize::new(0)),
            block_binance: Arc::new(AtomicBool::new(false)),
        }
    }

    fn upsert_venue(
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

    fn load_binance(&self, spot_entries: Vec<ListingInfo>, perp_entries: Vec<ListingInfo>) {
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

    fn load_okx(&self, spot_entries: Vec<ListingInfo>) {
        self.upsert_venue(
            VenueId::Okx,
            vec![ScopeDescriptor {
                route: self.okx_spot.clone(),
                capabilities: ALL_TICKERS_CAPS,
                has_catalog: true,
            }],
            spot_entries,
        );
    }

    fn set_route_tickers(&self, route: VenueRoute, tickers: Vec<Ticker>) {
        self.answers.lock().insert(route, Ok(tickers));
    }

    fn set_route_error(&self, route: VenueRoute, error: MarketError) {
        self.answers.lock().insert(route, Err(error));
    }

    fn fetch_count(&self, route: &VenueRoute) -> usize {
        self.fetch_counts.lock().get(route).copied().unwrap_or(0)
    }

    fn set_delay_ms(&self, ms: usize) {
        self.delay_ms.store(ms, Ordering::Release);
    }

    fn block_binance_guard(&self) -> UnblockGuard {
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

fn register_rig(services: &ServiceMap, rig: &Arc<FakeHeatmapRig>) {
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

fn spot_entry(route: &VenueRoute, base: &str, quote: &str, symbol: &str) -> ListingInfo {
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

fn perp_entry(route: &VenueRoute, base: &str, symbol: &str) -> ListingInfo {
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

fn make_ticker(key: ListingKey, open: &str, last: &str, quote_volume: &str) -> Ticker {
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

fn decode_saved_heatmap_config(harness: &WidgetTestHarness) -> VolumeHeatmapConfig {
    let doc = harness
        .spy
        .last_saved_document()
        .expect("saved workspace document");
    let entry = doc.entries.first().expect("workspace entry");
    fn find_widget(layout: &WorkspaceLayout) -> Option<VolumeHeatmapConfig> {
        match layout {
            WorkspaceLayout::Pane { pane } => match &pane.content {
                PaneContentSpec::Widget { widget_id, config }
                    if widget_id.as_str() == "kytrix.volume_heatmap" =>
                {
                    Some(decode_or_default::<VolumeHeatmapConfig>(config.clone()))
                }
                _ => None,
            },
            WorkspaceLayout::Split { head, tail, .. } => {
                find_widget(head).or_else(|| find_widget(tail))
            }
        }
    }
    find_widget(&entry.layout).expect("volume_heatmap pane in saved document")
}

fn treemap_tile_nodes(harness: &WidgetTestHarness) -> Vec<ui::headless::DomDumpNode> {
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

#[test]
fn config_roundtrip_and_descriptor_metadata() {
    assert_eq!(
        VolumeHeatmapConfig::SCHEMA_VERSION,
        WidgetConfigSchemaVersion::V1
    );
    assert_eq!(
        VolumeHeatmapWidget::DESCRIPTOR.id.as_str(),
        "kytrix.volume_heatmap"
    );
    assert_eq!(
        VolumeHeatmapWidget::DESCRIPTOR.display_name_key,
        "widget.names.volume_heatmap"
    );
    assert_eq!(
        VolumeHeatmapWidget::DESCRIPTOR.description_key,
        Some("widget.descriptions.volume_heatmap")
    );
    assert_eq!(
        VolumeHeatmapWidget::DESCRIPTOR.category,
        WidgetCategory::Market
    );
    assert_eq!(VolumeHeatmapWidget::DESCRIPTOR.icon, IconName::Grid);
    assert_eq!(
        VolumeHeatmapWidget::DESCRIPTOR.instrument_role,
        InstrumentRole::None
    );
    assert_eq!(DEFAULT_REFRESH_INTERVAL, Duration::from_secs(600));
    assert_eq!(DEFAULT_ATTEMPT_TIMEOUT, Duration::from_secs(15));
    assert_eq!(TILE_LIMIT, 20);
    assert_eq!(MAX_TICKERS_PER_ROUTE, 10_000);

    let empty: VolumeHeatmapConfig = serde_json::from_str("{}").expect("empty config");
    assert_eq!(empty.venue, None);

    let with_extra: VolumeHeatmapConfig =
        serde_json::from_str(r#"{"venue":"binance","futureField":42}"#).expect("ignore unknown");
    assert_eq!(with_extra.venue, Some(VenueId::Binance));

    let cfg = VolumeHeatmapConfig {
        venue: Some(VenueId::Okx),
    };
    let encoded = VersionedWidgetConfig::encode(&cfg).expect("encode config");
    assert_eq!(encoded.decode::<VolumeHeatmapConfig>(), Some(cfg));
}

#[test]
fn waiting_state_to_loaded_spot_filtering_stablecoin_exclusion_and_top_20_ranking() {
    let rig_slot: Arc<Mutex<Option<Arc<FakeHeatmapRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let mut harness = WidgetTestHarness::for_widget::<VolumeHeatmapWidget>(
        VolumeHeatmapConfig::default(),
        move |_rt, services, _host| {
            let rig = Arc::new(FakeHeatmapRig::new());
            register_rig(services, &rig);
            *rig_init.lock() = Some(rig);
        },
    );

    assert_contains_text(harness.window(), "This market has not been loaded yet");
    assert_contains_text(harness.window(), "Binance");
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(120).idle);

    let rig = rig_slot.lock().clone().expect("rig");
    let mut spot_entries = Vec::new();
    let mut spot_tickers = Vec::new();

    for i in 0..22usize {
        let base = format!("C{i:02}");
        let quote = if i % 3 == 0 { "USDC" } else { "USDT" };
        let symbol = format!("{base}{quote}");
        let entry = spot_entry(&rig.binance_spot, &base, quote, &symbol);
        let key = entry.key.clone();
        let (open, close) = match i % 3 {
            0 => ("100", "112"),
            1 => ("100", "91"),
            _ => ("100", "100"),
        };
        let notional = format!("{}", (25 - i) * 10_000_000);
        spot_entries.push(entry);
        spot_tickers.push(make_ticker(key, open, close, &notional));
    }

    for excluded in ["U", "USDC", "USD1", "USD", "FDUSD", "USDS"] {
        let symbol = format!("{excluded}USDT");
        let entry = spot_entry(&rig.binance_spot, excluded, "USDT", &symbol);
        let key = entry.key.clone();
        spot_entries.push(entry);
        spot_tickers.push(make_ticker(key, "1", "1", "999000000000"));
    }

    let non_exact_quote = spot_entry(&rig.binance_spot, "NOQ1", "USDT0", "NOQ1USDT0");
    spot_tickers.push(make_ticker(
        non_exact_quote.key.clone(),
        "10",
        "12",
        "888000000000",
    ));
    spot_entries.push(non_exact_quote);

    let btc_quote = spot_entry(&rig.binance_spot, "NOQ2", "BTC", "NOQ2BTC");
    spot_tickers.push(make_ticker(
        btc_quote.key.clone(),
        "10",
        "12",
        "777000000000",
    ));
    spot_entries.push(btc_quote);

    let fiat_quote = spot_entry(&rig.binance_spot, "NOQ3", "USD", "NOQ3USD");
    spot_tickers.push(make_ticker(
        fiat_quote.key.clone(),
        "10",
        "12",
        "666000000000",
    ));
    spot_entries.push(fiat_quote);

    let perp_listing = perp_entry(&rig.binance_perp, "PERPONLY", "PERPONLYUSDT");
    let perp_ticker = make_ticker(perp_listing.key.clone(), "50", "55", "950000000000");

    rig.set_route_tickers(rig.binance_spot.clone(), spot_tickers);
    rig.set_route_tickers(rig.binance_perp.clone(), vec![perp_ticker]);
    rig.load_binance(spot_entries, vec![perp_listing]);
    harness.bump_catalog();

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "C00/USDC")
    });

    let tiles = treemap_tile_nodes(&harness);
    assert_eq!(tiles.len(), TILE_LIMIT, "treemap must cap at top 20 tiles");

    let labels: Vec<String> = tiles.iter().filter_map(|n| n.a11y_label.clone()).collect();
    assert!(labels.iter().any(|l| l.starts_with("C00/USDC ")));
    assert!(labels.iter().any(|l| l.starts_with("C01/USDT ")));
    assert!(labels.iter().any(|l| l.starts_with("C19/USDT ")));
    assert!(!labels.iter().any(|l| l.starts_with("C20/")));
    assert!(!labels.iter().any(|l| l.starts_with("C21/")));

    for forbidden in [
        "U/",
        "USDC/",
        "USD1/",
        "USD/",
        "FDUSD/",
        "USDS/",
        "NOQ1/",
        "NOQ2/",
        "NOQ3/",
        "PERPONLY/",
    ] {
        assert!(
            !labels.iter().any(|l| l.starts_with(forbidden)),
            "excluded asset prefix {forbidden} leaked into treemap tiles: {labels:?}"
        );
    }

    let saved = decode_saved_heatmap_config(&harness);
    assert_eq!(saved.venue, Some(VenueId::Binance));

    assert_has_a11y_role(harness.window(), accesskit::Role::ComboBox, "Binance");
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Button,
        "Refresh the volume heat map now",
    );
    assert_has_a11y_role(harness.window(), accesskit::Role::Status, "m");

    assert_no_visible_text_overlap(harness.window());
    assert_not_blank(&harness.readback());
    assert!(harness.pump_until_idle(120).idle);
}

#[test]
fn venue_switcher_dropdown_manual_refresh_and_error_retry_recovery() {
    let rig_slot: Arc<Mutex<Option<Arc<FakeHeatmapRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let mut harness = WidgetTestHarness::for_widget::<VolumeHeatmapWidget>(
        VolumeHeatmapConfig::default(),
        move |_rt, services, _host| {
            let rig = Arc::new(FakeHeatmapRig::new());
            let btc = spot_entry(&rig.binance_spot, "BTC", "USDT", "BTCUSDT");
            let eth = spot_entry(&rig.binance_spot, "ETH", "USDT", "ETHUSDT");
            rig.set_route_tickers(
                rig.binance_spot.clone(),
                vec![
                    make_ticker(btc.key.clone(), "60000", "64000", "150000000"),
                    make_ticker(eth.key.clone(), "3000", "2900", "80000000"),
                ],
            );
            rig.load_binance(vec![btc, eth], Vec::new());

            let sol = spot_entry(&rig.okx_spot, "SOL", "USDT", "SOL-USDT");
            let avax = spot_entry(&rig.okx_spot, "AVAX", "USDC", "AVAX-USDC");
            let doge = spot_entry(&rig.okx_spot, "DOGE", "USDT", "DOGE-USDT");
            let link = spot_entry(&rig.okx_spot, "LINK", "USDT", "LINK-USDT");
            rig.set_route_tickers(
                rig.okx_spot.clone(),
                vec![
                    make_ticker(sol.key.clone(), "140", "154", "95000000"),
                    make_ticker(avax.key.clone(), "35", "32", "45000000"),
                ],
            );
            rig.load_okx(vec![sol, avax, doge, link]);

            register_rig(services, &rig);
            *rig_init.lock() = Some(rig);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "BTC/USDT")
    });
    assert_contains_text(harness.window(), "ETH/USDT");
    assert_not_contains_text(harness.window(), "SOL/USDT");

    harness.click_a11y(accesskit::Role::ComboBox, "Binance");
    assert_has_a11y_role(harness.window(), accesskit::Role::ListBox, "options");
    assert_has_a11y_role(harness.window(), accesskit::Role::ListBoxOption, "OKX");

    harness.click_a11y(accesskit::Role::ListBoxOption, "OKX");
    let saved = decode_saved_heatmap_config(&harness);
    assert_eq!(saved.venue, Some(VenueId::Okx));

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "SOL/USDT")
    });
    assert_contains_text(harness.window(), "AVAX/USDC");
    assert_not_contains_text(harness.window(), "BTC/USDT");
    assert_no_visible_text_overlap(harness.window());

    let rig = rig_slot.lock().clone().expect("rig");
    let okx_sol_key = ListingKey::new(rig.okx_spot.clone(), "SOL/USDT");
    let okx_doge_key = ListingKey::new(rig.okx_spot.clone(), "DOGE/USDT");
    let okx_link_key = ListingKey::new(rig.okx_spot.clone(), "LINK/USDT");

    let count_before_refresh = rig.fetch_count(&rig.okx_spot);
    rig.set_route_tickers(
        rig.okx_spot.clone(),
        vec![
            make_ticker(okx_sol_key.clone(), "140", "160", "110000000"),
            make_ticker(okx_doge_key, "0.15", "0.18", "75000000"),
        ],
    );
    harness.click_a11y(accesskit::Role::Button, "Refresh the volume heat map now");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "DOGE/USDT")
    });
    assert!(rig.fetch_count(&rig.okx_spot) > count_before_refresh);

    rig.set_route_error(rig.okx_spot.clone(), MarketError::ServiceClosed);
    harness.click_a11y(accesskit::Role::Button, "Refresh the volume heat map now");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("Retry"))
    });
    assert_contains_text(harness.window(), "SOL/USDT");
    assert_has_a11y_role(harness.window(), accesskit::Role::Alert, "");
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Retry");

    rig.set_route_tickers(
        rig.okx_spot.clone(),
        vec![
            make_ticker(okx_sol_key, "140", "165", "120000000"),
            make_ticker(okx_link_key, "14", "17", "90000000"),
        ],
    );
    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "LINK/USDT")
    });
    assert_not_contains_text(harness.window(), "Retry");
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(120).idle);
}

#[test]
fn initial_load_timeout_error_and_retry_recovery() {
    let rig_slot: Arc<Mutex<Option<Arc<FakeHeatmapRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let mut harness = WidgetTestHarness::for_widget::<VolumeHeatmapWidget>(
        VolumeHeatmapConfig {
            venue: Some(VenueId::Binance),
        },
        move |_rt, services, _host| {
            let rig = Arc::new(FakeHeatmapRig::new());
            let btc = spot_entry(&rig.binance_spot, "BTC", "USDT", "BTCUSDT");
            rig.set_route_tickers(
                rig.binance_spot.clone(),
                vec![make_ticker(btc.key.clone(), "60000", "63000", "90000000")],
            );
            rig.set_delay_ms(220);
            rig.load_binance(vec![btc], Vec::new());
            register_rig(services, &rig);
            services.insert(Arc::new(HeatmapTiming {
                refresh_interval: Duration::from_secs(600),
                attempt_timeout: Duration::from_millis(60),
            }));
            *rig_init.lock() = Some(rig);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("did not answer"))
    });
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Retry");
    assert_no_visible_text_overlap(harness.window());

    let rig = rig_slot.lock().clone().expect("rig");
    rig.set_delay_ms(0);
    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "BTC/USDT")
    });
    assert_not_contains_text(harness.window(), "did not answer");
    assert!(harness.pump_until_idle(120).idle);
}

#[test]
fn hover_tooltip_shows_all_metrics_changes_pixels_and_hides_on_leave() {
    let mut harness = WidgetTestHarness::for_widget::<VolumeHeatmapWidget>(
        VolumeHeatmapConfig::default(),
        move |_rt, services, _host| {
            let rig = Arc::new(FakeHeatmapRig::new());
            let btc = spot_entry(&rig.binance_spot, "BTC", "USDT", "BTCUSDT");
            let eth = spot_entry(&rig.binance_spot, "ETH", "USDT", "ETHUSDT");
            let sol = spot_entry(&rig.binance_spot, "SOL", "USDC", "SOLUSDC");
            rig.set_route_tickers(
                rig.binance_spot.clone(),
                vec![
                    make_ticker(btc.key.clone(), "60000", "65000", "81250000"),
                    make_ticker(eth.key.clone(), "3000", "2850", "40000000"),
                    make_ticker(sol.key.clone(), "150", "150", "20000000"),
                ],
            );
            rig.load_binance(vec![btc, eth, sol], Vec::new());
            register_rig(services, &rig);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "BTC/USDT")
    });
    assert_contains_text(harness.window(), "ETH/USDT");
    assert_contains_text(harness.window(), "SOL/USDC");
    assert!(harness.pump_until_idle(120).idle);

    let pane_container = harness
        .manager
        .stage()
        .pane_container(&harness.primary_pane)
        .expect("pane container");
    let treemap_group = find_node_by_a11y(harness.window(), accesskit::Role::Group, "treemap")
        .expect("treemap group");
    let body_rect = LogicalRect::new(
        px(treemap_group.x),
        px(treemap_group.y),
        px(treemap_group.width),
        px(treemap_group.height),
    );
    let tiles = treemap_tile_nodes(&harness);
    assert_eq!(tiles.len(), 3);
    for tile in &tiles {
        assert_non_zero_area(harness.window(), tile.id);
        assert_contained_within(harness.window(), tile.id, pane_container, 2.0);
    }

    let before_hover = harness.readback();
    assert_region_non_uniform(&before_hover, body_rect);

    let btc_tile = tiles
        .iter()
        .find(|n| {
            n.a11y_label
                .as_deref()
                .is_some_and(|l| l.starts_with("BTC/USDT"))
        })
        .expect("btc tile");
    harness.hover(
        btc_tile.x + btc_tile.width * 0.5,
        btc_tile.y + btc_tile.height * 0.5,
    );
    harness.pump_frames(2, 16.6);

    assert_has_a11y_role(harness.window(), accesskit::Role::Tooltip, "BTC/USDT");
    assert_contains_text(harness.window(), "BTC/USDT");
    assert_contains_text(harness.window(), "Price");
    assert_contains_text(harness.window(), "65,000");
    assert_contains_text(harness.window(), "24h Change %");
    assert_contains_text(harness.window(), "+8.33%");
    assert_contains_text(harness.window(), "Volume");
    assert_contains_text(harness.window(), "81.3M USDT");
    assert_no_visible_text_overlap(harness.window());

    let during_hover = harness.readback();
    assert_region_changed(&before_hover, &during_hover, body_rect, 0.005);

    let eth_tile = tiles
        .iter()
        .find(|n| {
            n.a11y_label
                .as_deref()
                .is_some_and(|l| l.starts_with("ETH/USDT"))
        })
        .expect("eth tile");
    harness.hover(
        eth_tile.x + eth_tile.width * 0.5,
        eth_tile.y + eth_tile.height * 0.5,
    );
    harness.pump_frames(2, 16.6);

    assert_has_a11y_role(harness.window(), accesskit::Role::Tooltip, "ETH/USDT");
    assert_contains_text(harness.window(), "ETH/USDT");
    assert_contains_text(harness.window(), "2,850");
    assert_contains_text(harness.window(), "-5.00%");
    assert_contains_text(harness.window(), "40M USDT");
    assert_no_visible_text_overlap(harness.window());

    harness
        .headless
        .inject_input(harness.win, InputKind::PointerLeave);
    harness.pump_frames(3, 16.6);

    assert_not_contains_text(harness.window(), "24h Change %");
    assert!(
        find_node_by_a11y(harness.window(), accesskit::Role::Tooltip, "").is_none(),
        "tooltip must disappear after PointerLeave"
    );
    assert!(harness.pump_until_idle(120).idle);
}

#[test]
fn visual_gates_market_color_scheme_locale_resize_and_warm_cache_restore() {
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<VolumeHeatmapWidget>()
        .expect("register volume_heatmap");

    let pane_id = PaneId::generate();
    let encoded = VersionedWidgetConfig::encode(&VolumeHeatmapConfig::default()).expect("encode");
    let ws1_id = WorkspaceId::generate();
    let ws2_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws1_id.clone()),
        entries: vec![
            WorkspaceEntry {
                id: ws1_id.clone(),
                name: SmolStr::new_static("Heatmap"),
                layout: WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: pane_id,
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new_static("kytrix.volume_heatmap"),
                            config: Some(encoded),
                        },
                        follow_group: None,
                    },
                },
            },
            WorkspaceEntry {
                id: ws2_id.clone(),
                name: SmolStr::new_static("Other"),
                layout: WorkspaceLayout::single_empty_pane(),
            },
        ],
        widget_defaults: Default::default(),
    };

    let rig_slot: Arc<Mutex<Option<Arc<FakeHeatmapRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let mut harness = WidgetTestHarness::for_workspace(
        registry,
        doc,
        LogicalSize::new(px(1280.0), px(800.0)),
        HeadlessBackend::Auto,
        move |_rt, services, _host| {
            let rig = Arc::new(FakeHeatmapRig::new());
            let coins = [
                ("BTC", "USDT", "60000", "66000", "200000000"),
                ("ETH", "USDT", "3000", "2700", "140000000"),
                ("SOL", "USDC", "140", "158", "90000000"),
                ("BNB", "USDT", "600", "580", "65000000"),
                ("XRP", "USDT", "0.50", "0.50", "50000000"),
                ("ADA", "USDT", "0.45", "0.49", "35000000"),
                ("AVAX", "USDC", "34", "31", "28000000"),
                ("DOT", "USDT", "7.00", "7.42", "22000000"),
            ];
            let mut entries = Vec::new();
            let mut tickers = Vec::new();
            for (base, quote, open, close, notional) in coins {
                let sym = format!("{base}{quote}");
                let entry = spot_entry(&rig.binance_spot, base, quote, &sym);
                tickers.push(make_ticker(entry.key.clone(), open, close, notional));
                entries.push(entry);
            }
            rig.set_route_tickers(rig.binance_spot.clone(), tickers);
            rig.load_binance(entries, Vec::new());
            register_rig(services, &rig);
            *rig_init.lock() = Some(rig);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "BTC/USDT")
    });
    assert!(harness.pump_until_idle(120).idle);

    let treemap_group = find_node_by_a11y(harness.window(), accesskit::Role::Group, "treemap")
        .expect("treemap group");
    let body_rect = LogicalRect::new(
        px(treemap_group.x),
        px(treemap_group.y),
        px(treemap_group.width),
        px(treemap_group.height),
    );
    let intl_img = harness.readback();
    assert_region_non_uniform(&intl_img, body_rect);

    {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("window");
        harness.host.theme.toggle_market_scheme(reactive);
        harness
            .manager
            .refresh_theme_or_locale(window, reactive, &harness.host);
    }
    harness.pump_frames(2, 16.6);
    let asia_img = harness.readback();
    assert_region_changed(&intl_img, &asia_img, body_rect, 0.20);

    {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("window");
        harness.host.theme.toggle_market_scheme(reactive);
        harness
            .manager
            .refresh_theme_or_locale(window, reactive, &harness.host);
    }
    harness.pump_frames(2, 16.6);

    harness.set_language(Locale::ZhCn);
    harness.pump_frames(2, 16.6);
    assert_has_a11y_role(harness.window(), accesskit::Role::ComboBox, "币安");
    assert_no_visible_text_overlap(harness.window());
    harness.set_language(Locale::En);

    harness.set_time_zone(time::UtcOffset::from_hms(8, 0, 0).expect("utc+8"));
    harness.pump_frames(2, 16.6);
    assert_no_visible_text_overlap(harness.window());
    harness.set_time_zone(time::UtcOffset::UTC);

    harness.run_standard_ui_gates();

    let wide_tiles = treemap_tile_nodes(&harness);
    let wide_btc_w = wide_tiles
        .iter()
        .find(|n| {
            n.a11y_label
                .as_deref()
                .is_some_and(|l| l.starts_with("BTC/USDT"))
        })
        .expect("wide btc")
        .width;

    harness.resize(420.0, 340.0);
    harness.pump_frames(2, 16.6);
    let narrow_pane = harness
        .manager
        .stage()
        .pane_container(&harness.primary_pane)
        .expect("pane container");
    let narrow_tiles = treemap_tile_nodes(&harness);
    assert_eq!(narrow_tiles.len(), 8);
    for tile in &narrow_tiles {
        assert_non_zero_area(harness.window(), tile.id);
        assert_contained_within(harness.window(), tile.id, narrow_pane, 2.0);
    }
    let narrow_btc_w = narrow_tiles
        .iter()
        .find(|n| {
            n.a11y_label
                .as_deref()
                .is_some_and(|l| l.starts_with("BTC/USDT"))
        })
        .expect("narrow btc")
        .width;
    assert!(narrow_btc_w < wide_btc_w);
    assert_no_visible_text_overlap(harness.window());
    assert_not_blank(&harness.readback());

    harness.resize(1280.0, 800.0);
    harness.pump_frames(2, 16.6);
    let restored_wide_w = treemap_tile_nodes(&harness)
        .iter()
        .find(|n| {
            n.a11y_label
                .as_deref()
                .is_some_and(|l| l.starts_with("BTC/USDT"))
        })
        .expect("restored wide btc")
        .width;
    assert!(restored_wide_w > narrow_btc_w);

    let rig = rig_slot.lock().clone().expect("rig");
    {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("window");
        assert!(harness.manager.switch_workspace(
            &ws2_id,
            window,
            reactive,
            &harness.registry,
            &harness.host,
        ));
    }
    harness.pump_frame(16.6);
    assert_not_contains_text(harness.window(), "BTC/USDT");

    let _unblock = rig.block_binance_guard();
    {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("window");
        assert!(harness.manager.switch_workspace(
            &ws1_id,
            window,
            reactive,
            &harness.registry,
            &harness.host,
        ));
    }
    harness.pump_frame(16.6);

    assert_contains_text(harness.window(), "BTC/USDT");
    assert_contains_text(harness.window(), "ETH/USDT");
    assert_contains_text(harness.window(), "SOL/USDC");
    assert_not_contains_text(harness.window(), "Connecting");
    assert_no_visible_text_overlap(harness.window());
    assert_not_blank(&harness.readback());

    drop(_unblock);
    harness.pump_frames(4, 16.6);
    assert!(harness.pump_until_idle(120).idle);
}

#[test]
fn empty_qualifying_tickers_renders_no_data_state_and_settles_idle() {
    let mut harness = WidgetTestHarness::for_widget::<VolumeHeatmapWidget>(
        VolumeHeatmapConfig::default(),
        move |_rt, services, _host| {
            let rig = Arc::new(FakeHeatmapRig::new());
            let usdc = spot_entry(&rig.binance_spot, "USDC", "USDT", "USDCUSDT");
            rig.set_route_tickers(
                rig.binance_spot.clone(),
                vec![make_ticker(usdc.key.clone(), "1", "1", "50000000")],
            );
            rig.load_binance(vec![usdc], Vec::new());
            register_rig(services, &rig);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("No data"))
    });
    assert_no_visible_text_overlap(harness.window());
    assert_not_blank(&harness.readback());
    assert!(harness.pump_until_idle(120).idle);
}

#[test]
fn route_ticker_cap_and_automatic_poll_refresh() {
    let rig_slot: Arc<Mutex<Option<Arc<FakeHeatmapRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let mut harness = WidgetTestHarness::for_widget::<VolumeHeatmapWidget>(
        VolumeHeatmapConfig::default(),
        move |_rt, services, _host| {
            let rig = Arc::new(FakeHeatmapRig::new());
            let btc = spot_entry(&rig.binance_spot, "BTC", "USDT", "BTCUSDT");
            let eth = spot_entry(&rig.binance_spot, "ETH", "USDT", "ETHUSDT");
            let over_cap: Vec<Ticker> = (0..=MAX_TICKERS_PER_ROUTE)
                .map(|i| {
                    let mut item = make_ticker(btc.key.clone(), "100", "110", "50000");
                    item.monotonic_id = Some(i as i64);
                    item
                })
                .collect();
            rig.set_route_tickers(rig.binance_spot.clone(), over_cap);
            rig.load_binance(vec![btc, eth], Vec::new());
            register_rig(services, &rig);
            services.insert(Arc::new(HeatmapTiming {
                refresh_interval: Duration::from_millis(90),
                attempt_timeout: Duration::from_secs(5),
            }));
            *rig_init.lock() = Some(rig);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("10001"))
    });
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Retry");

    let rig = rig_slot.lock().clone().expect("rig");
    let btc_key = ListingKey::new(rig.binance_spot.clone(), "BTC/USDT");
    let eth_key = ListingKey::new(rig.binance_spot.clone(), "ETH/USDT");
    rig.set_route_tickers(
        rig.binance_spot.clone(),
        vec![make_ticker(btc_key.clone(), "60000", "64000", "95000000")],
    );
    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "BTC/USDT")
    });

    rig.set_route_tickers(
        rig.binance_spot.clone(),
        vec![
            make_ticker(btc_key, "60000", "64000", "95000000"),
            make_ticker(eth_key, "3000", "3200", "70000000"),
        ],
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "ETH/USDT")
    });
    assert_no_visible_text_overlap(harness.window());
}
