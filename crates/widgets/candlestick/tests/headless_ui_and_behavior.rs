use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use candlestick::{
    CandlestickIndicatorConfig, CandlestickTabConfig, CandlestickWidget, IndicatorLineConfig,
    PERIOD_MAX, PERIOD_MIN, view::CandlestickConfig,
};
use data_core::{
    BoxFuture, DataStream, Decimal, StreamProducer, UnixMillis, data_stream_channel,
    format_decimal_places, parse_decimal,
};
use i18n::Locale;
use market_model::{
    Adjustment, BINANCE_SPOT, BINANCE_USD_M_PERP, Candle, CandleQuery, CapabilityId, CapabilitySet,
    CatalogReader, CatalogSnapshot, ForceOrder, InstrumentKind, InstrumentSelection, ListingInfo,
    ListingKey, ListingStatus, LongShortRatioPoint, MarketDataSource, MarketError, MarketTrade,
    OpenInterestPoint, OrderBookSnapshot, OrderBookUpdate, PredictionEventDetail,
    PredictionEventRef, PredictionEventsPage, PredictionEventsQuery, PredictionLegRef,
    PredictionOrderBook, PredictionOrderBookUpdate, PredictionRange, PredictionSeries,
    QuantityKind, ScopeDescriptor, StatsQuery, TakerVolumePoint, Ticker, TimeFrame, VenueId,
    VenueRoute, test_support::FakeMarketHub,
};
use smol_str::SmolStr;
use time::UtcOffset;
use ui::{
    event::Modifiers,
    headless::HeadlessBackend,
    math::{LogicalRect, LogicalSize, px},
};
use widget::{
    prelude::*,
    test_support::{
        WidgetTestHarness,
        assertions::{
            assert_contains_text, assert_has_a11y_role, assert_no_visible_text_overlap,
            assert_non_zero_area, assert_not_blank, assert_not_contains_text,
            assert_region_changed, assert_region_non_uniform, find_node_by_a11y,
        },
    },
};

type CandlesFn = Box<dyn Fn(CandleQuery) -> Result<Vec<Candle>, MarketError> + Send + Sync>;
type SubscribeCandlesFn = Box<
    dyn Fn(ListingKey, TimeFrame, Adjustment) -> Result<DataStream<Candle>, MarketError>
        + Send
        + Sync,
>;

struct MockCandlestickHub {
    inner: FakeMarketHub,
    on_candles: Mutex<Option<CandlesFn>>,
    on_subscribe_candles: Mutex<Option<SubscribeCandlesFn>>,
}

impl MockCandlestickHub {
    fn new() -> Self {
        Self {
            inner: FakeMarketHub::new(),
            on_candles: Mutex::new(None),
            on_subscribe_candles: Mutex::new(None),
        }
    }

    fn set_catalog(&self, scopes: Vec<ScopeDescriptor>, listings: Vec<ListingInfo>) -> u64 {
        self.inner.set_catalog(scopes, listings)
    }

    fn set_timeframes(&self, route: VenueRoute, timeframes: Vec<TimeFrame>) {
        self.inner
            .state
            .write()
            .timeframes
            .insert(route, timeframes);
    }

    fn set_adjustments(&self, route: VenueRoute, adjustments: Vec<Adjustment>) {
        self.inner
            .state
            .write()
            .adjustments
            .insert(route, adjustments);
    }

    fn set_on_candles<F>(&self, f: F)
    where
        F: Fn(CandleQuery) -> Result<Vec<Candle>, MarketError> + Send + Sync + 'static,
    {
        *self.on_candles.lock().expect("lock") = Some(Box::new(f));
    }

    fn set_on_subscribe_candles<F>(&self, f: F)
    where
        F: Fn(ListingKey, TimeFrame, Adjustment) -> Result<DataStream<Candle>, MarketError>
            + Send
            + Sync
            + 'static,
    {
        *self.on_subscribe_candles.lock().expect("lock") = Some(Box::new(f));
    }
}

impl CatalogReader for MockCandlestickHub {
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

impl MarketDataSource for MockCandlestickHub {
    fn candles(&self, query: CandleQuery) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
        let guard = self.on_candles.lock().expect("lock");
        if let Some(f) = guard.as_ref() {
            let res = f(query);
            return Box::pin(async move { res });
        }
        drop(guard);
        self.inner.candles(query)
    }

    fn subscribe_candles(
        &self,
        listing: ListingKey,
        timeframe: TimeFrame,
        adjustment: Adjustment,
    ) -> BoxFuture<'_, Result<DataStream<Candle>, MarketError>> {
        let guard = self.on_subscribe_candles.lock().expect("lock");
        if let Some(f) = guard.as_ref() {
            let res = f(listing, timeframe, adjustment);
            return Box::pin(async move { res });
        }
        drop(guard);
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

fn dec(raw: &str) -> Decimal {
    parse_decimal(raw).expect("valid decimal")
}

fn perp_route() -> VenueRoute {
    VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP)
}

fn spot_route() -> VenueRoute {
    VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT)
}

