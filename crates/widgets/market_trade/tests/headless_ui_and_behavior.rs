use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use accesskit::Role;
use data_core::{
    BoxFuture, DataStream, Decimal, StreamCloseReason, StreamProducer, UnixMillis,
    data_stream_channel, parse_decimal,
};
use i18n::Locale;
use market_model::{
    Adjustment, BINANCE_SPOT, Candle, CandleQuery, CapabilityId, CapabilitySet, CatalogReader,
    CatalogSnapshot, ForceOrder, InstrumentKind, InstrumentSelection, ListingInfo, ListingKey,
    ListingStatus, LongShortRatioPoint, MarketDataSource, MarketError, MarketTrade,
    OpenInterestPoint, OrderBookSnapshot, OrderBookUpdate, POLYMARKET_PREDICT,
    PredictionEventDetail, PredictionEventRef, PredictionEventsPage, PredictionEventsQuery,
    PredictionLegRef, PredictionOrderBook, PredictionOrderBookUpdate, PredictionRange,
    PredictionSeries, QuantityKind, ScopeDescriptor, StatsQuery, TakerVolumePoint, Ticker,
    TimeFrame, TradeSide, VenueId, VenueRoute, test_support::FakeMarketHub,
};
use market_trade::{MarketTradeTabConfig, MarketTradeWidget};
use parking_lot::Mutex;
use smol_str::SmolStr;
use time::UtcOffset;
use ui_core::{
    event::Modifiers,
    headless::HeadlessBackend,
    math::{LogicalRect, LogicalSize, px},
};
use ui_kit::theme::{Appearance, MarketColorScheme};
use widget::{
    prelude::*,
    test_support::{
        WidgetTestHarness, assert_contains_text, assert_has_a11y_role,
        assert_no_visible_text_overlap, assert_not_blank, assert_not_contains_text,
        assert_region_changed, assert_region_non_uniform, find_node_by_a11y, find_node_by_text,
    },
};

type TradesFn =
    Box<dyn Fn(ListingKey, usize) -> Result<Vec<MarketTrade>, MarketError> + Send + Sync>;
type SubscribeTradesFn =
    Box<dyn Fn(ListingKey) -> Result<DataStream<MarketTrade>, MarketError> + Send + Sync>;

struct MockTradeHub {
    inner: FakeMarketHub,
    on_trades: Mutex<Option<TradesFn>>,
    on_subscribe_trades: Mutex<Option<SubscribeTradesFn>>,
}

impl MockTradeHub {
    fn new() -> Self {
        Self {
            inner: FakeMarketHub::new(),
            on_trades: Mutex::new(None),
            on_subscribe_trades: Mutex::new(None),
        }
    }

    fn set_catalog(&self, scopes: Vec<ScopeDescriptor>, listings: Vec<ListingInfo>) -> u64 {
        self.inner.set_catalog(scopes, listings)
    }

    fn set_on_trades<F>(&self, f: F)
    where
        F: Fn(ListingKey, usize) -> Result<Vec<MarketTrade>, MarketError> + Send + Sync + 'static,
    {
        *self.on_trades.lock() = Some(Box::new(f));
    }

    fn set_on_subscribe_trades<F>(&self, f: F)
    where
        F: Fn(ListingKey) -> Result<DataStream<MarketTrade>, MarketError> + Send + Sync + 'static,
    {
        *self.on_subscribe_trades.lock() = Some(Box::new(f));
    }
}

impl CatalogReader for MockTradeHub {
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

impl MarketDataSource for MockTradeHub {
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
        self.inner.order_book(listing, depth)
    }

    fn subscribe_order_book(
        &self,
        listing: ListingKey,
        depth: u16,
    ) -> BoxFuture<'_, Result<DataStream<OrderBookUpdate>, MarketError>> {
        self.inner.subscribe_order_book(listing, depth)
    }

    fn trades(
        &self,
        listing: ListingKey,
        limit: usize,
    ) -> BoxFuture<'_, Result<Vec<MarketTrade>, MarketError>> {
        let guard = self.on_trades.lock();
        if let Some(f) = guard.as_ref() {
            let res = f(listing, limit);
            return Box::pin(async move { res });
        }
        drop(guard);
        self.inner.trades(listing, limit)
    }

    fn subscribe_trades(
        &self,
        listing: ListingKey,
    ) -> BoxFuture<'_, Result<DataStream<MarketTrade>, MarketError>> {
        let guard = self.on_subscribe_trades.lock();
        if let Some(f) = guard.as_ref() {
            let res = f(listing);
            return Box::pin(async move { res });
        }
        drop(guard);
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

