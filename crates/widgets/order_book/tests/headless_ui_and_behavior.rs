use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use data_core::{
    BoxFuture, DataStream, Decimal, StreamCloseReason, StreamProducer, UnixMillis,
    data_stream_channel, parse_decimal,
};
use i18n::Locale;
use market_model::{
    Adjustment, BINANCE_SPOT, Candle, CandleQuery, CapabilityId, CapabilitySet, CatalogReader,
    CatalogSnapshot, ForceOrder, InstrumentKind, InstrumentSelection, ListingInfo, ListingKey,
    ListingStatus, LongShortRatioPoint, MarketDataSource, MarketError, MarketTrade,
    OpenInterestPoint, OrderBookLevel, OrderBookSnapshot, OrderBookUpdate, PredictionEventDetail,
    PredictionEventRef, PredictionEventsPage, PredictionEventsQuery, PredictionLegRef,
    PredictionOrderBook, PredictionOrderBookUpdate, PredictionRange, PredictionSeries,
    QuantityKind, ScopeDescriptor, StatsQuery, TakerVolumePoint, Ticker, TimeFrame, VenueId,
    VenueRoute, test_support::FakeMarketHub,
};
use order_book::{
    OrderBookTabConfig, OrderBookWidget,
    book::{ListingPrecision, OrderBookEngine, TickDirection},
    view::OrderBookConfig,
};
use smol_str::SmolStr;
use time::UtcOffset;
use ui_core::{
    event::Modifiers,
    headless::HeadlessBackend,
    math::{LogicalRect, LogicalSize, px},
};
use ui_kit::theme::MarketColorScheme;
use widget::{
    prelude::*,
    test_support::{
        WidgetTestHarness, assert_contains_text, assert_has_a11y_role,
        assert_no_visible_text_overlap, assert_not_blank, assert_not_contains_text,
        assert_region_changed, assert_region_non_uniform, find_node_by_a11y,
    },
};

type FetchBookFn =
    Box<dyn Fn(ListingKey, u16) -> Result<OrderBookSnapshot, MarketError> + Send + Sync>;
type SubscribeBookFn =
    Box<dyn Fn(ListingKey, u16) -> Result<DataStream<OrderBookUpdate>, MarketError> + Send + Sync>;

struct MockOrderBookHub {
    inner: FakeMarketHub,
    on_order_book: Mutex<Option<FetchBookFn>>,
    on_subscribe_order_book: Mutex<Option<SubscribeBookFn>>,
}

impl MockOrderBookHub {
    fn new() -> Self {
        Self {
            inner: FakeMarketHub::new(),
            on_order_book: Mutex::new(None),
            on_subscribe_order_book: Mutex::new(None),
        }
    }

    fn set_catalog(&self, scopes: Vec<ScopeDescriptor>, listings: Vec<ListingInfo>) -> u64 {
        self.inner.set_catalog(scopes, listings)
    }

    fn set_order_book_depth(&self, route: VenueRoute, depth: u16) {
        self.inner
            .state
            .write()
            .order_book_depths
            .insert(route, depth);
    }

    fn set_on_order_book<F>(&self, f: F)
    where
        F: Fn(ListingKey, u16) -> Result<OrderBookSnapshot, MarketError> + Send + Sync + 'static,
    {
        *self.on_order_book.lock().unwrap() = Some(Box::new(f));
    }

    fn set_on_subscribe_order_book<F>(&self, f: F)
    where
        F: Fn(ListingKey, u16) -> Result<DataStream<OrderBookUpdate>, MarketError>
            + Send
            + Sync
            + 'static,
    {
        *self.on_subscribe_order_book.lock().unwrap() = Some(Box::new(f));
    }
}

impl CatalogReader for MockOrderBookHub {
    fn snapshot(&self) -> Arc<CatalogSnapshot> {
        self.inner.snapshot()
    }

    fn subscribe_generation(&self) -> tokio::sync::watch::Receiver<u64> {
        self.inner.subscribe_generation()
    }

    fn supported_timeframes(&self, route: &VenueRoute) -> Result<Vec<TimeFrame>, MarketError> {
        self.inner.supported_timeframes(route)
    }

    fn supported_adjustments(&self, route: &VenueRoute) -> Result<Vec<Adjustment>, MarketError> {
        self.inner.supported_adjustments(route)
    }

    fn order_book_depth(&self, route: &VenueRoute) -> Result<u16, MarketError> {
        self.inner.order_book_depth(route)
    }
}