fn candle_caps() -> CapabilitySet {
    CapabilitySet::EMPTY
        .with(CapabilityId::Candlesticks)
        .with(CapabilityId::OrderBook)
        .with(CapabilityId::MarketTrade)
        .with(CapabilityId::Tickers)
        .with(CapabilityId::AllTickers)
}

fn scope_for(route: &VenueRoute) -> ScopeDescriptor {
    ScopeDescriptor {
        route: route.clone(),
        capabilities: candle_caps(),
        has_catalog: true,
    }
}

fn make_perp_listing(symbol: &str, base_code: &str) -> (VenueRoute, ListingKey, ListingInfo) {
    let route = perp_route();
    let key = ListingKey::new(route.clone(), symbol);
    let info = ListingInfo {
        key: key.clone(),
        kind: InstrumentKind::Perpetual,
        status: ListingStatus::Trading,
        base: SmolStr::new(base_code),
        quote: SmolStr::new_static("USDT"),
        display_name: SmolStr::new(format!("{base_code}/USDT PERP")),
        native_symbol: SmolStr::new(symbol),
        price_tick: dec("0.01"),
        qty_step: dec("0.001"),
        contract_size: Some(Decimal::ONE),
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: candle_caps(),
    };
    (route, key, info)
}

fn make_spot_listing(symbol: &str, base_code: &str) -> (VenueRoute, ListingKey, ListingInfo) {
    let route = spot_route();
    let key = ListingKey::new(route.clone(), symbol);
    let info = ListingInfo {
        key: key.clone(),
        kind: InstrumentKind::Spot,
        status: ListingStatus::Trading,
        base: SmolStr::new(base_code),
        quote: SmolStr::new_static("USDT"),
        display_name: SmolStr::new(format!("{base_code}/USDT")),
        native_symbol: SmolStr::new(symbol),
        price_tick: dec("0.01"),
        qty_step: dec("0.001"),
        contract_size: None,
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: candle_caps(),
    };
    (route, key, info)
}

fn register_hub(services: &ServiceMap, hub: &Arc<MockCandlestickHub>) {
    services.insert::<dyn MarketDataSource>(Arc::clone(hub) as Arc<dyn MarketDataSource>);
    services.insert::<dyn CatalogReader>(Arc::clone(hub) as Arc<dyn CatalogReader>);
}

fn make_candle(timestamp: i64, open: f64, high: f64, low: f64, close: f64, volume: f64) -> Candle {
    Candle {
        open_time: UnixMillis::new(timestamp).expect("valid timestamp"),
        open: dec(&format!("{open:.2}")),
        high: dec(&format!("{high:.2}")),
        low: dec(&format!("{low:.2}")),
        close: dec(&format!("{close:.2}")),
        volume: dec(&format!("{volume:.2}")),
        quote_volume: Decimal::ZERO,
        is_closed: true,
    }
}

fn generate_candle_series(
    start_ts: i64,
    step_ms: i64,
    count: usize,
    base_price: f64,
) -> Vec<Candle> {
    let mut out = Vec::with_capacity(count);
    let mut prev_close = base_price;
    for i in 0..count {
        let wave = ((i as f64) * 0.45).sin() * 120.0 + ((i as f64) * 0.13).cos() * 65.0;
        let open = prev_close;
        let close = (base_price + wave + (i as f64) * 4.5).max(10.0);
        let high = open.max(close) + 38.0 + ((i % 5) as f64) * 7.0;
        let low = (open.min(close) - 34.0 - ((i % 4) as f64) * 6.0).max(5.0);
        let volume = 120.0 + ((i * 37) % 400) as f64;
        out.push(make_candle(
            start_ts + (i as i64) * step_ms,
            open,
            high,
            low,
            close,
            volume,
        ));
        prev_close = close;
    }
    out
}

fn tab_spec(
    selection: Option<InstrumentSelection>,
    config: CandlestickTabConfig,
) -> InstrumentTabSpec {
    InstrumentTabSpec {
        id: TabId::generate(),
        selection,
        pinned: true,
        config: Some(VersionedWidgetConfig::encode(&config).expect("encode tab config")),
    }
}

fn chart_canvas_rect(harness: &WidgetTestHarness) -> LogicalRect {
    let node = find_node_by_a11y(harness.window(), accesskit::Role::Canvas, "Candlestick")
        .expect("candlestick canvas node");
    LogicalRect::new(px(node.x), px(node.y), px(node.width), px(node.height))
}