fn dec(raw: &str) -> Decimal {
    parse_decimal(raw).expect("valid decimal")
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

fn make_spot_listing(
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

fn make_trade(id: u64, price: &str, qty: &str, side: TradeSide, timestamp: i64) -> MarketTrade {
    MarketTrade {
        id,
        timestamp: UnixMillis::new(timestamp).expect("valid timestamp"),
        side,
        price: dec(price),
        quantity: dec(qty),
    }
}

fn register_hub(services: &ServiceMap, hub: &Arc<MockTradeHub>) {
    services.insert::<dyn MarketDataSource>(Arc::clone(hub) as Arc<dyn MarketDataSource>);
    services.insert::<dyn CatalogReader>(Arc::clone(hub) as Arc<dyn CatalogReader>);
}

fn tab_spec(selection: Option<InstrumentSelection>) -> InstrumentTabSpec {
    InstrumentTabSpec {
        id: TabId::generate(),
        selection,
        pinned: true,
        config: VersionedWidgetConfig::encode(&MarketTradeTabConfig).ok(),
    }
}

fn format_test_instrument(selection: &InstrumentSelection) -> SmolStr {
    let sym = selection.listing.symbol.as_str();
    let tail: String = sym.chars().take(6).collect();
    SmolStr::new(format!("BIN:{tail}"))
}

#[test]
fn descriptor_and_config_roundtrip() {
    let desc = MarketTradeWidget::DESCRIPTOR;
    assert_eq!(desc.id.as_str(), "kytrix.market_trade");
    assert_eq!(desc.display_name_key, "widget.names.market_trade");
    assert_eq!(desc.category, WidgetCategory::Market);
    assert_eq!(desc.icon, ui_kit::kit::IconName::Activity);
    assert_eq!(desc.config_schema_version, WidgetConfigSchemaVersion::V1);
    assert_eq!(
        desc.instrument_role,
        InstrumentRole::TabbedFollow(InstrumentCapabilitySpec::new(CapabilityId::MarketTrade))
    );

    let encoded = VersionedWidgetConfig::encode(&MarketTradeTabConfig).expect("encode config");
    assert_eq!(encoded.schema_version, WidgetConfigSchemaVersion::V1);
    let decoded: MarketTradeTabConfig = encoded.decode().expect("decode config");
    assert_eq!(decoded, MarketTradeTabConfig);

    let view_cfg: market_trade::view::MarketTradeConfig = MarketTradeTabConfig;
    assert_eq!(view_cfg, MarketTradeTabConfig);
}

#[test]
fn history_fetch_live_ws_merge_dedup_newest_first_cap_and_wheel_scroll() {
    let route = spot_route();
    let (btc_key, btc_info) = make_spot_listing(&route, "BTC", "USDT", "BTCUSDT", "0.01", "0.001");
    let btc_sel = InstrumentSelection::new(btc_key);

    let live_tx_slot: Arc<Mutex<Option<StreamProducer<MarketTrade>>>> = Arc::new(Mutex::new(None));
    let hub = Arc::new(MockTradeHub::new());
    hub.set_catalog(vec![spot_scope(&route)], vec![btc_info]);

    let sub_tx_slot = Arc::clone(&live_tx_slot);
    hub.set_on_subscribe_trades(move |_listing| {
        let (prod, stream) = data_stream_channel(64);
        let _ = prod.try_push(make_trade(
            200,
            "67999.99",
            "2.500",
            TradeSide::Buy,
            1_700_000_200_000,
        ));
        let _ = prod.try_push(make_trade(
            201,
            "68111.25",
            "1.250",
            TradeSide::Buy,
            1_700_000_201_000,
        ));
        *sub_tx_slot.lock() = Some(prod);
        Ok(stream)
    });

    hub.set_on_trades(move |_listing, limit| {
        assert_eq!(limit, 200);
        let mut history = Vec::with_capacity(200);
        for i in 1..=200_u64 {
            let price = format!("{}.50", 67_000 + i);
            let side = if i % 2 == 0 {
                TradeSide::Buy
            } else {
                TradeSide::Sell
            };
            history.push(make_trade(
                i,
                &price,
                "0.500",
                side,
                1_700_000_000_000 + (i as i64) * 1_000,
            ));
        }
        Ok(history)
    });

    let hub_setup = Arc::clone(&hub);
    let mut harness = WidgetTestHarness::for_tabbed_widget::<MarketTradeWidget>(
        vec![tab_spec(Some(btc_sel))],
        0,
        move |_rt, services, host| {
            register_hub(services, &hub_setup);
            host.set_instrument_formatter(format_test_instrument);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("68111.25"))
    });

    assert_contains_text(harness.window(), "Price (USDT)");
    assert_contains_text(harness.window(), "Amount (BTC)");
    assert_contains_text(harness.window(), "Time");
    assert_contains_text(harness.window(), "68111.25");
    assert_contains_text(harness.window(), "1.250");
    assert_contains_text(harness.window(), "67999.99");
    assert_not_contains_text(harness.window(), "67200.50");

    let top_node = find_node_by_text(harness.window(), "68111.25").expect("newest trade visible");
    let second_node =
        find_node_by_text(harness.window(), "67999.99").expect("deduped trade visible");
    assert!(
        top_node.y < second_node.y,
        "newest trade ({}) must render above older trade ({})",
        top_node.y,
        second_node.y
    );

    assert_has_a11y_role(harness.window(), Role::Grid, "Recent market trades");
    assert_has_a11y_role(harness.window(), Role::Row, "row 0");
    assert_no_visible_text_overlap(harness.window());

    {
        let guard = live_tx_slot.lock();
        let prod = guard.as_ref().expect("subscription producer active");
        let _ = prod.try_push(make_trade(
            202,
            "68250.75",
            "3.333",
            TradeSide::Sell,
            1_700_000_202_500,
        ));
        let _ = prod.try_push(make_trade(
            999,
            "50000.00",
            "9.999",
            TradeSide::Buy,
            1_699_999_000_000,
        ));
    }

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("68250.75"))
    });
    assert_contains_text(harness.window(), "3.333");
    assert_not_contains_text(harness.window(), "50000.00");

    let newest_node = find_node_by_text(harness.window(), "68250.75").expect("live top trade");
    let prev_node = find_node_by_text(harness.window(), "68111.25").expect("previous top trade");
    assert!(newest_node.y < prev_node.y);

    let idle = harness.pump_until_idle(60);
    assert!(idle.idle);

    let grid_node =
        find_node_by_a11y(harness.window(), Role::Grid, "Recent market trades").expect("grid node");
    let grid_rect = LogicalRect::new(
        px(grid_node.x),
        px(grid_node.y),
        px(grid_node.width),
        px(grid_node.height),
    );
    let before_scroll = harness.readback();
    assert_region_non_uniform(&before_scroll, grid_rect);

    harness.wheel_px(
        grid_node.x + grid_node.width * 0.5,
        grid_node.y + grid_node.height * 0.5,
        0.0,
        5200.0,
        Modifiers::empty(),
    );
    harness.pump_frames(3, 16.6);
    assert_not_contains_text(harness.window(), "68250.75");
    assert_contains_text(harness.window(), "67003.50");
    assert_not_contains_text(harness.window(), "67001.50");
    assert_not_contains_text(harness.window(), "67002.50");

    let after_scroll = harness.readback();
    assert_region_changed(&before_scroll, &after_scroll, grid_rect, 0.01);

    harness.wheel_px(
        grid_node.x + grid_node.width * 0.5,
        grid_node.y + grid_node.height * 0.5,
        0.0,
        -6000.0,
        Modifiers::empty(),
    );
    harness.pump_frames(3, 16.6);
    assert_contains_text(harness.window(), "68250.75");

    harness.run_standard_ui_gates();
    let final_idle = harness.pump_until_idle(60);
    assert!(final_idle.idle);
}