impl MarketDataSource for MockOrderBookHub {
    fn candles(&self, query: CandleQuery) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
        self.inner.candles(query)
    }

    fn subscribe_candles(
        &self,
        listing: ListingKey,
        timeframe: TimeFrame,
        adjustment: Adjustment,
    ) -> BoxFuture<'_, Result<DataStream<Candle>, MarketError>> {
        self.inner.subscribe_candles(listing, timeframe, adjustment)
    }

    fn order_book(
        &self,
        listing: ListingKey,
        depth: u16,
    ) -> BoxFuture<'_, Result<OrderBookSnapshot, MarketError>> {
        let guard = self.on_order_book.lock().unwrap();
        if let Some(f) = guard.as_ref() {
            let res = f(listing, depth);
            return Box::pin(async move { res });
        }
        drop(guard);
        self.inner.order_book(listing, depth)
    }

    fn subscribe_order_book(
        &self,
        listing: ListingKey,
        depth: u16,
    ) -> BoxFuture<'_, Result<DataStream<OrderBookUpdate>, MarketError>> {
        let guard = self.on_subscribe_order_book.lock().unwrap();
        if let Some(f) = guard.as_ref() {
            let res = f(listing, depth);
            return Box::pin(async move { res });
        }
        drop(guard);
        self.inner.subscribe_order_book(listing, depth)
    }

    fn trades(
        &self,
        listing: ListingKey,
        limit: usize,
    ) -> BoxFuture<'_, Result<Vec<MarketTrade>, MarketError>> {
        self.inner.trades(listing, limit)
    }

    fn subscribe_trades(
        &self,
        listing: ListingKey,
    ) -> BoxFuture<'_, Result<DataStream<MarketTrade>, MarketError>> {
        self.inner.subscribe_trades(listing)
    }

    fn subscribe_force_orders(
        &self,
        route: VenueRoute,
    ) -> BoxFuture<'_, Result<DataStream<ForceOrder>, MarketError>> {
        self.inner.subscribe_force_orders(route)
    }

    fn ticker(&self, listing: ListingKey) -> BoxFuture<'_, Result<Ticker, MarketError>> {
        self.inner.ticker(listing)
    }

    fn all_tickers(&self, route: VenueRoute) -> BoxFuture<'_, Result<Vec<Ticker>, MarketError>> {
        self.inner.all_tickers(route)
    }

    fn subscribe_ticker(
        &self,
        listing: ListingKey,
    ) -> BoxFuture<'_, Result<DataStream<Ticker>, MarketError>> {
        self.inner.subscribe_ticker(listing)
    }

    fn open_interest(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<OpenInterestPoint>, MarketError>> {
        self.inner.open_interest(query)
    }

    fn top_trader_account_ratio(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        self.inner.top_trader_account_ratio(query)
    }

    fn top_trader_position_ratio(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        self.inner.top_trader_position_ratio(query)
    }

    fn long_short_account_ratio(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        self.inner.long_short_account_ratio(query)
    }

    fn taker_volume(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<TakerVolumePoint>, MarketError>> {
        self.inner.taker_volume(query)
    }

    fn prediction_events(
        &self,
        query: PredictionEventsQuery,
    ) -> BoxFuture<'_, Result<PredictionEventsPage, MarketError>> {
        self.inner.prediction_events(query)
    }

    fn prediction_event(
        &self,
        event: PredictionEventRef,
    ) -> BoxFuture<'_, Result<PredictionEventDetail, MarketError>> {
        self.inner.prediction_event(event)
    }

    fn prediction_series(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        range: PredictionRange,
    ) -> BoxFuture<'_, Result<Vec<PredictionSeries>, MarketError>> {
        self.inner.prediction_series(event, legs, range)
    }

    fn subscribe_prediction_series(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionSeries>>, MarketError>> {
        self.inner.subscribe_prediction_series(event, legs)
    }

    fn prediction_order_book(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<PredictionOrderBook, MarketError>> {
        self.inner.prediction_order_book(event, legs, leg)
    }

    fn subscribe_prediction_order_book(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionOrderBookUpdate>>, MarketError>> {
        self.inner.subscribe_prediction_order_book(event, legs, leg)
    }
}

fn dec(text: &str) -> Decimal {
    parse_decimal(text).expect("valid decimal")
}

fn ts(ms: i64) -> UnixMillis {
    UnixMillis::new(ms).expect("valid timestamp")
}

fn levels(pairs: &[(&str, &str)]) -> Vec<OrderBookLevel> {
    pairs
        .iter()
        .map(|(price, quantity)| OrderBookLevel {
            price: dec(price),
            quantity: dec(quantity),
        })
        .collect()
}

fn spot_route() -> VenueRoute {
    VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT)
}

fn spot_scope(route: &VenueRoute) -> ScopeDescriptor {
    ScopeDescriptor {
        route: route.clone(),
        capabilities: CapabilitySet::EMPTY
            .with(CapabilityId::Candlesticks)
            .with(CapabilityId::OrderBook)
            .with(CapabilityId::MarketTrade)
            .with(CapabilityId::Tickers)
            .with(CapabilityId::AllTickers),
        has_catalog: true,
    }
}

fn spot_listing(
    route: &VenueRoute,
    base: &str,
    quote: &str,
    symbol: &str,
    price_tick: &str,
    qty_step: &str,
) -> (ListingKey, ListingInfo) {
    let key = ListingKey::new(route.clone(), symbol);
    let info = ListingInfo {
        key: key.clone(),
        kind: InstrumentKind::Spot,
        status: ListingStatus::Trading,
        base: SmolStr::new(base),
        quote: SmolStr::new(quote),
        display_name: SmolStr::new(format!("{base}/{quote}")),
        native_symbol: SmolStr::new(symbol),
        price_tick: dec(price_tick),
        qty_step: dec(qty_step),
        contract_size: None,
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: spot_scope(route).capabilities,
    };
    (key, info)
}

fn register_hub(services: &ServiceMap, hub: &Arc<MockOrderBookHub>) {
    services.insert::<dyn MarketDataSource>(Arc::clone(hub) as Arc<dyn MarketDataSource>);
    services.insert::<dyn CatalogReader>(Arc::clone(hub) as Arc<dyn CatalogReader>);
}

fn tab_spec(
    selection: Option<InstrumentSelection>,
    config: &OrderBookTabConfig,
) -> InstrumentTabSpec {
    InstrumentTabSpec {
        id: TabId::generate(),
        selection,
        pinned: true,
        config: Some(VersionedWidgetConfig::encode(config).expect("encode config")),
    }
}

fn raw_tab_spec(selection: Option<InstrumentSelection>, payload_json: &str) -> InstrumentTabSpec {
    let config = VersionedWidgetConfig {
        schema_version: WidgetConfigSchemaVersion::V1,
        payload: payload_json.to_owned(),
    };
    InstrumentTabSpec {
        id: TabId::generate(),
        selection,
        pinned: true,
        config: Some(config),
    }
}

fn extract_first_tab_config(doc: &WorkspacesDocument) -> OrderBookTabConfig {
    let entry = doc.entries.first().expect("workspace entry");
    let WorkspaceLayout::Pane { pane } = &entry.layout else {
        panic!("expected single pane layout");
    };
    let PaneContentSpec::TabbedWidget { tabs, .. } = &pane.content else {
        panic!("expected tabbed widget");
    };
    let encoded = tabs[0].config.clone().expect("encoded tab config");
    encoded
        .decode::<OrderBookTabConfig>()
        .expect("decode config")
}

fn make_level(price: &str, qty: &str) -> OrderBookLevel {
    OrderBookLevel {
        price: dec(price),
        quantity: dec(qty),
    }
}

fn click_exact_option(harness: &mut WidgetTestHarness, label: &str) {
    let node = harness
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::ListBoxOption)
                && n.a11y_label.as_deref() == Some(label)
        })
        .unwrap_or_else(|| {
            panic!(
                "no visible ListBoxOption with exact label {label:?}; texts: {:?}",
                harness.visible_texts()
            )
        });
    harness.click(node.x + node.width * 0.5, node.y + node.height * 0.5);
}