#[test]
fn config_defaults_sanitization_and_v1_round_trip() {
    let cfg: CandlestickConfig = CandlestickTabConfig::default();
    assert_eq!(cfg.timeframe, TimeFrame::Minute1);
    assert_eq!(cfg.adjustment, Adjustment::None);
    assert!(cfg.indicator.ma.enabled);
    assert_eq!(
        cfg.indicator
            .ma
            .lines
            .iter()
            .map(|l| l.period)
            .collect::<Vec<_>>(),
        vec![5, 10, 20]
    );
    assert!(!cfg.indicator.ema.enabled);
    assert_eq!(
        cfg.indicator
            .ema
            .lines
            .iter()
            .map(|l| l.period)
            .collect::<Vec<_>>(),
        vec![12]
    );
    assert!(cfg.indicator.vol.enabled);
    assert!(!cfg.indicator.macd.enabled);
    assert_eq!(cfg.indicator.macd.short_period, 12);
    assert_eq!(cfg.indicator.macd.long_period, 26);
    assert_eq!(cfg.indicator.macd.signal_period, 9);
    assert!(cfg.indicator.macd.dif);
    assert!(cfg.indicator.macd.dea);
    assert!(!cfg.indicator.rsi.enabled);
    assert_eq!(
        cfg.indicator
            .rsi
            .lines
            .iter()
            .map(|l| l.period)
            .collect::<Vec<_>>(),
        vec![6, 12, 24]
    );
    assert!(!cfg.indicator.kdj.enabled);
    assert_eq!(cfg.indicator.kdj.period, 9);
    assert_eq!(cfg.indicator.kdj.smoothing_1, 3);
    assert_eq!(cfg.indicator.kdj.smoothing_2, 3);
    assert!(cfg.indicator.kdj.k && cfg.indicator.kdj.d && cfg.indicator.kdj.j);

    let mut dirty = CandlestickTabConfig {
        timeframe: TimeFrame::Hour4,
        adjustment: Adjustment::Forward,
        indicator: CandlestickIndicatorConfig {
            ma: candlestick::LineSeriesIndicatorConfig {
                enabled: true,
                lines: Vec::new(),
            },
            ema: candlestick::LineSeriesIndicatorConfig {
                enabled: true,
                lines: vec![
                    IndicatorLineConfig::new(0, 0),
                    IndicatorLineConfig::new(999, 1),
                ],
            },
            rsi: candlestick::LineSeriesIndicatorConfig {
                enabled: true,
                lines: Vec::new(),
            },
            macd: candlestick::MacdIndicatorConfig {
                enabled: true,
                short_period: 0,
                long_period: 999,
                signal_period: 700,
                dif: true,
                dea: false,
            },
            kdj: candlestick::KdjIndicatorConfig {
                enabled: true,
                period: 0,
                smoothing_1: 600,
                smoothing_2: 0,
                k: true,
                d: true,
                j: false,
            },
            ..CandlestickIndicatorConfig::default()
        },
    };
    dirty.sanitize();
    assert_eq!(dirty.indicator.ma.lines.len(), 1);
    assert_eq!(dirty.indicator.rsi.lines.len(), 1);
    assert_eq!(dirty.indicator.ema.lines[0].period, PERIOD_MIN);
    assert_eq!(dirty.indicator.ema.lines[1].period, PERIOD_MAX);
    assert_eq!(dirty.indicator.macd.short_period, PERIOD_MIN);
    assert_eq!(dirty.indicator.macd.long_period, PERIOD_MAX);
    assert_eq!(dirty.indicator.macd.signal_period, PERIOD_MAX);
    assert_eq!(dirty.indicator.kdj.period, PERIOD_MIN);
    assert_eq!(dirty.indicator.kdj.smoothing_1, PERIOD_MAX);
    assert_eq!(dirty.indicator.kdj.smoothing_2, PERIOD_MIN);

    let encoded = VersionedWidgetConfig::encode(&dirty).expect("encode");
    let decoded: CandlestickTabConfig = encoded.decode().expect("decode");
    assert_eq!(decoded, dirty);
}

