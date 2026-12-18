use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use data_core::{
    decimal::{Decimal, parse_decimal},
    download::BoxFuture,
    stream::{DataStream, StreamProducer, data_stream_channel},
    time::UnixMillis,
};
use market_model::{
    error::MarketError,
    instrument::{
        CatalogSnapshot, Instrument, InstrumentSelection, ListingInfo, ListingKey, ListingStatus,
        QuantityKind,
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
    venue::{BINANCE_SPOT, CapabilityId, CapabilitySet, ScopeDescriptor, VenueId, VenueRoute},
};
use smol_str::SmolStr;
use time::UtcOffset;
use ui::{
    event::Modifiers,
    headless::HeadlessBackend,
    math::{LogicalSize, px},
    theme::Theme,
};
use widget::{
    contract::Widget,
    headless::{assertions::find_node_by_a11y, harness::WidgetHarness},
    instrument_tabs::InstrumentTabsConfig,
    persistence::{PaneId, VersionedWidgetConfig},
    registry::WidgetRegistry,
};
use widget_candlestick::{
    config::{CandlestickIndicatorConfig, CandlestickTabConfig},
    indicators::IndicatorEngine,
    scene::{SceneScratch, build_chart_panes_scene},
    store::{CandlePoint, CandleStore, MAX_CANDLES},
    viewport::{ChartViewport, DEFAULT_RIGHT_OFFSET, DirtyPanes, PaneYManual},
    widget::{
        CandlestickWidget, base_chart_builds_total, live_chart_builds_total,
        pane_chart_builds_total,
    },
};

fn dec(v: f64) -> Decimal {
    parse_decimal(&format!("{v:.4}")).expect("decimal")
}

fn make_candle(ts: i64, open: f64, high: f64, low: f64, close: f64, vol: f64) -> Candle {
    Candle {
        open_time: UnixMillis::new(ts).expect("ts"),
        open: dec(open),
        high: dec(high),
        low: dec(low),
        close: dec(close),
        volume: dec(vol),
        quote_volume: dec(vol * close),
        is_closed: true,
    }
}

fn make_candles(count: usize, start_ts: i64, step_ms: i64) -> Vec<Candle> {
    let mut out = Vec::with_capacity(count);
    let mut price = 60_000.0f64;
    for i in 0..count {
        let open = price;
        let close = (open + ((i as f64) * 0.35).sin() * 80.0).max(100.0);
        let high = open.max(close) + 30.0;
        let low = (open.min(close) - 25.0).max(50.0);
        out.push(make_candle(
            start_ts + (i as i64) * step_ms,
            open,
            high,
            low,
            close,
            100.0 + (i % 50) as f64 * 12.0,
        ));
        price = close;
    }
    out
}

fn make_points_20k() -> CandleStore {
    let mut pts = Vec::with_capacity(MAX_CANDLES);
    let mut price = 60_000.0f64;
    for i in 0..MAX_CANDLES {
        let open = price;
        let close = (open + ((i as f64) * 0.21).sin() * 90.0).max(100.0);
        let high = open.max(close) + 40.0;
        let low = (open.min(close) - 35.0).max(50.0);
        pts.push(CandlePoint {
            timestamp: 1_700_000_000_000 + (i as i64) * 60_000,
            open,
            high,
            low,
            close,
            volume: 200.0 + ((i * 23) % 4000) as f64,
        });
        price = close;
    }
    let mut store = CandleStore::default();
    store.seed_points(pts);
    store
}

struct InvariantMarketHub {
    inner: InMemoryMarketHub,
    candles: Vec<Candle>,
    producer: Mutex<Option<StreamProducer<Candle>>>,
    ticker_producer: Mutex<Option<StreamProducer<Ticker>>>,
}

impl InvariantMarketHub {
    fn new(candles: Vec<Candle>) -> Self {
        let inner = InMemoryMarketHub::new();
        let route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
        let instrument = Instrument::Spot {
            base: SmolStr::new_static("BTC"),
            quote: SmolStr::new_static("USDT"),
            disambiguator: None,
        };
        let listing = instrument.listing_key(route.clone());
        let caps = CapabilitySet::EMPTY
            .with(CapabilityId::Candlesticks)
            .with(CapabilityId::Tickers);
        let scope = ScopeDescriptor {
            route: route.clone(),
            capabilities: caps,
            has_catalog: true,
        };
        let info = ListingInfo {
            key: listing,
            instrument,
            status: ListingStatus::Trading,
            description: None,
            native_symbol: SmolStr::new_static("BTCUSDT"),
            price_tick: parse_decimal("0.01").unwrap(),
            qty_step: parse_decimal("0.001").unwrap(),
            contract_size: None,
            quantity_kind: QuantityKind::BaseUnits,
            capabilities: caps,
        };
        inner.set_catalog(vec![scope], vec![info]);
        inner.state.write().timeframes.insert(
            route.clone(),
            vec![
                TimeFrame::Minute1,
                TimeFrame::Minute5,
                TimeFrame::Minute15,
                TimeFrame::Hour1,
                TimeFrame::Hour4,
                TimeFrame::Day1,
            ],
        );
        inner
            .state
            .write()
            .adjustments
            .insert(route, vec![Adjustment::None]);
        Self {
            inner,
            candles,
            producer: Mutex::new(None),
            ticker_producer: Mutex::new(None),
        }
    }

    fn push_live(&self, candle: Candle) {
        if let Some(prod) = self.producer.lock().unwrap().as_ref() {
            let _ = prod.try_push(candle);
        }
    }

    fn push_ticker(&self, ticker: Ticker) {
        if let Some(prod) = self.ticker_producer.lock().unwrap().as_ref() {
            let _ = prod.try_push(ticker);
        }
    }
}

impl CatalogReader for InvariantMarketHub {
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

impl MarketDataSource for InvariantMarketHub {
    fn candles(&self, _query: CandleQuery) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
        let data = self.candles.clone();
        Box::pin(async move { Ok(data) })
    }
    fn subscribe_candles(
        &self,
        _listing: ListingKey,
        _timeframe: TimeFrame,
        _adjustment: Adjustment,
    ) -> BoxFuture<'_, Result<DataStream<Candle>, MarketError>> {
        let (prod, stream) = data_stream_channel(64);
        *self.producer.lock().unwrap() = Some(prod);
        Box::pin(async move { Ok(stream) })
    }
    fn order_book(
        &self,
        l: ListingKey,
        d: u16,
    ) -> BoxFuture<'_, Result<OrderBookSnapshot, MarketError>> {
        self.inner.order_book(l, d)
    }
    fn subscribe_order_book(
        &self,
        l: ListingKey,
        d: u16,
    ) -> BoxFuture<'_, Result<DataStream<OrderBookUpdate>, MarketError>> {
        self.inner.subscribe_order_book(l, d)
    }
    fn trades(
        &self,
        l: ListingKey,
        lim: usize,
    ) -> BoxFuture<'_, Result<Vec<MarketTrade>, MarketError>> {
        self.inner.trades(l, lim)
    }
    fn subscribe_trades(
        &self,
        l: ListingKey,
    ) -> BoxFuture<'_, Result<DataStream<MarketTrade>, MarketError>> {
        self.inner.subscribe_trades(l)
    }
    fn subscribe_force_orders(
        &self,
        r: VenueRoute,
    ) -> BoxFuture<'_, Result<DataStream<ForceOrder>, MarketError>> {
        self.inner.subscribe_force_orders(r)
    }
    fn ticker(&self, l: ListingKey) -> BoxFuture<'_, Result<Ticker, MarketError>> {
        self.inner.ticker(l)
    }
    fn all_tickers(&self, r: VenueRoute) -> BoxFuture<'_, Result<Vec<Ticker>, MarketError>> {
        self.inner.all_tickers(r)
    }
    fn subscribe_ticker(
        &self,
        _l: ListingKey,
    ) -> BoxFuture<'_, Result<DataStream<Ticker>, MarketError>> {
        let (prod, stream) = data_stream_channel(64);
        *self.ticker_producer.lock().unwrap() = Some(prod);
        Box::pin(async move { Ok(stream) })
    }
    fn open_interest(
        &self,
        q: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<OpenInterestPoint>, MarketError>> {
        self.inner.open_interest(q)
    }
    fn top_trader_account_ratio(
        &self,
        q: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        self.inner.top_trader_account_ratio(q)
    }
    fn top_trader_position_ratio(
        &self,
        q: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        self.inner.top_trader_position_ratio(q)
    }
    fn long_short_account_ratio(
        &self,
        q: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        self.inner.long_short_account_ratio(q)
    }
    fn taker_volume(
        &self,
        q: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<TakerVolumePoint>, MarketError>> {
        self.inner.taker_volume(q)
    }
    fn prediction_events(
        &self,
        q: PredictionEventsQuery,
    ) -> BoxFuture<'_, Result<PredictionEventsPage, MarketError>> {
        self.inner.prediction_events(q)
    }
    fn prediction_event(
        &self,
        e: PredictionEventRef,
    ) -> BoxFuture<'_, Result<PredictionEventDetail, MarketError>> {
        self.inner.prediction_event(e)
    }
    fn prediction_series(
        &self,
        e: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        r: PredictionRange,
    ) -> BoxFuture<'_, Result<Vec<PredictionSeries>, MarketError>> {
        self.inner.prediction_series(e, legs, r)
    }
    fn subscribe_prediction_series(
        &self,
        e: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionSeries>>, MarketError>> {
        self.inner.subscribe_prediction_series(e, legs)
    }
    fn prediction_order_book(
        &self,
        e: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<PredictionOrderBook, MarketError>> {
        self.inner.prediction_order_book(e, legs, leg)
    }
    fn subscribe_prediction_order_book(
        &self,
        e: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionOrderBookUpdate>>, MarketError>> {
        self.inner.subscribe_prediction_order_book(e, legs, leg)
    }
}

#[test]
fn candlestick_20k_lod_bars_bounded_invariant() {
    let mut store_20k = make_points_20k();
    let mut all_cfg = CandlestickIndicatorConfig::default();
    all_cfg.ma.enabled = true;
    all_cfg.ema.enabled = true;
    all_cfg.vol.enabled = true;
    all_cfg.macd.enabled = true;
    all_cfg.rsi.enabled = true;
    all_cfg.kdj.enabled = true;
    all_cfg.sanitize();
    let mut engine = IndicatorEngine::default();
    engine.recompute_all(&store_20k, &all_cfg);

    let tab_cfg = CandlestickTabConfig {
        indicator: all_cfg,
        ..CandlestickTabConfig::default()
    };
    let vp_lod = ChartViewport {
        step_px: 1.0,
        right_offset: DEFAULT_RIGHT_OFFSET,
        x_custom_zoom: true,
        y_manual: PaneYManual::default(),
    };
    let theme = Theme::dark();
    let mut scratch = SceneScratch::default();
    let out = build_chart_panes_scene(
        &mut store_20k,
        &engine,
        &tab_cfg,
        &vp_lod,
        1000.0,
        600.0,
        2,
        UtcOffset::UTC,
        &theme,
        DirtyPanes::ALL,
        true,
        None,
        &mut scratch,
    );
    assert!(
        out.rendered_bars > 0 && out.rendered_bars <= 700,
        "candlestick_20k_lod_bars_bounded: got {}",
        out.rendered_bars
    );
}

#[test]
fn candlestick_headless_structural_invariants() {
    let mut all_cfg = CandlestickIndicatorConfig::default();
    all_cfg.ma.enabled = true;
    all_cfg.ema.enabled = true;
    all_cfg.vol.enabled = true;
    all_cfg.macd.enabled = true;
    all_cfg.rsi.enabled = true;
    all_cfg.kdj.enabled = true;
    all_cfg.sanitize();
    let tab_cfg = CandlestickTabConfig {
        indicator: all_cfg,
        ..CandlestickTabConfig::default()
    };

    let base_ts = 1_700_000_000_000i64;
    let candles = make_candles(200, base_ts, 60_000);
    let last_ts = candles.last().unwrap().open_time.as_i64();
    let hub = Arc::new(InvariantMarketHub::new(candles));
    let listing = ListingKey::new(
        VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT),
        "BTC/USDT",
    );
    let sel = InstrumentSelection::new(listing);

    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<CandlestickWidget>()
        .expect("register candlestick");
    let pane_id = PaneId::generate();
    let tabs_cfg = InstrumentTabsConfig::single_with_config(Some(sel), tab_cfg);
    let pane = widget::persistence::PaneSpec {
        id: pane_id,
        content: widget::persistence::PaneContentSpec::Widget {
            widget_id: SmolStr::new(CandlestickWidget::DESCRIPTOR.id.as_str()),
            config: Some(VersionedWidgetConfig::encode(&tabs_cfg).unwrap()),
        },
        follow_group: None,
    };
    let ws_id = widget::persistence::WorkspaceId::generate();
    let doc = widget::persistence::WorkspacesDocument {
        schema_version: widget::persistence::WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![widget::persistence::WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("Perf"),
            layout: widget::persistence::WorkspaceLayout::Pane { pane },
        }],
        widget_defaults: Default::default(),
    };
    let hub_setup = Arc::clone(&hub);
    let mut harness = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        LogicalSize::new(px(1280.0), px(800.0)),
        HeadlessBackend::Auto,
        move |_, services, _| {
            services.insert::<dyn CatalogReader>(Arc::clone(&hub_setup) as Arc<dyn CatalogReader>);
            services.insert::<dyn MarketDataSource>(
                Arc::clone(&hub_setup) as Arc<dyn MarketDataSource>,
            );
        },
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.starts_with("O "))
            && hub.producer.lock().unwrap().is_some()
            && hub.ticker_producer.lock().unwrap().is_some()
    });
    let _ = harness.readback();
    let _ = harness.pump_frame(16.6);
    let _ = harness.pump_until_idle(60);

    let mut non_idle = 0u64;
    for _ in 0..10 {
        let out = harness.pump_frame(16.6);
        if !out.idle {
            non_idle += 1;
        }
    }
    assert_eq!(non_idle, 0, "candlestick_idle_frames_zero_redraw");

    let main_canvas = find_node_by_a11y(harness.window(), accesskit::Role::Canvas, "Candlestick")
        .expect("candlestick canvas");
    let main_wrapper = harness.window().parent(main_canvas.id).expect("wrapper");
    let main_row = harness.window().parent(main_wrapper).expect("main_row");
    let panes_stack = harness.window().parent(main_row).expect("panes_stack");
    let stack_rect = harness.window().node_rect(panes_stack).expect("stack_rect");

    let baseline_nodes = harness.dom_nodes().len();
    let builds_before_hover = base_chart_builds_total();
    let mut hover_max_churn = 0u64;
    for step in 1..=25usize {
        let x = main_canvas.x + 60.0 + ((step * 17) as f32 % (main_canvas.width - 120.0).max(40.0));
        let y = stack_rect.origin.y.value()
            + 20.0
            + ((step * 53) as f32 % (stack_rect.size.height.value() - 40.0).max(40.0));
        harness.hover(x, y);
        let cur = harness.dom_nodes().len();
        hover_max_churn = hover_max_churn.max(cur.abs_diff(baseline_nodes) as u64);
    }
    let hover_base_rebuilds = base_chart_builds_total().saturating_sub(builds_before_hover);
    assert_eq!(hover_max_churn, 0, "candlestick_hover_zero_node_churn");
    assert_eq!(
        hover_base_rebuilds, 0,
        "candlestick_hover_zero_base_rebuilds"
    );

    let rsi_canvas =
        find_node_by_a11y(harness.window(), accesskit::Role::Canvas, "RSI").expect("rsi canvas");
    let rsi_wrapper = harness.window().parent(rsi_canvas.id).expect("rsi wrapper");
    let rsi_row = harness.window().parent(rsi_wrapper).expect("rsi row");
    let rsi_yaxis = *harness
        .window()
        .children(rsi_row)
        .last()
        .expect("rsi yaxis");
    let rsi_y_rect = harness.window().node_rect(rsi_yaxis).expect("rsi y rect");
    let pane_builds_before_y = pane_chart_builds_total();
    let nodes_before_y = harness.dom_nodes().len();
    harness.wheel_px(
        rsi_y_rect.origin.x.value() + rsi_y_rect.size.width.value() * 0.5,
        rsi_y_rect.origin.y.value() + rsi_y_rect.size.height.value() * 0.5,
        0.0,
        24.0,
        Modifiers::empty(),
    );
    harness.pump_frame(16.6);
    let single_y_rebuilds = pane_chart_builds_total().saturating_sub(pane_builds_before_y);
    let single_y_churn = harness.dom_nodes().len().abs_diff(nodes_before_y) as u64;
    assert_eq!(
        single_y_rebuilds, 1,
        "candlestick_single_pane_yaxis_wheel_builds_only_one_pane"
    );
    assert_eq!(
        single_y_churn, 0,
        "candlestick_single_pane_yaxis_wheel_zero_node_churn"
    );

    let dom = ui::headless::dump_dom_nodes(harness.window());
    let mut splitters: Vec<_> = harness
        .window()
        .children(panes_stack)
        .into_iter()
        .filter(|&n| {
            dom.iter()
                .find(|d| d.id == n)
                .is_some_and(|d| d.z_index == ui::app::LocalLayer::Overlay as i32)
                && harness
                    .window()
                    .layout_style(n)
                    .is_some_and(|l| !l.is_display_none())
        })
        .collect();
    splitters.sort_by(|&a, &b| {
        let ya = harness
            .window()
            .node_rect(a)
            .map_or(0.0, |r| r.origin.y.value());
        let yb = harness
            .window()
            .node_rect(b)
            .map_or(0.0, |r| r.origin.y.value());
        ya.total_cmp(&yb)
    });
    let sp1_rect = harness.window().node_rect(splitters[1]).expect("sp1 rect");
    let sp1_x = sp1_rect.origin.x.value() + sp1_rect.size.width.value() * 0.5;
    let sp1_y = sp1_rect.origin.y.value() + sp1_rect.size.height.value() * 0.5;
    let pane_builds_before_sp = pane_chart_builds_total();
    harness.drag((sp1_x, sp1_y), (sp1_x, sp1_y + 20.0), 1);
    harness.pump_frame(16.6);
    let adj_split_rebuilds = pane_chart_builds_total().saturating_sub(pane_builds_before_sp);
    assert_eq!(
        adj_split_rebuilds, 2,
        "candlestick_adjacent_splitter_step_rebuilds_only_two_panes"
    );

    let nodes_before_tick = harness.dom_nodes().len();
    let mut tick_max_churn = 0u64;
    for tick_i in 1..=21u64 {
        let close = 60_100.0 + (tick_i as f64) * 0.75;
        hub.push_live(make_candle(
            last_ts,
            60_000.0,
            close + 15.0,
            59_950.0,
            close,
            300.0 + (tick_i as f64),
        ));
        harness.pump_frame(16.6);
        let cur = harness.dom_nodes().len();
        tick_max_churn = tick_max_churn.max(cur.abs_diff(nodes_before_tick) as u64);
    }
    assert_eq!(tick_max_churn, 0, "candlestick_live_tick_zero_node_churn");

    let drag_y = main_canvas.y + main_canvas.height * 0.5;
    for _ in 0..3 {
        harness.drag(
            (main_canvas.x + main_canvas.width - 40.0, drag_y),
            (main_canvas.x + 40.0, drag_y),
            6,
        );
        harness.pump_frames(2, 16.6);
    }
    let blank_nodes_before = harness.dom_nodes().len();
    let blank_builds_before = base_chart_builds_total();
    let mut blank_churn = 0u64;
    for step_i in 0..15usize {
        let bx = main_canvas.x
            + main_canvas.width * 0.4
            + ((step_i * 23) as f32 % (main_canvas.width * 0.5).max(40.0));
        let by =
            main_canvas.y + 30.0 + ((step_i * 19) as f32 % (main_canvas.height - 60.0).max(20.0));
        harness.hover(bx, by);
        blank_churn =
            blank_churn.max(harness.dom_nodes().len().abs_diff(blank_nodes_before) as u64);
    }
    let blank_rebuilds = base_chart_builds_total().saturating_sub(blank_builds_before);
    assert_eq!(
        blank_churn, 0,
        "candlestick_blank_space_hover_zero_node_churn"
    );
    assert_eq!(
        blank_rebuilds, 0,
        "candlestick_blank_space_hover_zero_base_rebuilds"
    );

    let resize_nodes_before = harness.dom_nodes().len();
    let mut resize_churn = 0u64;
    for next_w in [1040.0f32, 820.0, 640.0, 420.0, 260.0, 960.0, 1280.0] {
        harness.resize(next_w, 800.0);
        harness.pump_frames(2, 16.6);
        resize_churn =
            resize_churn.max(harness.dom_nodes().len().abs_diff(resize_nodes_before) as u64);
    }
    assert_eq!(resize_churn, 0, "candlestick_resize_width_zero_node_churn");

    let ticker_listing = ListingKey::new(
        VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT),
        "BTC/USDT",
    );
    hub.push_ticker(Ticker {
        listing: ticker_listing.clone(),
        timestamp: UnixMillis::new(last_ts + 500).unwrap(),
        monotonic_id: Some(1),
        open: dec(60_000.0),
        high: Some(dec(62_500.0)),
        low: Some(dec(59_100.0)),
        last: dec(60_200.0),
        volume: dec(12_345.678),
        quote_volume: Some(dec(742_000_000.12)),
        mark_price: None,
        index_price: None,
    });
    harness.pump_frames(3, 16.6);
    let nodes_before_ticker_tick = harness.dom_nodes().len();
    let mut ticker_tick_churn = 0u64;
    for t_seq in 2..=22i64 {
        hub.push_ticker(Ticker {
            listing: ticker_listing.clone(),
            timestamp: UnixMillis::new(last_ts + 500 + t_seq * 10).unwrap(),
            monotonic_id: Some(t_seq),
            open: dec(60_000.0),
            high: Some(dec(62_500.0)),
            low: Some(dec(59_100.0)),
            last: dec(60_200.0 + (t_seq as f64) * 0.5),
            volume: dec(12_345.678),
            quote_volume: Some(dec(742_000_000.12)),
            mark_price: None,
            index_price: None,
        });
        harness.pump_frame(16.6);
        let cur = harness.dom_nodes().len();
        ticker_tick_churn = ticker_tick_churn.max(cur.abs_diff(nodes_before_ticker_tick) as u64);
    }
    assert_eq!(
        ticker_tick_churn, 0,
        "candlestick_live_ticker_zero_node_churn"
    );

    harness.pump_until_idle(60);
    let mut anim_nodes_churn = 0u64;
    let anim_nodes_base = harness.dom_nodes().len();
    let anim_base_before = base_chart_builds_total();
    let anim_live_before = live_chart_builds_total();
    hub.push_ticker(Ticker {
        listing: ticker_listing,
        timestamp: UnixMillis::new(last_ts + 500 + 27 * 10).unwrap(),
        monotonic_id: Some(27),
        open: dec(60_000.0),
        high: Some(dec(62_500.0)),
        low: Some(dec(59_100.0)),
        last: dec(60_150.0),
        volume: dec(12_345.678),
        quote_volume: Some(dec(742_000_000.12)),
        mark_price: None,
        index_price: None,
    });
    for _ in 0..15 {
        harness.pump_frame(16.6);
        let cur = harness.dom_nodes().len();
        anim_nodes_churn = anim_nodes_churn.max(cur.abs_diff(anim_nodes_base) as u64);
    }
    let _ = harness.pump_until_idle(60);
    let anim_base_rebuilds = base_chart_builds_total().saturating_sub(anim_base_before);
    let _anim_live_builds = live_chart_builds_total().saturating_sub(anim_live_before);
    let mut post_anim_non_idle = 0u64;
    for _ in 0..8 {
        if !harness.pump_frame(16.6).idle {
            post_anim_non_idle += 1;
        }
    }
    assert_eq!(
        anim_base_rebuilds, 0,
        "candlestick_live_anim_in_range_zero_base_rebuilds"
    );
    assert_eq!(anim_nodes_churn, 0, "candlestick_live_anim_zero_node_churn");
    assert_eq!(
        post_anim_non_idle, 0,
        "candlestick_live_anim_settles_to_zero_redraw"
    );

    let style_nodes_before = harness.dom_nodes().len();
    let style_btn = find_node_by_a11y(harness.window(), accesskit::Role::ComboBox, "Chart style")
        .expect("chart style combobox");
    harness.click(
        style_btn.x + style_btn.width * 0.5,
        style_btn.y + style_btn.height * 0.5,
    );
    harness.pump_frames(3, 16.6);
    let style_panes_before = pane_chart_builds_total();
    let opt = find_node_by_a11y(
        harness.window(),
        accesskit::Role::ListBoxOption,
        "Hollow candles",
    )
    .expect("hollow candles option");
    harness.click(opt.x + opt.width * 0.5, opt.y + opt.height * 0.5);
    let _ = harness.pump_until_idle(60);
    let style_pane_rebuilds = pane_chart_builds_total().saturating_sub(style_panes_before);
    let style_node_churn = harness.dom_nodes().len().abs_diff(style_nodes_before) as u64;
    assert_eq!(
        style_pane_rebuilds, 1,
        "candlestick_style_switch_rebuilds_only_main_pane"
    );
    assert_eq!(
        style_node_churn, 0,
        "candlestick_style_switch_zero_node_churn"
    );
}