#[test]
fn pure_book_engine_grouping_cap_mid_spread_tick_and_imbalance() {
    let route = spot_route();
    let listing = ListingKey::new(route, "BTCUSDT");
    let precision = ListingPrecision {
        price_tick: dec("0.01"),
        quantity_tick: dec("0.001"),
    };

    let mut engine = OrderBookEngine::new();
    let empty = engine.group(precision, 1, 25);
    assert!(empty.is_empty);
    assert_eq!(empty.mid_price, None);
    assert_eq!(empty.spread, None);
    assert_eq!(empty.tick_direction, TickDirection::Flat);
    assert!((empty.bid_ratio - 0.5).abs() < 1e-6);
    assert!((empty.ask_ratio - 0.5).abs() < 1e-6);

    let mut asks = Vec::with_capacity(5_050);
    let mut bids = Vec::with_capacity(5_050);
    for i in 1..=5_050u64 {
        let ask_p = format!("{:.2}", 100.0 + (i as f64) * 0.01);
        let bid_p = format!("{:.3}", 100.0 - (i as f64) * 0.005);
        asks.push(make_level(&ask_p, "1.000"));
        bids.push(make_level(&bid_p, "1.000"));
    }
    let big_snap = OrderBookSnapshot {
        listing: listing.clone(),
        sequence: 1,
        timestamp: ts(1_700_000_000_000),
        bids,
        asks,
    };
    engine.apply_snapshot(&big_snap);
    assert_eq!(engine.raw_ask_count(), 5_000);
    assert_eq!(engine.raw_bid_count(), 5_000);
    assert_eq!(engine.best_ask(), Some(dec("100.01")));
    assert_eq!(engine.best_bid(), Some(dec("99.995")));

    let grouped_snap = OrderBookSnapshot {
        listing: listing.clone(),
        sequence: 10,
        timestamp: ts(1_700_000_001_000),
        asks: vec![
            make_level("100.01", "2.000"),
            make_level("100.45", "3.000"),
            make_level("101.00", "5.000"),
            make_level("101.05", "1.000"),
        ],
        bids: vec![
            make_level("99.95", "4.000"),
            make_level("99.10", "6.000"),
            make_level("99.00", "2.000"),
            make_level("98.80", "3.000"),
        ],
    };
    engine.clear();
    engine.apply_snapshot(&grouped_snap);
    assert_eq!(engine.tick_direction(), TickDirection::Flat);

    let grouped = engine.group(precision, 100, 25);
    assert_eq!(grouped.asks.len(), 2);
    assert_eq!(grouped.asks[0].price, dec("101"));
    assert_eq!(grouped.asks[0].amount, dec("10"));
    assert_eq!(grouped.asks[0].total, dec("10"));
    assert_eq!(grouped.asks[1].price, dec("102"));
    assert_eq!(grouped.asks[1].amount, dec("1"));
    assert_eq!(grouped.asks[1].total, dec("11"));

    assert_eq!(grouped.bids.len(), 2);
    assert_eq!(grouped.bids[0].price, dec("99"));
    assert_eq!(grouped.bids[0].amount, dec("12"));
    assert_eq!(grouped.bids[0].total, dec("12"));
    assert_eq!(grouped.bids[1].price, dec("98"));
    assert_eq!(grouped.bids[1].amount, dec("3"));
    assert_eq!(grouped.bids[1].total, dec("15"));

    assert_eq!(grouped.mid_price, Some(dec("99.98")));
    assert_eq!(grouped.spread, Some(dec("0.06")));
    assert!((grouped.bid_ratio - (15.0 / 26.0)).abs() < 1e-4);
    assert!((grouped.ask_ratio - (11.0 / 26.0)).abs() < 1e-4);

    let up_update = OrderBookUpdate {
        listing: listing.clone(),
        is_snapshot: false,
        first_sequence: 11,
        last_sequence: 11,
        previous_sequence: Some(10),
        timestamp: ts(1_700_000_002_000),
        asks: vec![make_level("100.01", "0")],
        bids: vec![],
    };
    let (_, tick_up) = engine.apply_update(&up_update);
    assert_eq!(tick_up, Some(TickDirection::Up));
    assert_eq!(engine.tick_direction(), TickDirection::Up);

    let down_update = OrderBookUpdate {
        listing,
        is_snapshot: false,
        first_sequence: 12,
        last_sequence: 12,
        previous_sequence: Some(11),
        timestamp: ts(1_700_000_003_000),
        asks: vec![make_level("100.00", "2.000")],
        bids: vec![make_level("99.95", "0")],
    };
    let (_, tick_down) = engine.apply_update(&down_update);
    assert_eq!(tick_down, Some(TickDirection::Down));
    assert_eq!(engine.tick_direction(), TickDirection::Down);

    assert_eq!(
        OrderBookConfig::SCHEMA_VERSION,
        WidgetConfigSchemaVersion::V1
    );
    let mut cfg = OrderBookTabConfig {
        price_multiplier: 3,
        window_size: 42,
    };
    assert!(cfg.normalize(None));
    assert_eq!(cfg, OrderBookTabConfig::default());
    assert!(cfg.normalize(Some(20)));
    assert_eq!(cfg.window_size, 20);
    assert!(!cfg.normalize(Some(20)));
}