#[test]
fn buy_sell_coloring_market_scheme_timezone_and_locale_switching() {
    let route = spot_route();
    let (btc_key, btc_info) = make_spot_listing(&route, "BTC", "USDT", "BTCUSDT", "0.01", "0.001");
    let btc_sel = InstrumentSelection::new(btc_key);

    let live_tx_slot: Arc<Mutex<Option<StreamProducer<MarketTrade>>>> = Arc::new(Mutex::new(None));
    let hub = Arc::new(MockTradeHub::new());
    hub.set_catalog(vec![spot_scope(&route)], vec![btc_info]);

    let sub_tx_slot = Arc::clone(&live_tx_slot);
    hub.set_on_subscribe_trades(move |_listing| {
        let (prod, stream) = data_stream_channel(64);
        *sub_tx_slot.lock() = Some(prod);
        Ok(stream)
    });

    hub.set_on_trades(move |_listing, _limit| {
        Ok(vec![
            make_trade(1, "100.10", "1.000", TradeSide::Buy, 1_700_000_000_456),
            make_trade(2, "99.90", "2.000", TradeSide::Sell, 1_700_000_000_123),
            make_trade(3, "98.50", "0.500", TradeSide::Buy, i64::MAX),
        ])
    });

    let hub_setup = Arc::clone(&hub);
    let mut harness = WidgetTestHarness::for_tabbed_widget::<MarketTradeWidget>(
        vec![tab_spec(Some(btc_sel))],
        0,
        move |_rt, services, host| {
            register_hub(services, &hub_setup);
            host.set_instrument_formatter(format_test_instrument);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("100.10"))
    });

    assert_contains_text(harness.window(), "22:13:20.456");
    assert_contains_text(harness.window(), "22:13:20.123");
    assert_contains_text(harness.window(), "--:--:--.---");

    let intl_theme = harness.host.current_theme(&harness.headless.app.reactive);
    let buy_node = find_node_by_text(harness.window(), "100.10").expect("buy price node");
    let sell_node = find_node_by_text(harness.window(), "99.90").expect("sell price node");
    let buy_color = harness
        .window()
        .texts
        .get(buy_node.id)
        .and_then(|c| c.style_override.as_ref())
        .expect("buy style")
        .color;
    let sell_color = harness
        .window()
        .texts
        .get(sell_node.id)
        .and_then(|c| c.style_override.as_ref())
        .expect("sell style")
        .color;
    assert_eq!(buy_color, intl_theme.palette.market_up);
    assert_eq!(sell_color, intl_theme.palette.market_down);
    assert_ne!(buy_color, sell_color);

    let before_scheme = harness.readback();
    {
        let (window, reactive) = harness
            .headless
            .app
            .window_and_reactive_mut(harness.win)
            .expect("window");
        let mut cfg = harness.host.theme.get_untracked(reactive).config;
        cfg.market_scheme = MarketColorScheme::Asia;
        harness.host.theme.set_config(reactive, cfg);
        harness
            .manager
            .refresh_theme_or_locale(window, reactive, &harness.host);
    }
    harness.pump_frame(16.6);
    let asia_theme = harness.host.current_theme(&harness.headless.app.reactive);
    let buy_asia_node = find_node_by_text(harness.window(), "100.10").expect("buy asia node");
    let sell_asia_node = find_node_by_text(harness.window(), "99.90").expect("sell asia node");
    let buy_asia_color = harness
        .window()
        .texts
        .get(buy_asia_node.id)
        .and_then(|c| c.style_override.as_ref())
        .expect("buy asia style")
        .color;
    let sell_asia_color = harness
        .window()
        .texts
        .get(sell_asia_node.id)
        .and_then(|c| c.style_override.as_ref())
        .expect("sell asia style")
        .color;
    assert_eq!(buy_asia_color, asia_theme.palette.market_up);
    assert_eq!(sell_asia_color, asia_theme.palette.market_down);
    assert_eq!(buy_asia_color, sell_color);
    let after_scheme = harness.readback();
    let buy_rect = LogicalRect::new(
        px((buy_node.x - 4.0).max(0.0)),
        px((buy_node.y - 4.0).max(0.0)),
        px(buy_node.width + 8.0),
        px(buy_node.height + 8.0),
    );
    assert_region_changed(&before_scheme, &after_scheme, buy_rect, 0.05);

    harness.set_appearance(Appearance::Light);
    let light_theme = harness.host.current_theme(&harness.headless.app.reactive);
    let buy_light_node = find_node_by_text(harness.window(), "100.10").expect("buy light node");
    let buy_light_color = harness
        .window()
        .texts
        .get(buy_light_node.id)
        .and_then(|c| c.style_override.as_ref())
        .expect("buy light style")
        .color;
    assert_eq!(buy_light_color, light_theme.palette.market_up);
    harness.set_appearance(Appearance::Dark);

    let utc_plus_8 = UtcOffset::from_hms(8, 0, 0).expect("valid utc+8");
    harness.set_time_zone(utc_plus_8);
    assert_not_contains_text(harness.window(), "22:13:20.456");
    assert_contains_text(harness.window(), "06:13:20.456");
    assert_contains_text(harness.window(), "06:13:20.123");

    harness.set_language(Locale::ZhCn);
    assert_contains_text(harness.window(), "价格（USDT）");
    assert_contains_text(harness.window(), "数量（BTC）");
    assert_contains_text(harness.window(), "时间");
    assert_no_visible_text_overlap(harness.window());

    harness.set_language(Locale::En);
    assert_contains_text(harness.window(), "Price (USDT)");
    assert_contains_text(harness.window(), "Amount (BTC)");
    assert_contains_text(harness.window(), "Time");

    harness.set_reduce_motion(true);
    {
        let guard = live_tx_slot.lock();
        let prod = guard.as_ref().expect("producer active");
        let _ = prod.try_push(make_trade(
            4,
            "101.25",
            "0.750",
            TradeSide::Buy,
            i64::MAX - 1,
        ));
    }
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("101.25"))
    });
    let next = harness.pump_frame(16.6);
    assert!(next.idle, "reduce_motion should settle immediately to idle");
}