#[test]
fn initial_history_live_ws_updates_hover_zoom_pan_and_older_prefetch() {
    let (p_route, btc_key, btc_info) = make_perp_listing("BTCUSDT", "BTC");
    let (s_route, eth_key, eth_info) = make_spot_listing("ETHUSDT", "ETH");

    let hub = Arc::new(MockCandlestickHub::new());
    hub.set_catalog(
        vec![scope_for(&p_route), scope_for(&s_route)],
        vec![btc_info, eth_info],
    );

    let call_log: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let ws_tx_slot: Arc<Mutex<Option<StreamProducer<Candle>>>> = Arc::new(Mutex::new(None));
    let older_fetches = Arc::new(AtomicUsize::new(0));

    let base_ts: i64 = 1_710_000_000_000;
    let initial_bars = generate_candle_series(base_ts, 60_000, 90, 64_000.0);
    let older_bars = generate_candle_series(base_ts - 60 * 60_000, 60_000, 60, 62_500.0);
    let expected_last_close = initial_bars.last().expect("last bar").close;

    let log_sub = Arc::clone(&call_log);
    let tx_slot_sub = Arc::clone(&ws_tx_slot);
    hub.set_on_subscribe_candles(move |_listing, _tf, _adj| {
        log_sub.lock().expect("lock").push("subscribe".to_owned());
        let (prod, stream) = data_stream_channel(64);
        *tx_slot_sub.lock().expect("lock") = Some(prod);
        Ok(stream)
    });

    let log_exec = Arc::clone(&call_log);
    let init_clone = initial_bars;
    let older_clone = older_bars;
    let older_counter = Arc::clone(&older_fetches);
    hub.set_on_candles(move |q| {
        log_exec.lock().expect("lock").push("fetch".to_owned());
        if q.end.is_some() {
            older_counter.fetch_add(1, Ordering::SeqCst);
            Ok(older_clone.clone())
        } else {
            Ok(init_clone.clone())
        }
    });

    let selection = InstrumentSelection::new(btc_key);
    let hub_setup = Arc::clone(&hub);

    let mut harness = WidgetTestHarness::for_tabbed_widget::<CandlestickWidget>(
        vec![tab_spec(Some(selection), CandlestickTabConfig::default())],
        0,
        move |_rt, services, _host| {
            register_hub(services, &hub_setup);
        },
    );

    let last_close_str = format_decimal_places(expected_last_close, 2);
    let last_close_tail = &last_close_str[last_close_str.len().saturating_sub(5)..];
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("C ") && t.contains(last_close_tail))
    });
    harness.pump_until_idle(30);

    {
        let log = call_log.lock().expect("lock");
        assert!(log.len() >= 2, "expected subscribe + fetch, got {:?}", *log);
        assert_eq!(log[0], "subscribe");
        assert_eq!(log[1], "fetch");
    }

    assert_has_a11y_role(harness.window(), accesskit::Role::Canvas, "Candlestick");
    assert_has_a11y_role(harness.window(), accesskit::Role::ComboBox, "1m");
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Chart settings");
    assert_contains_text(harness.window(), "WS ");
    assert_no_visible_text_overlap(harness.window());

    let canvas = chart_canvas_rect(&harness);
    let img_initial = harness.readback();
    assert_not_blank(&img_initial);
    assert_region_non_uniform(&img_initial, canvas);

    let live_ts = base_ts + 90 * 60_000;
    let live_bar = make_candle(live_ts, 64_500.0, 68_420.0, 64_400.0, 68_123.45, 980.0);
    {
        let guard = ws_tx_slot.lock().expect("lock");
        let prod = guard.as_ref().expect("ws producer");
        let _ = prod.try_push(live_bar);
    }

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("68,123.45"))
    });
    harness.pump_until_idle(60);
    let img_after_live = harness.readback();
    assert_region_changed(&img_initial, &img_after_live, canvas, 0.002);

    let cx = canvas.origin.x.value() + canvas.size.width.value() * 0.45;
    let cy = canvas.origin.y.value() + canvas.size.height.value() * 0.42;
    harness.hover(cx, cy);
    harness.pump_frames(2, 16.6);
    let img_hover = harness.readback();
    assert_region_changed(&img_after_live, &img_hover, canvas, 0.001);
    assert_no_visible_text_overlap(harness.window());

    harness.wheel_px(cx, cy, 0.0, -180.0, Modifiers::empty());
    harness.wheel_px(cx, cy, 0.0, -180.0, Modifiers::empty());
    harness.wheel_px(cx, cy, 0.0, -180.0, Modifiers::empty());
    let img_zoomed = harness.readback();
    assert_region_changed(&img_hover, &img_zoomed, canvas, 0.005);

    let drag_start = (
        canvas.origin.x.value() + canvas.size.width.value() * 0.20,
        cy,
    );
    let drag_end = (
        canvas.origin.x.value() + canvas.size.width.value() * 0.90,
        cy,
    );
    harness.drag(drag_start, drag_end, 3);
    let img_panned = harness.readback();
    assert_region_changed(&img_zoomed, &img_panned, canvas, 0.005);

    for _ in 0..2 {
        harness.drag(drag_start, drag_end, 2);
    }
    harness.pump_until(Duration::from_secs(3), |_| {
        older_fetches.load(Ordering::SeqCst) >= 1
    });
    harness.pump_until_idle(40);
    let _ = eth_key;
}