#[test]
fn ws_first_snapshot_sync_buffered_retry_live_delta_gap_resync_and_ui_gates() {
    let route = spot_route();
    let (btc_key, btc_info) = spot_listing(&route, "BTC", "USDT", "BTCUSDT", "0.01", "0.001");
    let btc_sel = InstrumentSelection::new(btc_key.clone());

    let order_log: Arc<Mutex<Vec<&'static str>>> = Arc::new(Mutex::new(Vec::new()));
    let fetch_count = Arc::new(AtomicUsize::new(0));
    let ws_producer: Arc<Mutex<Option<StreamProducer<OrderBookUpdate>>>> =
        Arc::new(Mutex::new(None));

    let hub = Arc::new(MockOrderBookHub::new());
    hub.set_catalog(vec![spot_scope(&route)], vec![btc_info]);

    {
        let order_log = Arc::clone(&order_log);
        let ws_producer = Arc::clone(&ws_producer);
        let btc_key = btc_key.clone();
        hub.set_on_subscribe_order_book(move |_listing, _depth| {
            order_log.lock().unwrap().push("subscribe");
            let (prod, stream) = data_stream_channel(64);
            let buffered_delta = OrderBookUpdate {
                listing: btc_key.clone(),
                is_snapshot: false,
                first_sequence: 105,
                last_sequence: 105,
                previous_sequence: Some(104),
                timestamp: ts(1_700_000_000_100),
                asks: levels(&[("50001.20", "4.500")]),
                bids: levels(&[("49999.80", "5.250")]),
            };
            let _ = prod.try_push(buffered_delta);
            *ws_producer.lock().unwrap() = Some(prod);
            Ok(stream)
        });
    }

    {
        let order_log = Arc::clone(&order_log);
        let fetch_count = Arc::clone(&fetch_count);
        let btc_key = btc_key.clone();
        hub.set_on_order_book(move |_listing, _depth| {
            order_log.lock().unwrap().push("fetch");
            let call = fetch_count.fetch_add(1, Ordering::AcqRel) + 1;
            let book = match call {
                1 => OrderBookSnapshot {
                    listing: btc_key.clone(),
                    sequence: 100,
                    timestamp: ts(1_700_000_000_000),
                    asks: levels(&[("50001.00", "1.000")]),
                    bids: levels(&[("49999.00", "1.000")]),
                },
                2 => {
                    let mut ask_pairs = Vec::with_capacity(20);
                    let mut bid_pairs = Vec::with_capacity(20);
                    for i in 0..20 {
                        ask_pairs.push((
                            format!("{:.2}", 50001.00 + (i as f64) * 0.10),
                            format!("{:.3}", 1.0 + (i as f64) * 0.25),
                        ));
                        bid_pairs.push((
                            format!("{:.2}", 49999.50 - (i as f64) * 0.10),
                            format!("{:.3}", 1.5 + (i as f64) * 0.20),
                        ));
                    }
                    let ask_refs: Vec<(&str, &str)> = ask_pairs
                        .iter()
                        .map(|(p, q)| (p.as_str(), q.as_str()))
                        .collect();
                    let bid_refs: Vec<(&str, &str)> = bid_pairs
                        .iter()
                        .map(|(p, q)| (p.as_str(), q.as_str()))
                        .collect();
                    OrderBookSnapshot {
                        listing: btc_key.clone(),
                        sequence: 104,
                        timestamp: ts(1_700_000_000_050),
                        asks: levels(&ask_refs),
                        bids: levels(&bid_refs),
                    }
                }
                _ => OrderBookSnapshot {
                    listing: btc_key.clone(),
                    sequence: 200,
                    timestamp: ts(1_700_000_005_000),
                    asks: levels(&[("52001.00", "2.000"), ("52002.00", "3.000")]),
                    bids: levels(&[("51999.00", "4.000"), ("51998.00", "2.500")]),
                },
            };
            Ok(book)
        });
    }

    let tabs = vec![tab_spec(Some(btc_sel), &OrderBookTabConfig::default())];
    let hub_setup = Arc::clone(&hub);
    let mut harness = WidgetTestHarness::for_tabbed_widget::<OrderBookWidget>(
        tabs,
        0,
        move |_runtime, services, _host| {
            register_hub(services, &hub_setup);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("50001.20"))
    });
    harness.pump_until_idle(60);

    let log = order_log.lock().unwrap().clone();
    assert!(log.len() >= 3);
    assert_eq!(log[0], "subscribe");
    assert_eq!(log[1], "fetch");
    assert_eq!(log[2], "fetch");

    assert_contains_text(harness.window(), "Price (USDT)");
    assert_contains_text(harness.window(), "Amount (BTC)");
    assert_contains_text(harness.window(), "Total (BTC)");
    assert_contains_text(harness.window(), "50001.20");
    assert_contains_text(harness.window(), "49999.80");
    assert_contains_text(harness.window(), "Spread 1.20");
    assert_no_visible_text_overlap(harness.window());

    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Table,
        "Live market depth",
    );
    assert_has_a11y_role(harness.window(), accesskit::Role::List, "Asks");
    assert_has_a11y_role(harness.window(), accesskit::Role::List, "Bids");
    assert_has_a11y_role(harness.window(), accesskit::Role::Status, "Mid price");
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Meter,
        "Order book imbalance",
    );
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::ComboBox,
        "Order book price grouping",
    );
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::ComboBox,
        "Order book visible rows",
    );
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::ColumnHeader,
        "Price (USDT)",
    );

    let pane_container = harness
        .manager
        .stage()
        .pane_container(&harness.primary_pane)
        .expect("pane container");
    let pane_rect = harness.rect_of(pane_container);
    let before_delta_img = harness.readback();
    assert_not_blank(&before_delta_img);
    assert_region_non_uniform(&before_delta_img, pane_rect);

    {
        let guard = ws_producer.lock().unwrap();
        let prod = guard.as_ref().expect("active ws producer");
        let live_delta = OrderBookUpdate {
            listing: btc_key.clone(),
            is_snapshot: false,
            first_sequence: 106,
            last_sequence: 106,
            previous_sequence: Some(105),
            timestamp: ts(1_700_000_001_000),
            asks: levels(&[("50001.00", "0")]),
            bids: levels(&[("50000.40", "150.000")]),
        };
        let _ = prod.try_push(live_delta);
    }

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("50000.40"))
    });
    harness.pump_until_idle(60);

    let after_delta_img = harness.readback();
    assert_region_changed(&before_delta_img, &after_delta_img, pane_rect, 0.001);
    assert_no_visible_text_overlap(harness.window());

    let bids_node =
        find_node_by_a11y(harness.window(), accesskit::Role::List, "Bids").expect("bids list node");
    harness.wheel_px(
        bids_node.x + bids_node.width * 0.5,
        bids_node.y + bids_node.height * 0.5,
        0.0,
        120.0,
        Modifiers::empty(),
    );
    harness.pump_frames(2, 16.6);
    assert_no_visible_text_overlap(harness.window());

    {
        let guard = ws_producer.lock().unwrap();
        let prod = guard.as_ref().expect("active ws producer");
        let gap_delta = OrderBookUpdate {
            listing: btc_key,
            is_snapshot: false,
            first_sequence: 200,
            last_sequence: 200,
            previous_sequence: Some(199),
            timestamp: ts(1_700_000_004_000),
            asks: levels(&[("52001.00", "2.000")]),
            bids: levels(&[("51999.00", "4.000")]),
        };
        let _ = prod.try_push(gap_delta);
    }

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("52001.00"))
    });
    assert!(fetch_count.load(Ordering::Acquire) >= 3);
    assert_contains_text(harness.window(), "51999.00");
    assert_contains_text(harness.window(), "52000.00");
    assert_contains_text(harness.window(), "Spread 2.00");

    harness.set_time_zone(UtcOffset::from_hms(8, 0, 0).expect("valid offset"));
    harness.set_reduce_motion(true);
    harness.run_standard_ui_gates();
    harness.resize(420.0, 340.0);
    harness.pump_frames(2, 16.6);
    assert_no_visible_text_overlap(harness.window());
    harness.resize(1280.0, 800.0);
    harness.pump_until_idle(60);
}