#[test]
fn multi_tab_switching_warm_cache_restore_and_follow_group_sync() {
    let route = spot_route();
    let (btc_key, btc_info) = make_spot_listing(&route, "BTC", "USDT", "BTCUSDT", "0.01", "0.001");
    let (eth_key, eth_info) = make_spot_listing(&route, "ETH", "USDT", "ETHUSDT", "0.01", "0.001");
    let btc_sel = InstrumentSelection::new(btc_key.clone());
    let eth_sel = InstrumentSelection::new(eth_key.clone());

    let active_producers: Arc<Mutex<Vec<StreamProducer<MarketTrade>>>> =
        Arc::new(Mutex::new(Vec::new()));
    let stall_btc_refresh = Arc::new(AtomicBool::new(false));
    let hub = Arc::new(MockTradeHub::new());
    hub.set_catalog(vec![spot_scope(&route)], vec![btc_info, eth_info]);

    let producers_for_sub = Arc::clone(&active_producers);
    hub.set_on_subscribe_trades(move |_listing| {
        let (prod, stream) = data_stream_channel(64);
        producers_for_sub.lock().push(prod);
        Ok(stream)
    });

    let btc_for_exec = btc_key;
    let eth_for_exec = eth_key;
    let stall_flag = Arc::clone(&stall_btc_refresh);
    hub.set_on_trades(move |listing, _limit| {
        if listing == btc_for_exec {
            if stall_flag.load(Ordering::Acquire) {
                return Err(MarketError::Timeout);
            }
            Ok(vec![make_trade(
                10,
                "67500.00",
                "1.500",
                TradeSide::Buy,
                1_700_000_010_000,
            )])
        } else if listing == eth_for_exec {
            Ok(vec![make_trade(
                20,
                "3420.50",
                "8.250",
                TradeSide::Sell,
                1_700_000_020_000,
            )])
        } else {
            panic!("unexpected listing: {listing:?}");
        }
    });

    let mut registry = WidgetRegistry::new();
    registry
        .register_tabbed::<MarketTradeWidget>()
        .expect("register widget");

    let tab_btc = tab_spec(Some(btc_sel.clone()));
    let tab_btc_id = tab_btc.id.clone();
    let tab_eth = tab_spec(Some(eth_sel.clone()));
    let tab_eth_id = tab_eth.id.clone();

    let pane_a = PaneId::generate();
    let pane_b = PaneId::generate();
    let ws1_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws1_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws1_id.clone(),
            name: SmolStr::new_static("Desk 1"),
            layout: WorkspaceLayout::Split {
                orientation: SplitOrientation::Horizontal,
                ratio: SplitRatio::HALF,
                head: Box::new(WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: pane_a.clone(),
                        content: PaneContentSpec::TabbedWidget {
                            widget_id: SmolStr::new_static("kytrix.market_trade"),
                            tabs: vec![tab_btc, tab_eth],
                            active_tab: 0,
                        },
                        follow_group: Some(FollowGroup::GROUP_1),
                    },
                }),
                tail: Box::new(WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: pane_b.clone(),
                        content: PaneContentSpec::TabbedWidget {
                            widget_id: SmolStr::new_static("kytrix.market_trade"),
                            tabs: vec![tab_spec(Some(btc_sel))],
                            active_tab: 0,
                        },
                        follow_group: Some(FollowGroup::GROUP_1),
                    },
                }),
            },
        }],
    };

    let hub_setup = Arc::clone(&hub);
    let mut harness = WidgetTestHarness::for_workspace(
        registry,
        doc,
        LogicalSize::new(px(1280.0), px(800.0)),
        HeadlessBackend::CpuReference,
        move |_rt, services, host| {
            register_hub(services, &hub_setup);
            host.set_instrument_formatter(format_test_instrument);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("67500.00"))
    });
    assert_contains_text(harness.window(), "Amount (BTC)");

    let initial_producer_count = active_producers.lock().len();
    assert!(initial_producer_count >= 2);

    {
        let (window, reactive) = harness
            .headless
            .app
            .window_and_reactive_mut(harness.win)
            .expect("window");
        assert!(harness.manager.stage_mut().activate_tab(
            &pane_a,
            &tab_eth_id,
            window,
            reactive,
            &harness.host,
        ));
    }
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("3420.50"))
    });
    assert_contains_text(harness.window(), "Amount (ETH)");

    let pane_b_tabs = harness
        .manager
        .stage()
        .pane_tab_headers(&pane_b, &harness.host)
        .expect("pane b tabs");
    assert!(
        pane_b_tabs
            .iter()
            .any(|t| t.active && t.selection == Some(eth_sel.clone())),
        "pane B in FollowGroup 1 must follow pane A to ETHUSDT"
    );

    stall_btc_refresh.store(true, Ordering::Release);
    {
        let (window, reactive) = harness
            .headless
            .app
            .window_and_reactive_mut(harness.win)
            .expect("window");
        assert!(harness.manager.stage_mut().activate_tab(
            &pane_a,
            &tab_btc_id,
            window,
            reactive,
            &harness.host,
        ));
    }
    harness
        .headless
        .step_window(harness.win, 16.6)
        .expect("frame 1");
    assert_contains_text(harness.window(), "67500.00");
    assert_contains_text(harness.window(), "Amount (BTC)");

    stall_btc_refresh.store(false, Ordering::Release);
    {
        let (window, reactive) = harness
            .headless
            .app
            .window_and_reactive_mut(harness.win)
            .expect("window");
        let _ws2 = harness
            .manager
            .add_workspace(
                SmolStr::new_static("Desk 2"),
                window,
                reactive,
                &harness.registry,
                &harness.host,
            )
            .expect("add workspace");
    }
    harness.pump_until_idle(30);
    assert_eq!(harness.manager.warm_cache().cached_workspace_count(), 1);

    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while active_producers.lock().iter().any(|p| !p.is_closed())
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        active_producers
            .lock()
            .iter()
            .all(StreamProducer::is_closed),
        "all background streams must cancel cleanly on workspace switch"
    );

    stall_btc_refresh.store(true, Ordering::Release);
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
    harness
        .headless
        .step_window(harness.win, 16.6)
        .expect("warm frame 1");
    assert_contains_text(harness.window(), "67500.00");

    let poly_sel = InstrumentSelection::new(ListingKey::new(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "poly-outcome-1",
    ));
    let tabs_before = harness
        .manager
        .stage()
        .pane_tab_headers(&pane_a, &harness.host)
        .expect("tabs before");
    {
        let (window, reactive) = harness
            .headless
            .app
            .window_and_reactive_mut(harness.win)
            .expect("window");
        harness.manager.stage_mut().with_pane_widget(
            &pane_b,
            window,
            reactive,
            &harness.host,
            |_w, ctx| {
                ctx.publish_follow(poly_sel);
            },
        );
    }
    harness.pump_frame(16.6);
    let tabs_after = harness
        .manager
        .stage()
        .pane_tab_headers(&pane_a, &harness.host)
        .expect("tabs after");
    assert_eq!(tabs_before, tabs_after);

    let settled = harness.pump_until_idle(60);
    assert!(settled.idle);
}