#[test]
fn indicator_panel_toggle_and_enabling_macd_rsi_updates_dom_and_pixels() {
    let (p_route, btc_key, btc_info) = make_perp_listing("BTCUSDT", "BTC");
    let hub = Arc::new(MockCandlestickHub::new());
    hub.set_catalog(vec![scope_for(&p_route)], vec![btc_info]);

    let bars = generate_candle_series(1_710_000_000_000, 60_000, 80, 50_000.0);
    let keep_tx: Arc<Mutex<Vec<StreamProducer<Candle>>>> = Arc::new(Mutex::new(Vec::new()));
    let keep_tx_sub = Arc::clone(&keep_tx);

    hub.set_on_subscribe_candles(move |_listing, _tf, _adj| {
        let (prod, stream) = data_stream_channel(64);
        keep_tx_sub.lock().expect("lock").push(prod);
        Ok(stream)
    });
    hub.set_on_candles(move |_q| Ok(bars.clone()));

    let selection = InstrumentSelection::new(btc_key);
    let hub_setup = Arc::clone(&hub);

    let mut harness = WidgetTestHarness::for_tabbed_widget::<CandlestickWidget>(
        vec![tab_spec(Some(selection), CandlestickTabConfig::default())],
        0,
        move |_rt, services, _host| {
            register_hub(services, &hub_setup);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("VOL "))
    });
    harness.pump_until_idle(30);

    let before_panel_img = harness.readback();
    assert_not_contains_text(harness.window(), "MACD(");

    harness.click_a11y(accesskit::Role::Button, "Chart settings");
    harness.pump_frames(2, 16.6);
    assert_has_a11y_role(harness.window(), accesskit::Role::Region, "Chart settings");
    assert_has_a11y_role(harness.window(), accesskit::Role::CheckBox, "MA");
    assert_has_a11y_role(harness.window(), accesskit::Role::CheckBox, "EMA");
    assert_has_a11y_role(harness.window(), accesskit::Role::CheckBox, "VOL");
    assert_has_a11y_role(harness.window(), accesskit::Role::CheckBox, "MACD");
    assert_has_a11y_role(harness.window(), accesskit::Role::CheckBox, "RSI");
    assert_has_a11y_role(harness.window(), accesskit::Role::CheckBox, "KDJ");
    assert_no_visible_text_overlap(harness.window());

    let canvas_with_panel = chart_canvas_rect(&harness);
    let img_before_macd = harness.readback();

    harness.click_a11y(accesskit::Role::CheckBox, "MACD");
    harness.click_a11y(accesskit::Role::CheckBox, "RSI");
    harness.click_a11y(accesskit::Role::CheckBox, "EMA");
    harness.click_a11y(accesskit::Role::CheckBox, "KDJ");
    harness.pump_frames(2, 16.6);

    assert_contains_text(harness.window(), "MACD(12,26,9)");
    assert_contains_text(harness.window(), "RSI (6)");
    assert_contains_text(harness.window(), "KDJ(9,3,3)");
    assert_no_visible_text_overlap(harness.window());

    let img_after_macd_rsi = harness.readback();
    assert_region_changed(
        &img_before_macd,
        &img_after_macd_rsi,
        canvas_with_panel,
        0.01,
    );

    harness.click_a11y(accesskit::Role::Button, "Add line MA");
    harness.pump_frames(2, 16.6);
    assert_contains_text(harness.window(), "MA30");

    let saved = harness
        .spy
        .last_saved_document()
        .expect("saved workspace document");
    let active_ws = saved
        .entries
        .iter()
        .find(|e| Some(&e.id) == saved.active.as_ref())
        .expect("active workspace");
    let decoded_cfg = match &active_ws.layout {
        WorkspaceLayout::Pane { pane } => match &pane.content {
            PaneContentSpec::TabbedWidget {
                tabs, active_tab, ..
            } => tabs[*active_tab]
                .config
                .clone()
                .expect("encoded tab config")
                .decode::<CandlestickTabConfig>()
                .expect("decode tab config"),
            other => panic!("unexpected pane content: {other:?}"),
        },
        other => panic!("unexpected layout: {other:?}"),
    };
    assert!(decoded_cfg.indicator.macd.enabled);
    assert!(decoded_cfg.indicator.rsi.enabled);
    assert!(decoded_cfg.indicator.ema.enabled);
    assert!(decoded_cfg.indicator.kdj.enabled);
    assert_eq!(decoded_cfg.indicator.ma.lines.len(), 4);

    harness.click_a11y(accesskit::Role::Button, "Chart settings");
    harness.pump_frames(2, 16.6);
    let after_close_img = harness.readback();
    let full_rect = chart_canvas_rect(&harness);
    assert_region_changed(&before_panel_img, &after_close_img, full_rect, 0.01);
    harness.pump_until_idle(30);
}