#[test]
fn price_multiplier_and_window_select_ui_grouping_and_config_persistence() {
    let route = spot_route();
    let (btc_key, btc_info) = spot_listing(&route, "BTC", "USDT", "BTCUSDT", "0.01", "0.001");
    let btc_sel = InstrumentSelection::new(btc_key.clone());

    let hub = Arc::new(MockOrderBookHub::new());
    hub.set_catalog(vec![spot_scope(&route)], vec![btc_info]);
    let ws_hold: Arc<Mutex<Vec<StreamProducer<OrderBookUpdate>>>> =
        Arc::new(Mutex::new(Vec::new()));
    {
        let hold = Arc::clone(&ws_hold);
        hub.set_on_subscribe_order_book(move |_listing, _depth| {
            let (prod, stream) = data_stream_channel(64);
            hold.lock().unwrap().push(prod);
            Ok(stream)
        });
    }
    {
        hub.set_on_order_book(move |_listing, _depth| {
            Ok(OrderBookSnapshot {
                listing: btc_key.clone(),
                sequence: 50,
                timestamp: ts(1_700_000_000_000),
                asks: levels(&[
                    ("100.01", "2.000"),
                    ("100.45", "3.000"),
                    ("101.05", "1.000"),
                ]),
                bids: levels(&[("99.95", "4.000"), ("99.10", "6.000"), ("98.80", "3.000")]),
            })
        });
    }

    let invalid_tab = raw_tab_spec(Some(btc_sel), r#"{"price_multiplier":7,"window_size":999}"#);
    let hub_setup = Arc::clone(&hub);
    let mut harness = WidgetTestHarness::for_tabbed_widget::<OrderBookWidget>(
        vec![invalid_tab],
        0,
        move |_runtime, services, _host| {
            register_hub(services, &hub_setup);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("100.01"))
    });
    harness.pump_until_idle(60);

    let normalized_doc = harness
        .spy
        .last_saved_document()
        .expect("invalid config on load should mark config_dirty");
    let normalized_cfg = extract_first_tab_config(&normalized_doc);
    assert_eq!(normalized_cfg.price_multiplier, 1);
    assert_eq!(normalized_cfg.window_size, 25);

    assert_contains_text(harness.window(), "100.01");
    assert_contains_text(harness.window(), "100.45");
    assert_contains_text(harness.window(), "99.95");
    assert_contains_text(harness.window(), "99.10");

    harness.click_a11y(accesskit::Role::ComboBox, "Order book price grouping");
    harness.pump_frames(2, 16.6);
    assert_has_a11y_role(harness.window(), accesskit::Role::ListBox, "options");
    assert_no_visible_text_overlap(harness.window());

    click_exact_option(&mut harness, "1");
    harness.pump_frames(3, 16.6);

    assert_contains_text(harness.window(), "101");
    assert_contains_text(harness.window(), "5.000");
    assert_contains_text(harness.window(), "102");
    assert_contains_text(harness.window(), "99");
    assert_contains_text(harness.window(), "10.000");
    assert_contains_text(harness.window(), "98");
    assert_contains_text(harness.window(), "99.98");
    assert_contains_text(harness.window(), "Spread 0.06");
    assert_not_contains_text(harness.window(), "100.01");
    assert_not_contains_text(harness.window(), "99.95");

    let saved_after_mult = harness
        .spy
        .last_saved_document()
        .expect("saved doc after multiplier select");
    let cfg_after_mult = extract_first_tab_config(&saved_after_mult);
    assert_eq!(cfg_after_mult.price_multiplier, 100);

    harness.click_a11y(accesskit::Role::ComboBox, "Order book visible rows");
    harness.pump_frames(2, 16.6);
    click_exact_option(&mut harness, "50 rows");
    harness.pump_frames(3, 16.6);

    let saved_after_window = harness
        .spy
        .last_saved_document()
        .expect("saved doc after window select");
    let cfg_after_window = extract_first_tab_config(&saved_after_window);
    assert_eq!(cfg_after_window.price_multiplier, 100);
    assert_eq!(cfg_after_window.window_size, 50);

    assert_no_visible_text_overlap(harness.window());
    harness.pump_until_idle(60);
}