#[test]
fn empty_unloaded_no_selection_and_error_retry_recovery() {
    let route = spot_route();
    let (btc_key, btc_info) = make_spot_listing(&route, "BTC", "USDT", "BTCUSDT", "0.01", "0.001");
    let btc_sel = InstrumentSelection::new(btc_key);

    let unloaded_hub = Arc::new(MockTradeHub::new());
    let unloaded_hub_setup = Arc::clone(&unloaded_hub);

    let mut unloaded_harness = WidgetTestHarness::for_tabbed_widget::<MarketTradeWidget>(
        vec![tab_spec(None)],
        0,
        move |_rt, services, host| {
            register_hub(services, &unloaded_hub_setup);
            host.set_instrument_formatter(format_test_instrument);
        },
    );

    assert_contains_text(unloaded_harness.window(), "supported market participant");
    assert_no_visible_text_overlap(unloaded_harness.window());

    unloaded_hub.set_catalog(vec![spot_scope(&route)], vec![btc_info.clone()]);
    unloaded_harness.bump_catalog();
    unloaded_harness.pump_frame(16.6);

    assert_contains_text(
        unloaded_harness.window(),
        "Select an instrument from the picker in the top left",
    );
    unloaded_harness.set_language(Locale::ZhCn);
    assert_contains_text(
        unloaded_harness.window(),
        "请从左上角的标的物选择器中选择标的",
    );
    let idle = unloaded_harness.pump_until_idle(30);
    assert!(idle.idle);

    let fail_mode = Arc::new(AtomicUsize::new(0));
    let live_tx_slot: Arc<Mutex<Option<StreamProducer<MarketTrade>>>> = Arc::new(Mutex::new(None));
    let retry_hub = Arc::new(MockTradeHub::new());
    retry_hub.set_catalog(vec![spot_scope(&route)], vec![btc_info]);

    let sub_tx_slot = Arc::clone(&live_tx_slot);
    retry_hub.set_on_subscribe_trades(move |_listing| {
        let (prod, stream) = data_stream_channel(64);
        *sub_tx_slot.lock() = Some(prod);
        Ok(stream)
    });

    let exec_mode = Arc::clone(&fail_mode);
    retry_hub.set_on_trades(
        move |_listing, _limit| match exec_mode.load(Ordering::Acquire) {
            0 => Err(MarketError::Network {
                reason: SmolStr::new_static("connection reset"),
                retryable: true,
            }),
            1 => Ok(Vec::new()),
            _ => Ok(vec![make_trade(
                55,
                "69000.25",
                "0.420",
                TradeSide::Buy,
                1_700_000_055_000,
            )]),
        },
    );

    let retry_hub_setup = Arc::clone(&retry_hub);
    let mut harness = WidgetTestHarness::for_tabbed_widget::<MarketTradeWidget>(
        vec![tab_spec(Some(btc_sel))],
        0,
        move |_rt, services, host| {
            register_hub(services, &retry_hub_setup);
            host.set_instrument_formatter(format_test_instrument);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("Retry"))
    });
    assert_contains_text(harness.window(), "connection reset");
    assert_has_a11y_role(harness.window(), Role::Button, "Retry");
    assert_not_blank(&harness.readback());

    fail_mode.store(1, Ordering::Release);
    harness.click_text("Retry");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("No data"))
    });
    harness.set_language(Locale::ZhCn);
    assert_contains_text(harness.window(), "暂无数据");
    harness.set_language(Locale::En);

    {
        let guard = live_tx_slot.lock();
        let prod = guard.as_ref().expect("producer");
        let _ = prod.try_push(make_trade(
            56,
            "69123.45",
            "1.111",
            TradeSide::Sell,
            1_700_000_056_000,
        ));
    }
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("69123.45"))
    });
    assert_contains_text(harness.window(), "1.111");

    {
        let prod = live_tx_slot.lock().take().expect("producer");
        prod.close(StreamCloseReason::Disconnected);
    }
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("Retry"))
    });
    assert_contains_text(harness.window(), "69123.45");

    fail_mode.store(2, Ordering::Release);
    harness.click_text("Retry");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("69000.25"))
    });
    assert_not_contains_text(harness.window(), "Retry");
    assert_no_visible_text_overlap(harness.window());

    let final_idle = harness.pump_until_idle(60);
    assert!(final_idle.idle);
}