#[test]
fn timeframe_adjustment_multi_tab_warm_cache_and_follow_group() {
    let (p_route, btc_key, btc_info) = make_perp_listing("BTCUSDT", "BTC");
    let (s_route, eth_key, eth_info) = make_spot_listing("ETHUSDT", "ETH");

    let hub = Arc::new(MockCandlestickHub::new());
    hub.set_catalog(
        vec![scope_for(&p_route), scope_for(&s_route)],
        vec![btc_info, eth_info],
    );
    hub.set_timeframes(
        p_route.clone(),
        vec![
            TimeFrame::Minute1,
            TimeFrame::Minute5,
            TimeFrame::Hour1,
            TimeFrame::Day1,
        ],
    );
    hub.set_adjustments(p_route, vec![Adjustment::None, Adjustment::Forward]);
    hub.set_timeframes(
        s_route.clone(),
        vec![TimeFrame::Minute1, TimeFrame::Minute5, TimeFrame::Hour1],
    );
    hub.set_adjustments(s_route, vec![Adjustment::None]);

    let requested_queries: Arc<Mutex<Vec<(ListingKey, TimeFrame, Adjustment)>>> =
        Arc::new(Mutex::new(Vec::new()));
    let block_btc_fetch = Arc::new(AtomicBool::new(false));

    let btc_bars = generate_candle_series(1_710_000_000_000, 60_000, 60, 71_000.0);
    let eth_bars = generate_candle_series(1_710_000_000_000, 60_000, 60, 3_400.0);
    let keep_tx: Arc<Mutex<Vec<StreamProducer<Candle>>>> = Arc::new(Mutex::new(Vec::new()));
    let keep_tx_sub = Arc::clone(&keep_tx);

    hub.set_on_subscribe_candles(move |_listing, _tf, _adj| {
        let (prod, stream) = data_stream_channel(64);
        keep_tx_sub.lock().expect("lock").push(prod);
        Ok(stream)
    });

    let q_log = Arc::clone(&requested_queries);
    let block_flag = Arc::clone(&block_btc_fetch);
    let btc_key_exec = btc_key.clone();
    hub.set_on_candles(move |q| {
        q_log
            .lock()
            .expect("lock")
            .push((q.listing.clone(), q.timeframe, q.adjustment));
        if q.listing == btc_key_exec {
            if block_flag.load(Ordering::SeqCst) {
                return Err(MarketError::InvalidRequest {
                    reason: SmolStr::new_static("blocked"),
                });
            }
            Ok(btc_bars.clone())
        } else {
            Ok(eth_bars.clone())
        }
    });

    let btc_sel = InstrumentSelection::new(btc_key);
    let eth_sel = InstrumentSelection::new(eth_key);

    let tab_btc = tab_spec(Some(btc_sel), CandlestickTabConfig::default());
    let tab_eth = tab_spec(Some(eth_sel.clone()), CandlestickTabConfig::default());
    let tab_btc_id = tab_btc.id.clone();
    let tab_eth_id = tab_eth.id.clone();

    let hub_setup = Arc::clone(&hub);
    let mut harness = WidgetTestHarness::for_tabbed_widget::<CandlestickWidget>(
        vec![tab_btc, tab_eth],
        0,
        move |_rt, services, _host| {
            register_hub(services, &hub_setup);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("71,"))
    });
    harness.pump_until_idle(30);

    assert_has_a11y_role(harness.window(), accesskit::Role::ComboBox, "No adjustment");

    harness.click_a11y(accesskit::Role::ComboBox, "1m");
    harness.pump_frames(2, 16.6);
    harness.click_a11y(accesskit::Role::ListBoxOption, "5m");
    harness.pump_until(Duration::from_secs(3), |_| {
        requested_queries
            .lock()
            .expect("lock")
            .iter()
            .any(|(_, tf, _)| *tf == TimeFrame::Minute5)
    });
    assert_has_a11y_role(harness.window(), accesskit::Role::ComboBox, "5m");

    harness.click_a11y(accesskit::Role::ComboBox, "No adjustment");
    harness.pump_frames(2, 16.6);
    harness.click_a11y(accesskit::Role::ListBoxOption, "Forward adjusted");
    harness.pump_until(Duration::from_secs(3), |_| {
        requested_queries
            .lock()
            .expect("lock")
            .iter()
            .any(|(_, _, adj)| *adj == Adjustment::Forward)
    });
    harness.pump_until_idle(30);

    let pane_id = harness.primary_pane.clone();
    {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("win");
        assert!(harness.manager.stage_mut().activate_tab(
            &pane_id,
            &tab_eth_id,
            window,
            reactive,
            &harness.host,
        ));
    }
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("3,"))
    });
    assert!(
        find_node_by_a11y(harness.window(), accesskit::Role::ComboBox, "No adjustment").is_none()
    );
    harness.pump_until_idle(30);

    block_btc_fetch.store(true, Ordering::SeqCst);
    {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("win");
        assert!(harness.manager.stage_mut().activate_tab(
            &pane_id,
            &tab_btc_id,
            window,
            reactive,
            &harness.host,
        ));
    }
    harness.pump_frame(16.6);
    assert_contains_text(harness.window(), "71,");
    assert_region_non_uniform(&harness.readback(), chart_canvas_rect(&harness));

    block_btc_fetch.store(false, Ordering::SeqCst);
    let ws1_id = harness.manager.active_id().clone();
    let ws2_id = {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("win");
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
    assert_ne!(ws1_id, ws2_id);

    block_btc_fetch.store(true, Ordering::SeqCst);
    {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("win");
        assert!(harness.manager.switch_workspace(
            &ws1_id,
            window,
            reactive,
            &harness.registry,
            &harness.host,
        ));
    }
    harness.pump_frame(16.6);
    assert_contains_text(harness.window(), "71,");

    block_btc_fetch.store(false, Ordering::SeqCst);
    let second_pane = {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("win");
        let mut env = StageEnv::new(window, reactive, &harness.registry, &harness.host);
        let new_pane = harness
            .manager
            .split_pane(
                &pane_id,
                SplitOrientation::Horizontal,
                SplitPlacement::After,
                &mut env,
            )
            .expect("split pane");
        assert!(harness.manager.set_pane_widget(
            &new_pane,
            &CandlestickWidget::DESCRIPTOR.id,
            window,
            reactive,
            &harness.registry,
            &harness.host,
        ));
        assert!(harness.manager.stage_mut().set_pane_follow_group(
            &pane_id,
            Some(FollowGroup::GROUP_1),
            window,
            reactive,
            &harness.host,
        ));
        assert!(harness.manager.stage_mut().set_pane_follow_group(
            &new_pane,
            Some(FollowGroup::GROUP_1),
            window,
            reactive,
            &harness.host,
        ));
        new_pane
    };
    harness.pump_frames(2, 16.6);

    {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("win");
        assert!(harness.manager.stage_mut().activate_tab(
            &pane_id,
            &tab_eth_id,
            window,
            reactive,
            &harness.host,
        ));
    }
    harness.pump_frames(2, 16.6);

    let doc = harness.manager.snapshot_document();
    let active_ws = doc
        .entries
        .iter()
        .find(|e| Some(&e.id) == doc.active.as_ref())
        .expect("active workspace");
    let second_pane_has_eth = layout_pane_has_selection(&active_ws.layout, &second_pane, &eth_sel);
    assert!(
        second_pane_has_eth,
        "follow group must sync second pane to ETH"
    );
}