#[test]
fn shallow_depth_route_adapts_window_options_and_persists() {
    let route = spot_route();
    let (btc_key, btc_info) = spot_listing(&route, "BTC", "USDT", "BTCUSDT", "0.1", "0.01");
    let btc_sel = InstrumentSelection::new(btc_key.clone());

    let hub = Arc::new(MockOrderBookHub::new());
    hub.set_catalog(vec![spot_scope(&route)], vec![btc_info]);
    hub.set_order_book_depth(route, 20);

    let ws_hold: Arc<Mutex<Vec<StreamProducer<OrderBookUpdate>>>> =
        Arc::new(Mutex::new(Vec::new()));
    {
        let hold = Arc::clone(&ws_hold);
        hub.set_on_subscribe_order_book(move |_listing, _depth| {
            let (prod, stream) = data_stream_channel(64);
            hold.lock().unwrap().push(prod);
            Ok(stream)
        });
    }
    {
        hub.set_on_order_book(move |_listing, _depth| {
            let mut ask_pairs = Vec::with_capacity(10);
            let mut bid_pairs = Vec::with_capacity(10);
            for i in 0..10 {
                ask_pairs.push((
                    format!("{:.1}", 200.1 + (i as f64) * 0.1),
                    "1.00".to_owned(),
                ));
                bid_pairs.push((
                    format!("{:.1}", 199.9 - (i as f64) * 0.1),
                    "1.00".to_owned(),
                ));
            }
            let ask_refs: Vec<(&str, &str)> = ask_pairs
                .iter()
                .map(|(p, q)| (p.as_str(), q.as_str()))
                .collect();
            let bid_refs: Vec<(&str, &str)> = bid_pairs
                .iter()
                .map(|(p, q)| (p.as_str(), q.as_str()))
                .collect();
            Ok(OrderBookSnapshot {
                listing: btc_key.clone(),
                sequence: 1,
                timestamp: ts(1_700_000_000_000),
                asks: levels(&ask_refs),
                bids: levels(&bid_refs),
            })
        });
    }

    let tabs = vec![tab_spec(Some(btc_sel), &OrderBookTabConfig::default())];
    let hub_setup = Arc::clone(&hub);
    let mut harness = WidgetTestHarness::for_tabbed_widget::<OrderBookWidget>(
        tabs,
        0,
        move |_runtime, services, _host| {
            register_hub(services, &hub_setup);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("200.1"))
    });
    harness.pump_until_idle(60);

    let normalized_doc = harness
        .spy
        .last_saved_document()
        .expect("shallow depth should normalize window_size and mark config_dirty");
    assert_eq!(extract_first_tab_config(&normalized_doc).window_size, 20);
    assert_contains_text(harness.window(), "20 rows");

    harness.click_a11y(accesskit::Role::ComboBox, "Order book visible rows");
    harness.pump_frames(2, 16.6);
    assert_contains_text(harness.window(), "5 rows");
    assert_contains_text(harness.window(), "10 rows");
    assert_contains_text(harness.window(), "20 rows");
    assert_not_contains_text(harness.window(), "25 rows");
    assert_not_contains_text(harness.window(), "50 rows");
    assert_not_contains_text(harness.window(), "100 rows");

    click_exact_option(&mut harness, "5 rows");
    harness.pump_frames(3, 16.6);

    let saved = harness
        .spy
        .last_saved_document()
        .expect("saved shallow window");
    assert_eq!(extract_first_tab_config(&saved).window_size, 5);
    assert_contains_text(harness.window(), "200.5");
    assert_not_contains_text(harness.window(), "200.6");
    assert_no_visible_text_overlap(harness.window());
    harness.pump_until_idle(60);
}