fn layout_pane_has_selection(
    layout: &WorkspaceLayout,
    pane_id: &PaneId,
    expected: &InstrumentSelection,
) -> bool {
    match layout {
        WorkspaceLayout::Pane { pane } => {
            if &pane.id != pane_id {
                return false;
            }
            match &pane.content {
                PaneContentSpec::TabbedWidget {
                    tabs, active_tab, ..
                } => tabs.get(*active_tab).and_then(|t| t.selection.as_ref()) == Some(expected),
                _ => false,
            }
        }
        WorkspaceLayout::Split { head, tail, .. } => {
            layout_pane_has_selection(head, pane_id, expected)
                || layout_pane_has_selection(tail, pane_id, expected)
        }
    }
}

#[test]
fn error_retry_recovery_and_empty_waiting_states() {
    let (p_route, btc_key, btc_info) = make_perp_listing("BTCUSDT", "BTC");
    let unloaded_hub = Arc::new(MockCandlestickHub::new());
    let unloaded_hub_setup = Arc::clone(&unloaded_hub);

    let mut empty_harness = WidgetTestHarness::for_tabbed_widget::<CandlestickWidget>(
        vec![tab_spec(None, CandlestickTabConfig::default())],
        0,
        move |_rt, services, _host| {
            register_hub(services, &unloaded_hub_setup);
        },
    );
    empty_harness.pump_frames(2, 16.6);
    assert_contains_text(
        empty_harness.window(),
        "This market has not been loaded yet",
    );

    unloaded_hub.set_catalog(vec![scope_for(&p_route)], vec![btc_info.clone()]);
    empty_harness.bump_catalog();
    empty_harness.pump_frames(2, 16.6);
    assert_contains_text(
        empty_harness.window(),
        "Select an instrument from the picker in the top left",
    );
    empty_harness.pump_until_idle(20);

    let should_fail = Arc::new(AtomicBool::new(true));
    let return_empty = Arc::new(AtomicBool::new(false));
    let fail_exec = Arc::clone(&should_fail);
    let empty_exec = Arc::clone(&return_empty);
    let bars = generate_candle_series(1_710_000_000_000, 60_000, 40, 60_000.0);

    let err_hub = Arc::new(MockCandlestickHub::new());
    err_hub.set_catalog(vec![scope_for(&p_route)], vec![btc_info.clone()]);
    let err_keep_tx: Arc<Mutex<Vec<StreamProducer<Candle>>>> = Arc::new(Mutex::new(Vec::new()));
    let err_keep_sub = Arc::clone(&err_keep_tx);
    err_hub.set_on_subscribe_candles(move |_listing, _tf, _adj| {
        let (prod, stream) = data_stream_channel(64);
        err_keep_sub.lock().expect("lock").push(prod);
        Ok(stream)
    });
    err_hub.set_on_candles(move |_q| {
        if fail_exec.load(Ordering::SeqCst) {
            Err(MarketError::Network {
                reason: SmolStr::new_static("simulated upstream outage"),
                retryable: true,
            })
        } else if empty_exec.load(Ordering::SeqCst) {
            Ok(Vec::new())
        } else {
            Ok(bars.clone())
        }
    });

    let selection = InstrumentSelection::new(btc_key);
    let err_hub_setup = Arc::clone(&err_hub);
    let mut err_harness = WidgetTestHarness::for_tabbed_widget::<CandlestickWidget>(
        vec![tab_spec(Some(selection), CandlestickTabConfig::default())],
        0,
        move |_rt, services, _host| {
            register_hub(services, &err_hub_setup);
        },
    );

    err_harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("simulated upstream outage"))
    });
    assert_has_a11y_role(err_harness.window(), accesskit::Role::Button, "Retry");

    let retry_btn = find_node_by_a11y(err_harness.window(), accesskit::Role::Button, "Retry")
        .expect("retry button node");
    let retry_cx = retry_btn.x + retry_btn.width * 0.5;
    let retry_cy = retry_btn.y + retry_btn.height * 0.5;
    let hit = err_harness
        .headless
        .inject_input(
            err_harness.win,
            ui::event::InputKind::PointerMove {
                position: ui::math::LogicalPoint::new(px(retry_cx), px(retry_cy)),
                modifiers: ui::event::Modifiers::empty(),
            },
        )
        .target;
    assert!(
        hit.is_some(),
        "retry button at ({retry_cx},{retry_cy}) [{:.1}x{:.1}] had no hitbox (viewport {:?})",
        retry_btn.width,
        retry_btn.height,
        err_harness.window().viewport()
    );

    should_fail.store(false, Ordering::SeqCst);
    err_harness.click_a11y(accesskit::Role::Button, "Retry");
    err_harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("60,"))
    });
    err_harness.pump_until_idle(30);

    let empty_hub = Arc::new(MockCandlestickHub::new());
    let (empty_route, empty_key, empty_info) = make_perp_listing("BTCUSDT", "BTC");
    empty_hub.set_catalog(vec![scope_for(&empty_route)], vec![empty_info]);
    let empty_keep_tx: Arc<Mutex<Vec<StreamProducer<Candle>>>> = Arc::new(Mutex::new(Vec::new()));
    let empty_keep_sub = Arc::clone(&empty_keep_tx);
    empty_hub.set_on_subscribe_candles(move |_, _, _| {
        let (prod, stream) = data_stream_channel(64);
        empty_keep_sub.lock().expect("lock").push(prod);
        Ok(stream)
    });
    empty_hub.set_on_candles(|_| Ok(Vec::new()));
    let empty_hub_setup = Arc::clone(&empty_hub);
    let mut no_data_harness = WidgetTestHarness::for_tabbed_widget::<CandlestickWidget>(
        vec![tab_spec(
            Some(InstrumentSelection::new(empty_key)),
            CandlestickTabConfig::default(),
        )],
        0,
        move |_rt, services, _host| {
            register_hub(services, &empty_hub_setup);
        },
    );
    no_data_harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("No data"))
    });
    no_data_harness.pump_until_idle(20);
}