#[test]
fn multi_tab_warm_cache_workspace_restore_and_follow_group_sync() {
    let route = spot_route();
    let (btc_key, btc_info) = spot_listing(&route, "BTC", "USDT", "BTCUSDT", "0.01", "0.001");
    let (eth_key, eth_info) = spot_listing(&route, "ETH", "USDT", "ETHUSDT", "0.01", "0.01");
    let btc_sel = InstrumentSelection::new(btc_key.clone());
    let eth_sel = InstrumentSelection::new(eth_key.clone());

    let block_btc = Arc::new(AtomicBool::new(false));
    let hub = Arc::new(MockOrderBookHub::new());
    hub.set_catalog(vec![spot_scope(&route)], vec![btc_info, eth_info]);
    let ws_hold: Arc<Mutex<Vec<StreamProducer<OrderBookUpdate>>>> =
        Arc::new(Mutex::new(Vec::new()));

    {
        let hold = Arc::clone(&ws_hold);
        hub.set_on_subscribe_order_book(move |_listing, _depth| {
            let (prod, stream) = data_stream_channel(64);
            hold.lock().unwrap().push(prod);
            Ok(stream)
        });
    }
    {
        let block_btc = Arc::clone(&block_btc);
        hub.set_on_order_book(move |listing, _depth| {
            if listing == btc_key {
                if block_btc.load(Ordering::Acquire) {
                    return Err(MarketError::InvalidRequest {
                        reason: SmolStr::new_static("gated"),
                    });
                }
                Ok(OrderBookSnapshot {
                    listing: btc_key.clone(),
                    sequence: 10,
                    timestamp: ts(1_700_000_000_000),
                    asks: levels(&[("61001.00", "2.000")]),
                    bids: levels(&[("60999.00", "3.000")]),
                })
            } else if listing == eth_key {
                Ok(OrderBookSnapshot {
                    listing: eth_key.clone(),
                    sequence: 20,
                    timestamp: ts(1_700_000_000_000),
                    asks: levels(&[("3201.00", "10.00")]),
                    bids: levels(&[("3199.00", "12.00")]),
                })
            } else {
                panic!("unexpected listing");
            }
        });
    }

    let btc_tab_id = TabId::generate();
    let eth_tab_id = TabId::generate();
    let initial_tabs = vec![
        InstrumentTabSpec {
            id: btc_tab_id.clone(),
            selection: Some(btc_sel),
            pinned: true,
            config: Some(VersionedWidgetConfig::encode(&OrderBookTabConfig::default()).unwrap()),
        },
        InstrumentTabSpec {
            id: eth_tab_id.clone(),
            selection: Some(eth_sel.clone()),
            pinned: true,
            config: Some(VersionedWidgetConfig::encode(&OrderBookTabConfig::default()).unwrap()),
        },
    ];

    let mut registry = WidgetRegistry::new();
    registry
        .register_tabbed::<OrderBookWidget>()
        .expect("register order_book");
    let primary_pane_id = PaneId::generate();
    let ws1_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws1_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws1_id.clone(),
            name: SmolStr::new_static("Primary"),
            layout: WorkspaceLayout::Pane {
                pane: PaneSpec {
                    id: primary_pane_id.clone(),
                    content: PaneContentSpec::TabbedWidget {
                        widget_id: SmolStr::new_static("kytrix.order_book"),
                        tabs: initial_tabs,
                        active_tab: 0,
                    },
                    follow_group: Some(FollowGroup::GROUP_1),
                },
            },
        }],
    };

    let hub_setup = Arc::clone(&hub);
    let mut harness = WidgetTestHarness::for_workspace(
        registry,
        doc,
        LogicalSize::new(px(1280.0), px(800.0)),
        HeadlessBackend::CpuReference,
        move |_runtime, services, _host| {
            register_hub(services, &hub_setup);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("61001.00"))
    });
    harness.pump_until_idle(60);

    let second_pane_id = {
        let (window, reactive) = harness
            .headless
            .app
            .window_and_reactive_mut(harness.win)
            .expect("window");
        let mut env = StageEnv::new(window, reactive, &harness.registry, &harness.host);
        let new_pane = harness
            .manager
            .split_pane(
                &primary_pane_id,
                SplitOrientation::Horizontal,
                SplitPlacement::After,
                &mut env,
            )
            .expect("split pane");
        assert!(harness.manager.set_pane_widget(
            &new_pane,
            &WidgetId::new_static("kytrix.order_book"),
            env.window,
            env.reactive,
            env.registry,
            env.host,
        ));
        assert!(harness.manager.stage_mut().set_pane_follow_group(
            &new_pane,
            Some(FollowGroup::GROUP_1),
            env.window,
            env.reactive,
            env.host,
        ));
        new_pane
    };
    harness.pump_frames(3, 16.6);

    {
        let (window, reactive) = harness
            .headless
            .app
            .window_and_reactive_mut(harness.win)
            .expect("window");
        assert!(harness.manager.stage_mut().activate_tab(
            &primary_pane_id,
            &eth_tab_id,
            window,
            reactive,
            &harness.host,
        ));
    }

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts()
            .iter()
            .filter(|t| t.contains("3201.00"))
            .count()
            >= 2
    });
    let follower_headers = harness
        .manager
        .stage()
        .pane_tab_headers(&second_pane_id, &harness.host)
        .expect("follower tabs");
    assert!(
        follower_headers
            .iter()
            .any(|t| t.active && t.selection.as_ref() == Some(&eth_sel))
    );

    block_btc.store(true, Ordering::Release);
    {
        let (window, reactive) = harness
            .headless
            .app
            .window_and_reactive_mut(harness.win)
            .expect("window");
        assert!(harness.manager.stage_mut().activate_tab(
            &primary_pane_id,
            &btc_tab_id,
            window,
            reactive,
            &harness.host,
        ));
    }
    harness.pump_frame(16.6);
    assert_contains_text(harness.window(), "61001.00");
    assert_contains_text(harness.window(), "60999.00");

    let ws2_id = {
        let (window, reactive) = harness
            .headless
            .app
            .window_and_reactive_mut(harness.win)
            .expect("window");
        harness
            .manager
            .add_workspace(
                "Secondary",
                window,
                reactive,
                &harness.registry,
                &harness.host,
            )
            .expect("add workspace")
    };
    harness.pump_frame(16.6);
    assert_not_contains_text(harness.window(), "61001.00");

    {
        let (window, reactive) = harness
            .headless
            .app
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
    let _ = ws2_id;
    harness.pump_frame(16.6);
    assert_contains_text(harness.window(), "61001.00");
    assert_contains_text(harness.window(), "60999.00");

    block_btc.store(false, Ordering::Release);
    harness.pump_until_idle(60);
    assert_no_visible_text_overlap(harness.window());
}

#[test]
fn error_retry_empty_waiting_and_unloaded_market_recovery() {
    let route = spot_route();
    let (btc_key, btc_info) = spot_listing(&route, "BTC", "USDT", "BTCUSDT", "0.01", "0.001");
    let btc_sel = InstrumentSelection::new(btc_key.clone());

    let empty_harness_tabs = vec![tab_spec(None, &OrderBookTabConfig::default())];
    let mut waiting_harness = WidgetTestHarness::for_tabbed_widget::<OrderBookWidget>(
        empty_harness_tabs,
        0,
        |_runtime, _services, _host| {},
    );
    waiting_harness.pump_frames(2, 16.6);
    assert_contains_text(waiting_harness.window(), "Select instrument");
    assert_not_contains_text(waiting_harness.window(), "<p");
    waiting_harness.set_language(Locale::ZhCn);
    assert_contains_text(waiting_harness.window(), "选择标的");
    waiting_harness.set_language(Locale::En);
    assert_no_visible_text_overlap(waiting_harness.window());
    waiting_harness.pump_until_idle(30);

    let fail_first = Arc::new(AtomicBool::new(true));
    let return_empty = Arc::new(AtomicBool::new(false));
    let ws_producer: Arc<Mutex<Option<StreamProducer<OrderBookUpdate>>>> =
        Arc::new(Mutex::new(None));
    let hub = Arc::new(MockOrderBookHub::new());

    {
        let ws_producer = Arc::clone(&ws_producer);
        hub.set_on_subscribe_order_book(move |_listing, _depth| {
            let (prod, stream) = data_stream_channel(64);
            *ws_producer.lock().unwrap() = Some(prod);
            Ok(stream)
        });
    }
    {
        let fail_first = Arc::clone(&fail_first);
        let return_empty = Arc::clone(&return_empty);
        let btc_key = btc_key.clone();
        hub.set_on_order_book(move |_listing, _depth| {
            if fail_first.swap(false, Ordering::AcqRel) {
                return Err(MarketError::RateLimited);
            }
            if return_empty.load(Ordering::Acquire) {
                return Ok(OrderBookSnapshot {
                    listing: btc_key.clone(),
                    sequence: 1,
                    timestamp: ts(1_700_000_000_000),
                    asks: Vec::new(),
                    bids: Vec::new(),
                });
            }
            Ok(OrderBookSnapshot {
                listing: btc_key.clone(),
                sequence: 1,
                timestamp: ts(1_700_000_000_000),
                asks: levels(&[("41001.00", "2.000")]),
                bids: levels(&[("40999.00", "3.000")]),
            })
        });
    }

    let hub_setup = Arc::clone(&hub);
    let mut harness = WidgetTestHarness::for_tabbed_widget::<OrderBookWidget>(
        vec![tab_spec(Some(btc_sel), &OrderBookTabConfig::default())],
        0,
        move |_runtime, services, _host| {
            register_hub(services, &hub_setup);
        },
    );

    harness.pump_frames(2, 16.6);
    assert_contains_text(harness.window(), "Market participant");
    assert_no_visible_text_overlap(harness.window());
    harness.pump_until_idle(30);

    hub.set_catalog(vec![spot_scope(&route)], vec![btc_info]);
    harness.bump_catalog();

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("Retry"))
    });
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Retry");
    harness.pump_until_idle(30);

    return_empty.store(true, Ordering::Release);
    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("No data"))
    });
    assert_no_visible_text_overlap(harness.window());
    harness.pump_until_idle(30);

    {
        let guard = ws_producer.lock().unwrap();
        let prod = guard.as_ref().expect("ws producer after empty sync");
        let _ = prod.try_push(OrderBookUpdate {
            listing: btc_key,
            is_snapshot: false,
            first_sequence: 2,
            last_sequence: 2,
            previous_sequence: Some(1),
            timestamp: ts(1_700_000_001_000),
            asks: levels(&[("41001.00", "2.000")]),
            bids: levels(&[("40999.00", "3.000")]),
        });
    }

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("41001.00"))
    });
    assert_contains_text(harness.window(), "40999.00");
    harness.pump_until_idle(60);

    return_empty.store(false, Ordering::Release);
    {
        let prod = ws_producer
            .lock()
            .unwrap()
            .take()
            .expect("ws producer active");
        prod.close(StreamCloseReason::Disconnected);
    }
    harness.pump_until(Duration::from_secs(3), |h| {
        find_node_by_a11y(h.window(), accesskit::Role::Alert, "disconnected").is_some()
            || h.visible_texts().iter().any(|t| t.contains("Retry"))
    });
    assert_contains_text(harness.window(), "41001.00");

    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("41001.00"))
            && !h.visible_texts().iter().any(|t| t.contains("Retry"))
    });

    let intl = harness.readback();
    harness.set_market_scheme(MarketColorScheme::Asia);
    let asia = harness.readback();
    let full = LogicalRect::new(
        px(0.0),
        px(0.0),
        px(intl.width as f32),
        px(intl.height as f32),
    );
    assert_region_changed(&intl, &asia, full, 0.01);
    harness.set_market_scheme(MarketColorScheme::International);
    assert_no_visible_text_overlap(harness.window());
    harness.pump_until_idle(60);
}