#[test]
fn standard_ui_gates_timezone_locale_and_idle() {
    let (p_route, btc_key, btc_info) = make_perp_listing("BTCUSDT", "BTC");
    let hub = Arc::new(MockCandlestickHub::new());
    hub.set_catalog(vec![scope_for(&p_route)], vec![btc_info]);

    let bars = generate_candle_series(1_710_028_800_000, 3_600_000, 60, 62_000.0);
    let gates_keep_tx: Arc<Mutex<Vec<StreamProducer<Candle>>>> = Arc::new(Mutex::new(Vec::new()));
    let gates_keep_sub = Arc::clone(&gates_keep_tx);

    hub.set_on_subscribe_candles(move |_, _, _| {
        let (prod, stream) = data_stream_channel(64);
        gates_keep_sub.lock().expect("lock").push(prod);
        Ok(stream)
    });
    hub.set_on_candles(move |_| Ok(bars.clone()));

    let cfg = CandlestickTabConfig {
        timeframe: TimeFrame::Hour1,
        ..CandlestickTabConfig::default()
    };
    let selection = InstrumentSelection::new(btc_key);

    let mut registry = WidgetRegistry::new();
    registry
        .register_tabbed::<CandlestickWidget>()
        .expect("register");
    let pane_id = PaneId::generate();
    let ws_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("Gates"),
            layout: WorkspaceLayout::Pane {
                pane: PaneSpec {
                    id: pane_id,
                    content: PaneContentSpec::TabbedWidget {
                        widget_id: SmolStr::new(CandlestickWidget::DESCRIPTOR.id.as_str()),
                        tabs: vec![tab_spec(Some(selection), cfg)],
                        active_tab: 0,
                    },
                    follow_group: None,
                },
            },
        }],
    };

    let hub_setup = Arc::clone(&hub);
    let mut harness = WidgetTestHarness::for_workspace(
        registry,
        doc,
        LogicalSize::new(px(1280.0), px(800.0)),
        HeadlessBackend::WgpuAuto,
        move |_rt, services, _host| {
            register_hub(services, &hub_setup);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("62,"))
    });
    harness.pump_until_idle(30);

    let utc_texts = harness.visible_texts();
    harness.set_time_zone(UtcOffset::from_hms(8, 0, 0).expect("utc+8"));
    harness.pump_frames(2, 16.6);
    let plus8_texts = harness.visible_texts();
    assert_ne!(
        utc_texts, plus8_texts,
        "timezone change must update X-axis ticks"
    );
    assert_no_visible_text_overlap(harness.window());

    harness.set_language(Locale::ZhCn);
    harness.pump_frames(2, 16.6);
    assert_has_a11y_role(harness.window(), accesskit::Role::Canvas, "K 线图");
    assert_no_visible_text_overlap(harness.window());

    harness.set_language(Locale::En);
    harness.pump_frames(2, 16.6);

    harness.run_standard_ui_gates();
    harness.set_reduce_motion(true);
    harness.pump_until_idle(30);

    if let Some(container) = harness
        .manager
        .stage()
        .pane_container(&harness.primary_pane)
    {
        assert_non_zero_area(harness.window(), container);
    }
}
