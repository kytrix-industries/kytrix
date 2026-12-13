use std::{
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use candlestick::{
    CandlestickTabConfig, CandlestickWidget, ChartTimeZone, IndicatorKind, PriceScaleMode,
    widget::{base_chart_builds_total, pane_chart_builds_total},
};
use data_core::{
    BoxFuture, DataStream, Decimal, StreamProducer, UnixMillis, data_stream_channel, parse_decimal,
};
use market_model::{
    Adjustment, BINANCE_SPOT, Candle, CandleQuery, CapabilityId, CapabilitySet, CatalogReader,
    CatalogSnapshot, ForceOrder, InstrumentKind, InstrumentSelection, ListingInfo, ListingKey,
    ListingStatus, LongShortRatioPoint, MarketDataSource, MarketError, MarketTrade,
    OpenInterestPoint, OrderBookSnapshot, OrderBookUpdate, PredictionEventDetail,
    PredictionEventRef, PredictionEventsPage, PredictionEventsQuery, PredictionLegRef,
    PredictionOrderBook, PredictionOrderBookUpdate, PredictionRange, PredictionSeries,
    QuantityKind, ScopeDescriptor, StatsQuery, TakerVolumePoint, Ticker, TimeFrame, VenueId,
    VenueRoute, test_support::FakeMarketHub,
};
use smol_str::SmolStr;
use ui::{
    event::{InputKind, KeyCode, Modifiers, PointerButton},
    headless::{HeadlessBackend, RgbaImage},
    math::{LogicalPoint, LogicalRect, LogicalSize, px},
    style::Cursor,
    tree::NodeId,
};
use widget::{
    prelude::*,
    test_support::{
        WidgetTestHarness,
        assertions::{
            assert_contains_text, assert_has_a11y_role, assert_no_visible_text_overlap,
            assert_not_blank, assert_not_contains_text, assert_region_changed,
            assert_region_non_uniform, find_node_by_a11y, find_node_by_text,
        },
    },
};

type CandlesFn = Box<dyn Fn(CandleQuery) -> Result<Vec<Candle>, MarketError> + Send + Sync>;

struct MockCandlestickHub {
    inner: FakeMarketHub,
    on_candles: Mutex<Option<CandlesFn>>,
    producer: Mutex<Option<StreamProducer<Candle>>>,
    ticker_producer: Mutex<Option<StreamProducer<Ticker>>>,
}

impl MockCandlestickHub {
    fn new() -> Self {
        Self {
            inner: FakeMarketHub::new(),
            on_candles: Mutex::new(None),
            producer: Mutex::new(None),
            ticker_producer: Mutex::new(None),
        }
    }

    fn setup_binance_btc(&self, adjustments: Vec<Adjustment>) -> InstrumentSelection {
        let route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
        let listing = ListingKey::new(route.clone(), "BTCUSDT");
        let caps = CapabilitySet::EMPTY
            .with(CapabilityId::Candlesticks)
            .with(CapabilityId::Tickers);
        let scope = ScopeDescriptor {
            route: route.clone(),
            capabilities: caps,
            has_catalog: true,
        };
        let info = ListingInfo {
            key: listing.clone(),
            kind: InstrumentKind::Spot,
            status: ListingStatus::Trading,
            base: SmolStr::new_static("BTC"),
            quote: SmolStr::new_static("USDT"),
            settle: None,
            display_name: SmolStr::new_static("BTC/USDT"),
            native_symbol: SmolStr::new_static("BTCUSDT"),
            price_tick: parse_decimal("0.01").unwrap(),
            qty_step: parse_decimal("0.001").unwrap(),
            contract_size: None,
            quantity_kind: QuantityKind::BaseUnits,
            capabilities: caps,
        };
        self.inner.set_catalog(vec![scope], vec![info]);
        self.inner.state.write().timeframes.insert(
            route.clone(),
            vec![
                TimeFrame::Minute1,
                TimeFrame::Minute5,
                TimeFrame::Minute15,
                TimeFrame::Minute30,
                TimeFrame::Hour1,
                TimeFrame::Hour4,
                TimeFrame::Day1,
                TimeFrame::Week1,
            ],
        );
        self.inner
            .state
            .write()
            .adjustments
            .insert(route, adjustments);
        InstrumentSelection::new(listing)
    }

    fn set_on_candles<F>(&self, f: F)
    where
        F: Fn(CandleQuery) -> Result<Vec<Candle>, MarketError> + Send + Sync + 'static,
    {
        *self.on_candles.lock().expect("lock") = Some(Box::new(f));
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

fn dec(v: f64) -> Decimal {
    parse_decimal(&format!("{v:.4}")).expect("decimal")
}

fn make_candles(count: usize, start_ts: i64, step_ms: i64) -> Vec<Candle> {
    let mut out = Vec::with_capacity(count);
    let mut price = 62_000.0f64;
    for i in 0..count {
        let open = price;
        let close = (open + ((i as f64) * 0.31).sin() * 140.0).max(500.0);
        let high = open.max(close) + 60.0;
        let low = (open.min(close) - 55.0).max(100.0);
        out.push(Candle {
            open_time: UnixMillis::new(start_ts + (i as i64) * step_ms).unwrap(),
            open: dec(open),
            high: dec(high),
            low: dec(low),
            close: dec(close),
            volume: dec(150.0 + (i % 40) as f64 * 15.0),
            quote_volume: dec(1000.0),
            is_closed: true,
        });
        price = close;
    }
    out
}

fn build_loaded_harness(
    hub: Arc<MockCandlestickHub>,
    sel: Option<InstrumentSelection>,
    config: CandlestickTabConfig,
) -> WidgetTestHarness {
    let tab = widget::persistence::InstrumentTabSpec {
        id: TabId::generate(),
        selection: sel,
        pinned: true,
        config: Some(VersionedWidgetConfig::encode(&config).unwrap()),
    };
    WidgetTestHarness::for_tabbed_widget::<CandlestickWidget>(
        vec![tab],
        0,
        move |_, services, _| {
            services.insert::<dyn CatalogReader>(Arc::clone(&hub) as Arc<dyn CatalogReader>);
            services.insert::<dyn MarketDataSource>(Arc::clone(&hub) as Arc<dyn MarketDataSource>);
        },
    )
}

static COUNTER_GATE: RwLock<()> = RwLock::new(());

struct PaneDomInfo {
    plot_rect: LogicalRect,
    row: NodeId,
    row_rect: LogicalRect,
    yaxis_box: NodeId,
    yaxis_rect: LogicalRect,
    crosshair_v: NodeId,
    crosshair_h: NodeId,
    hover_y_pill: NodeId,
}

fn inspect_pane(window: &ui::app::Window, canvas_label: &str) -> PaneDomInfo {
    let canvas = find_node_by_a11y(window, accesskit::Role::Canvas, canvas_label)
        .unwrap_or_else(|| panic!("canvas `{canvas_label}` not found"));
    let plot_wrapper = window.parent(canvas.id).expect("plot_wrapper");
    let row = window.parent(plot_wrapper).expect("pane_row");
    let yaxis_box = *window.children(row).last().expect("yaxis_box");
    let plot_children = window.children(canvas.id);
    let crosshair_v = plot_children[1];
    let crosshair_h = plot_children[2];
    let hover_y_pill = window
        .children(yaxis_box)
        .into_iter()
        .find(|&n| window.z_index(n) == 10)
        .expect("hover_y_pill");
    PaneDomInfo {
        plot_rect: window.node_rect(canvas.id).expect("plot rect"),
        row,
        row_rect: window.node_rect(row).expect("row rect"),
        yaxis_box,
        yaxis_rect: window.node_rect(yaxis_box).expect("yaxis rect"),
        crosshair_v,
        crosshair_h,
        hover_y_pill,
    }
}

fn visible_splitters(window: &ui::app::Window, main_row: NodeId) -> Vec<NodeId> {
    let panes_stack = window.parent(main_row).expect("panes_stack");
    let mut out: Vec<NodeId> = window
        .children(panes_stack)
        .into_iter()
        .filter(|&n| {
            window.z_index(n) == 12
                && window.layout_style(n).is_some_and(|l| !l.is_display_none())
                && window
                    .node_rect(n)
                    .is_some_and(|r| r.size.width.value() > 100.0)
        })
        .collect();
    out.sort_by(|&a, &b| {
        let ya = window.node_rect(a).map_or(0.0, |r| r.origin.y.value());
        let yb = window.node_rect(b).map_or(0.0, |r| r.origin.y.value());
        ya.total_cmp(&yb)
    });
    out
}

fn find_hover_x_pill(window: &ui::app::Window, main_row: NodeId) -> NodeId {
    let panes_stack = window.parent(main_row).expect("panes_stack");
    let chart_region = window.parent(panes_stack).expect("chart_region");
    let xaxis_and_corner = window
        .children(chart_region)
        .into_iter()
        .find(|&n| {
            n != panes_stack
                && window.children(n).iter().any(|&c| {
                    window
                        .children(c)
                        .iter()
                        .any(|&gc| window.z_index(gc) == 10)
                })
        })
        .expect("xaxis_and_corner");
    let xaxis_row = window.children(xaxis_and_corner)[0];
    window
        .children(xaxis_row)
        .into_iter()
        .find(|&n| window.z_index(n) == 10)
        .expect("hover_x_pill")
}

fn find_pane_button(
    window: &ui::app::Window,
    label_needle: &str,
    pane_code: &str,
) -> Option<NodeId> {
    let main = inspect_pane(window, "Candlestick");
    let panes_stack = window.parent(main.row)?;
    let mut stack = vec![panes_stack];
    while let Some(id) = stack.pop() {
        if window.a11y_role(id) == Some(accesskit::Role::Button)
            && window
                .a11y_label(id)
                .is_some_and(|l| l.contains(label_needle))
            && window.a11y_value(id) == Some(pane_code)
            && window
                .layout_style(id)
                .is_some_and(|l| !l.is_display_none())
            && window
                .node_rect(id)
                .is_some_and(|r| r.size.width.value() > 1.0 && r.size.height.value() > 1.0)
        {
            return Some(id);
        }
        stack.extend(window.children(id));
    }
    None
}

fn region_changed_pixels(a: &RgbaImage, b: &RgbaImage, rect: LogicalRect, dpr: f32) -> usize {
    let x0 = ((rect.origin.x.value() * dpr).ceil() as u32 + 1).min(a.width);
    let y0 = ((rect.origin.y.value() * dpr).ceil() as u32 + 1).min(a.height);
    let x1 = (((rect.origin.x.value() + rect.size.width.value()) * dpr).floor() as u32)
        .saturating_sub(1)
        .min(a.width);
    let y1 = (((rect.origin.y.value() + rect.size.height.value()) * dpr).floor() as u32)
        .saturating_sub(1)
        .min(a.height);
    let mut diff = 0usize;
    for y in y0..y1 {
        for x in x0..x1 {
            if a.pixel_at(x, y) != b.pixel_at(x, y) {
                diff += 1;
            }
        }
    }
    diff
}

fn all_subplots_config() -> CandlestickTabConfig {
    let mut cfg = CandlestickTabConfig::default();
    cfg.indicator.vol.enabled = true;
    cfg.indicator.macd.enabled = true;
    cfg.indicator.rsi.enabled = true;
    cfg.indicator.kdj.enabled = true;
    cfg.sanitize();
    cfg
}

#[test]
fn layout_empty_tab_toolbars_visible_pane_header_clean_and_axis_corner_empty() {
    let _g = COUNTER_GATE.read().unwrap();
    let hub = Arc::new(MockCandlestickHub::new());
    let _sel = hub.setup_binance_btc(vec![Adjustment::None]);
    let mut h = build_loaded_harness(Arc::clone(&hub), None, CandlestickTabConfig::default());
    h.pump_frames(4, 16.6);

    let pane_id = h.primary_pane.clone();
    let chrome = h
        .manager
        .stage()
        .pane_chrome_nodes(&pane_id)
        .expect("chrome");
    assert_eq!(h.window().children(chrome.toolbar_slot).len(), 0);

    assert_contains_text(h.window(), "Select instrument");
    assert_contains_text(h.window(), "Indicators");
    assert_not_contains_text(h.window(), "Go to");
    assert_not_contains_text(h.window(), "Latest");
    assert_not_contains_text(h.window(), "Regular");
    assert_not_contains_text(h.window(), "Reset X");
    assert_not_contains_text(h.window(), "Reset Y");

    let sym_btn = find_node_by_a11y(h.window(), accesskit::Role::Button, "Select instrument")
        .expect("symbol selector button");
    h.click(
        sym_btn.x + sym_btn.width * 0.5,
        sym_btn.y + sym_btn.height * 0.5,
    );
    h.pump_frames(3, 16.6);
    assert_eq!(h.spy.picker_requests().len(), 1);
}

#[test]
fn full_render_wgpu_non_blank_no_overlap_and_hover_zero_base_rebuild() {
    let _g = COUNTER_GATE.write().unwrap();
    let hub = Arc::new(MockCandlestickHub::new());
    let sel = hub.setup_binance_btc(vec![Adjustment::None]);
    let candles = make_candles(120, 1_700_000_000_000, 60_000);
    hub.set_on_candles(move |_| Ok(candles.clone()));

    let mut h = build_loaded_harness(Arc::clone(&hub), Some(sel), CandlestickTabConfig::default());
    h.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t.starts_with("O "))
    });
    h.pump_until_idle(60);

    let img_before = h.readback();
    assert_not_blank(&img_before);
    assert_no_visible_text_overlap(h.window());

    let main = inspect_pane(h.window(), "Candlestick");
    assert_region_non_uniform(&img_before, main.plot_rect);

    let nodes_before = h.dom_nodes().len();
    let builds_before = base_chart_builds_total();
    h.hover(
        main.plot_rect.origin.x.value() + main.plot_rect.size.width.value() * 0.45,
        main.plot_rect.origin.y.value() + main.plot_rect.size.height.value() * 0.42,
    );
    h.hover(
        main.plot_rect.origin.x.value() + main.plot_rect.size.width.value() * 0.55,
        main.plot_rect.origin.y.value() + main.plot_rect.size.height.value() * 0.58,
    );
    let img_after = h.readback();

    assert_eq!(h.dom_nodes().len(), nodes_before);
    assert_eq!(base_chart_builds_total(), builds_before);
    assert_region_changed(&img_before, &img_after, main.plot_rect, 0.0005);
}

#[test]
fn per_pane_gpu_clipping_prevents_main_and_subplot_overflow_pixel_verified() {
    let _g = COUNTER_GATE.write().unwrap();
    let hub = Arc::new(MockCandlestickHub::new());
    let sel = hub.setup_binance_btc(vec![Adjustment::None]);
    let candles = make_candles(120, 1_700_000_000_000, 60_000);
    hub.set_on_candles(move |_| Ok(candles.clone()));

    let mut cfg = CandlestickTabConfig::default();
    cfg.indicator.vol.enabled = true;
    cfg.indicator.macd.enabled = true;
    cfg.indicator.rsi.enabled = true;
    let mut h = build_loaded_harness(Arc::clone(&hub), Some(sel), cfg);
    h.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t.starts_with("O "))
    });
    h.pump_until_idle(60);
    h.hover(4.0, 4.0);
    h.pump_until_idle(20);

    let dpr = h.window().scale().value().max(1.0);
    let main = inspect_pane(h.window(), "Candlestick");
    let vol = inspect_pane(h.window(), "VOL");
    let macd = inspect_pane(h.window(), "MACD");
    let rsi = inspect_pane(h.window(), "RSI");

    let img_before = h.readback();
    let main_yx = main.yaxis_rect.origin.x.value() + main.yaxis_rect.size.width.value() * 0.5;
    let main_yy = main.yaxis_rect.origin.y.value() + main.yaxis_rect.size.height.value() * 0.65;
    let pane_builds_before = pane_chart_builds_total();
    h.drag((main_yx, main_yy), (main_yx, main_yy - 180.0), 6);
    h.hover(4.0, 4.0);
    h.pump_until_idle(30);
    let img_after_main_zoom = h.readback();

    assert!(
        pane_chart_builds_total() > pane_builds_before,
        "dragging Main Y-axis must rebuild Main pane"
    );
    assert!(
        region_changed_pixels(&img_before, &img_after_main_zoom, main.plot_rect, dpr) > 50,
        "Main plot must visually update after Y-axis zoom"
    );
    assert_eq!(
        region_changed_pixels(&img_before, &img_after_main_zoom, vol.row_rect, dpr),
        0,
        "VOL pane must have zero overflow pixels when Main Y-axis is aggressively zoomed"
    );
    assert_eq!(
        region_changed_pixels(&img_before, &img_after_main_zoom, macd.row_rect, dpr),
        0,
        "MACD pane must have zero overflow pixels when Main Y-axis is aggressively zoomed"
    );
    assert_eq!(
        region_changed_pixels(&img_before, &img_after_main_zoom, rsi.row_rect, dpr),
        0,
        "RSI pane must have zero overflow pixels when Main Y-axis is aggressively zoomed"
    );

    let macd_yx = macd.yaxis_rect.origin.x.value() + macd.yaxis_rect.size.width.value() * 0.5;
    let macd_yy = macd.yaxis_rect.origin.y.value() + macd.yaxis_rect.size.height.value() * 0.65;
    h.drag((macd_yx, macd_yy), (macd_yx, macd_yy - 90.0), 6);
    h.hover(4.0, 4.0);
    h.pump_until_idle(30);
    let img_after_macd_zoom = h.readback();

    assert!(
        region_changed_pixels(
            &img_after_main_zoom,
            &img_after_macd_zoom,
            macd.row_rect,
            dpr
        ) > 20,
        "MACD pane must visually update when MACD Y-axis is zoomed"
    );
    assert_eq!(
        region_changed_pixels(
            &img_after_main_zoom,
            &img_after_macd_zoom,
            main.row_rect,
            dpr
        ),
        0,
        "Main pane must be unaffected when MACD Y-axis is zoomed"
    );
    assert_eq!(
        region_changed_pixels(
            &img_after_main_zoom,
            &img_after_macd_zoom,
            vol.row_rect,
            dpr
        ),
        0,
        "VOL pane must be unaffected when MACD Y-axis is zoomed"
    );
    assert_eq!(
        region_changed_pixels(
            &img_after_main_zoom,
            &img_after_macd_zoom,
            rsi.row_rect,
            dpr
        ),
        0,
        "RSI pane must be unaffected when MACD Y-axis is zoomed"
    );
}

#[test]
fn independent_yaxis_drag_wheel_double_click_auto_button_and_scoped_canvas_pan() {
    let _g = COUNTER_GATE.write().unwrap();
    let hub = Arc::new(MockCandlestickHub::new());
    let sel = hub.setup_binance_btc(vec![Adjustment::None]);
    let candles = make_candles(120, 1_700_000_000_000, 60_000);
    hub.set_on_candles(move |_| Ok(candles.clone()));

    let mut h = build_loaded_harness(Arc::clone(&hub), Some(sel), all_subplots_config());
    h.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t.starts_with("O "))
    });
    h.pump_until_idle(60);

    assert_not_contains_text(h.window(), "Reset Y");
    assert!(find_pane_button(h.window(), "Reset Y", "MAIN").is_none());
    assert!(find_pane_button(h.window(), "Reset Y", "VOL").is_none());
    assert!(find_pane_button(h.window(), "Reset Y", "RSI").is_none());

    let main = inspect_pane(h.window(), "Candlestick");
    let vol = inspect_pane(h.window(), "VOL");
    let rsi = inspect_pane(h.window(), "RSI");

    let main_yx = main.yaxis_rect.origin.x.value() + main.yaxis_rect.size.width.value() * 0.5;
    let main_yy = main.yaxis_rect.origin.y.value() + main.yaxis_rect.size.height.value() * 0.5;
    h.drag((main_yx, main_yy), (main_yx, main_yy + 60.0), 4);
    h.pump_frames(4, 16.6);
    assert_not_contains_text(h.window(), "Reset Y");
    let main_a = find_pane_button(h.window(), "Reset Y", "MAIN").expect("Main A button visible");
    assert!(find_pane_button(h.window(), "Reset Y", "VOL").is_none());
    assert!(find_pane_button(h.window(), "Reset Y", "RSI").is_none());

    let vol_yx = vol.yaxis_rect.origin.x.value() + vol.yaxis_rect.size.width.value() * 0.5;
    let vol_yy = vol.yaxis_rect.origin.y.value() + vol.yaxis_rect.size.height.value() * 0.5;
    let builds_before_wheel = pane_chart_builds_total();
    h.wheel_px(vol_yx, vol_yy, 0.0, 24.0, Modifiers::empty());
    h.pump_frames(3, 16.6);
    assert_eq!(
        pane_chart_builds_total() - builds_before_wheel,
        1,
        "wheeling VOL Y-axis must rebuild only 1 pane"
    );
    assert!(find_pane_button(h.window(), "Reset Y", "VOL").is_some());

    let rsi_yx = rsi.yaxis_rect.origin.x.value() + rsi.yaxis_rect.size.width.value() * 0.5;
    let rsi_yy = rsi.yaxis_rect.origin.y.value() + rsi.yaxis_rect.size.height.value() * 0.5;
    h.drag((rsi_yx, rsi_yy), (rsi_yx, rsi_yy - 70.0), 4);
    h.pump_frames(4, 16.6);
    assert!(find_pane_button(h.window(), "Reset Y", "RSI").is_some());

    let dpr = h.window().scale().value().max(1.0);
    h.hover(4.0, 4.0);
    h.pump_until_idle(20);
    let before_main_pan = h.readback();
    let mp_x = main.plot_rect.origin.x.value() + main.plot_rect.size.width.value() * 0.5;
    let mp_y = main.plot_rect.origin.y.value() + main.plot_rect.size.height.value() * 0.5;
    h.drag((mp_x, mp_y), (mp_x, mp_y + 45.0), 4);
    h.hover(4.0, 4.0);
    h.pump_until_idle(20);
    let after_main_pan = h.readback();
    assert!(
        region_changed_pixels(&before_main_pan, &after_main_pan, main.plot_rect, dpr) > 30,
        "vertical drag in manual Main pane must pan Main Y"
    );
    assert_eq!(
        region_changed_pixels(&before_main_pan, &after_main_pan, rsi.row_rect, dpr),
        0,
        "vertical drag in Main pane must not shift manual RSI pane"
    );

    h.double_click(rsi_yx, rsi_yy);
    h.pump_frames(4, 16.6);
    assert!(find_pane_button(h.window(), "Reset Y", "RSI").is_none());
    assert!(find_pane_button(h.window(), "Reset Y", "MAIN").is_some());
    assert!(find_pane_button(h.window(), "Reset Y", "VOL").is_some());

    h.click_node(main_a);
    h.pump_frames(4, 16.6);
    assert!(find_pane_button(h.window(), "Reset Y", "MAIN").is_none());
    assert!(find_pane_button(h.window(), "Reset Y", "VOL").is_some());

    h.double_click(vol_yx, vol_yy);
    h.pump_frames(4, 16.6);
    assert!(find_pane_button(h.window(), "Reset Y", "VOL").is_none());
}

#[test]
fn full_width_splitter_hover_hides_all_crosshair_and_resizes_only_adjacent_panes() {
    let _g = COUNTER_GATE.read().unwrap();
    let hub = Arc::new(MockCandlestickHub::new());
    let sel = hub.setup_binance_btc(vec![Adjustment::None]);
    let candles = make_candles(120, 1_700_000_000_000, 60_000);
    hub.set_on_candles(move |_| Ok(candles.clone()));

    let mut h = build_loaded_harness(Arc::clone(&hub), Some(sel), all_subplots_config());
    h.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t.starts_with("O "))
    });
    h.pump_until_idle(60);

    let main = inspect_pane(h.window(), "Candlestick");
    let vol = inspect_pane(h.window(), "VOL");
    let macd = inspect_pane(h.window(), "MACD");
    let rsi = inspect_pane(h.window(), "RSI");
    let kdj = inspect_pane(h.window(), "KDJ");
    let hover_x_pill = find_hover_x_pill(h.window(), main.row);

    h.hover(
        main.plot_rect.origin.x.value() + main.plot_rect.size.width.value() * 0.4,
        main.plot_rect.origin.y.value() + main.plot_rect.size.height.value() * 0.5,
    );
    h.pump_frames(2, 16.6);

    for p in [&main, &vol, &macd, &rsi, &kdj] {
        assert!(
            h.window().node_motion(p.crosshair_v).opacity.unwrap_or(0.0) > 0.9,
            "vertical crosshair must synchronize across all panes"
        );
    }
    assert!(
        h.window()
            .node_motion(main.crosshair_h)
            .opacity
            .unwrap_or(0.0)
            > 0.9
    );
    assert!(
        h.window()
            .node_motion(main.hover_y_pill)
            .opacity
            .unwrap_or(0.0)
            > 0.9
    );
    assert!(h.window().node_motion(hover_x_pill).opacity.unwrap_or(0.0) > 0.9);
    for p in [&vol, &macd, &rsi, &kdj] {
        assert!(h.window().node_motion(p.crosshair_h).opacity.unwrap_or(0.0) < 0.05);
        assert!(
            h.window()
                .node_motion(p.hover_y_pill)
                .opacity
                .unwrap_or(0.0)
                < 0.05
        );
    }

    let splitters = visible_splitters(h.window(), main.row);
    assert_eq!(splitters.len(), 4);
    let split0_rect = h.window().node_rect(splitters[0]).expect("split0 rect");
    let full_row_w = main.row_rect.size.width.value();
    assert!(
        (split0_rect.size.width.value() - full_row_w).abs() < 2.0,
        "splitter must span full row width (plot + Y-axis): got {} vs {}",
        split0_rect.size.width.value(),
        full_row_w
    );

    let plot_side_pt = LogicalPoint::new(
        px(split0_rect.origin.x.value() + main.plot_rect.size.width.value() * 0.5),
        px(split0_rect.origin.y.value() + split0_rect.size.height.value() * 0.5),
    );
    h.hover(plot_side_pt.x.value(), plot_side_pt.y.value());
    h.pump_frames(10, 16.6);
    let accent0 = h.window().children(splitters[0])[1];
    assert!(h.window().node_motion(accent0).opacity.unwrap_or(0.0) > 0.5);
    for p in [&main, &vol, &macd, &rsi, &kdj] {
        assert!(h.window().node_motion(p.crosshair_v).opacity.unwrap_or(0.0) < 0.05);
        assert!(h.window().node_motion(p.crosshair_h).opacity.unwrap_or(0.0) < 0.05);
        assert!(
            h.window()
                .node_motion(p.hover_y_pill)
                .opacity
                .unwrap_or(0.0)
                < 0.05
        );
    }
    assert!(h.window().node_motion(hover_x_pill).opacity.unwrap_or(0.0) < 0.05);

    let yaxis_side_pt = LogicalPoint::new(
        px(main.yaxis_rect.origin.x.value() + main.yaxis_rect.size.width.value() * 0.5),
        plot_side_pt.y,
    );
    h.hover(yaxis_side_pt.x.value(), yaxis_side_pt.y.value());
    h.pump_frames(6, 16.6);
    assert!(h.window().node_motion(accent0).opacity.unwrap_or(0.0) > 0.5);
    assert!(h.window().node_motion(hover_x_pill).opacity.unwrap_or(0.0) < 0.05);

    let main_h_before = main.row_rect.size.height.value();
    let vol_h_before = vol.row_rect.size.height.value();
    let macd_h_before = macd.row_rect.size.height.value();
    let rsi_h_before = rsi.row_rect.size.height.value();
    let kdj_h_before = kdj.row_rect.size.height.value();

    let split1_rect = h.window().node_rect(splitters[1]).expect("split1 rect");
    let s1x = split1_rect.origin.x.value() + split1_rect.size.width.value() * 0.5;
    let s1y = split1_rect.origin.y.value() + split1_rect.size.height.value() * 0.5;
    h.drag((s1x, s1y), (s1x, s1y + 28.0), 4);
    h.pump_frames(6, 16.6);

    let main_after = inspect_pane(h.window(), "Candlestick");
    let vol_after = inspect_pane(h.window(), "VOL");
    let macd_after = inspect_pane(h.window(), "MACD");
    let rsi_after = inspect_pane(h.window(), "RSI");
    let kdj_after = inspect_pane(h.window(), "KDJ");

    assert!(
        vol_after.row_rect.size.height.value() > vol_h_before + 10.0,
        "VOL height should increase when dragging divider between VOL and MACD downward"
    );
    assert!(
        macd_after.row_rect.size.height.value() < macd_h_before - 10.0,
        "MACD height should decrease when dragging divider between VOL and MACD downward"
    );
    assert!(
        (main_after.row_rect.size.height.value() - main_h_before).abs() <= 1.0,
        "Main height must stay invariant when dragging VOL/MACD divider"
    );
    assert!(
        (rsi_after.row_rect.size.height.value() - rsi_h_before).abs() <= 1.0,
        "RSI height must stay invariant when dragging VOL/MACD divider"
    );
    assert!(
        (kdj_after.row_rect.size.height.value() - kdj_h_before).abs() <= 1.0,
        "KDJ height must stay invariant when dragging VOL/MACD divider"
    );
}

#[test]
fn pane_top_right_actions_reorder_close_persistence_and_hover_crosshair_suppression() {
    let _g = COUNTER_GATE.read().unwrap();
    let hub = Arc::new(MockCandlestickHub::new());
    let sel = hub.setup_binance_btc(vec![Adjustment::None]);
    let candles = make_candles(120, 1_700_000_000_000, 60_000);
    hub.set_on_candles(move |_| Ok(candles.clone()));

    let mut cfg = CandlestickTabConfig::default();
    cfg.indicator.vol.enabled = true;
    cfg.indicator.macd.enabled = true;
    cfg.indicator.rsi.enabled = true;
    cfg.indicator.kdj.enabled = false;
    let mut h = build_loaded_harness(Arc::clone(&hub), Some(sel), cfg);
    h.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t.starts_with("O "))
    });
    h.pump_until_idle(60);

    let main = inspect_pane(h.window(), "Candlestick");
    let vol = inspect_pane(h.window(), "VOL");
    let macd = inspect_pane(h.window(), "MACD");
    let rsi = inspect_pane(h.window(), "RSI");
    let hover_x_pill = find_hover_x_pill(h.window(), main.row);

    assert!(find_pane_button(h.window(), "Move pane up", "MAIN").is_none());
    assert!(find_pane_button(h.window(), "Close pane", "MAIN").is_none());
    assert!(find_pane_button(h.window(), "Move pane up", "VOL").is_none());
    assert!(find_pane_button(h.window(), "Move pane down", "RSI").is_none());

    h.hover(
        macd.plot_rect.origin.x.value() + macd.plot_rect.size.width.value() * 0.5,
        macd.plot_rect.origin.y.value() + macd.plot_rect.size.height.value() * 0.5,
    );
    h.pump_frames(3, 16.6);
    assert!(
        h.window()
            .node_motion(macd.crosshair_h)
            .opacity
            .unwrap_or(0.0)
            > 0.9
    );

    let macd_up =
        find_pane_button(h.window(), "Move pane up", "MACD").expect("MACD move-up button");
    let macd_up_rect = h.window().node_rect(macd_up).expect("macd up rect");
    h.hover(
        macd_up_rect.origin.x.value() + macd_up_rect.size.width.value() * 0.5,
        macd_up_rect.origin.y.value() + macd_up_rect.size.height.value() * 0.5,
    );
    h.pump_frames(3, 16.6);
    assert!(
        h.window()
            .node_motion(macd.crosshair_h)
            .opacity
            .unwrap_or(0.0)
            < 0.05,
        "hovering pane top-right action bar must hide crosshair"
    );
    assert!(
        h.window()
            .node_motion(macd.hover_y_pill)
            .opacity
            .unwrap_or(0.0)
            < 0.05
    );
    assert!(h.window().node_motion(hover_x_pill).opacity.unwrap_or(0.0) < 0.05);
    assert!(
        find_pane_button(h.window(), "Move pane up", "MACD").is_some(),
        "action bar must stay visible while hovered"
    );

    h.click_node(macd_up);
    h.pump_frames(6, 16.6);
    let vol_after_up = inspect_pane(h.window(), "VOL");
    let macd_after_up = inspect_pane(h.window(), "MACD");
    assert!(
        macd_after_up.row_rect.origin.y.value() < vol_after_up.row_rect.origin.y.value(),
        "MACD must move above VOL after clicking Move pane up"
    );

    let rsi_y_x = rsi.yaxis_rect.origin.x.value() + rsi.yaxis_rect.size.width.value() * 0.5;
    let rsi_y_y = rsi.yaxis_rect.origin.y.value() + rsi.yaxis_rect.size.height.value() * 0.5;
    h.drag((rsi_y_x, rsi_y_y), (rsi_y_x, rsi_y_y - 40.0), 3);
    h.pump_frames(3, 16.6);
    let rsi_reset_btn = find_pane_button(h.window(), "Reset Y", "RSI").expect("RSI reset Y button");

    h.hover(
        rsi.plot_rect.origin.x.value() + rsi.plot_rect.size.width.value() * 0.5,
        rsi.plot_rect.origin.y.value() + rsi.plot_rect.size.height.value() * 0.5,
    );
    h.pump_frames(3, 16.6);
    let rsi_close = find_pane_button(h.window(), "Close pane", "RSI").expect("RSI close button");
    let rsi_reset_panel = h.window().parent(rsi_reset_btn).expect("reset panel");
    let rsi_actions_panel = h.window().parent(rsi_close).expect("actions panel");
    let reset_panel_rect = h
        .window()
        .node_rect(rsi_reset_panel)
        .expect("reset panel rect");
    let actions_panel_rect = h
        .window()
        .node_rect(rsi_actions_panel)
        .expect("actions panel rect");
    assert!(
        (reset_panel_rect.size.width.value() - reset_panel_rect.size.height.value()).abs() <= 0.5,
        "reset Y toolbar panel must be square: {:?}",
        reset_panel_rect.size
    );
    assert!(
        (reset_panel_rect.size.height.value() - actions_panel_rect.size.height.value()).abs()
            <= 0.5,
        "reset Y panel height must match hover actions panel height"
    );
    assert_eq!(
        h.window().visual_style(rsi_reset_panel),
        h.window().visual_style(rsi_actions_panel),
        "reset Y panel visual appearance must match left actions toolbar panel"
    );
    let rsi_up = find_pane_button(h.window(), "Move pane up", "RSI").expect("RSI move-up button");
    let close_icon = h.window().children(rsi_close)[0];
    let up_icon = h.window().children(rsi_up)[0];
    assert_eq!(
        h.window().state_style(close_icon).map(|s| s.hover),
        h.window().state_style(up_icon).map(|s| s.hover),
        "close (trash) button must use the same non-danger hover tint as move up/down"
    );
    h.click_node(rsi_close);
    h.pump_frames(6, 16.6);
    assert!(find_node_by_a11y(h.window(), accesskit::Role::Canvas, "RSI").is_none());
    assert!(find_pane_button(h.window(), "Reset Y", "RSI").is_none());

    let snapshot = h.manager.snapshot_document();
    let json = serde_json::to_string(&snapshot).expect("serialize doc");
    let reloaded: widget::persistence::WorkspacesDocument =
        serde_json::from_str(&json).expect("deserialize doc");
    if let widget::persistence::WorkspaceLayout::Pane { pane } = &reloaded.entries[0].layout
        && let widget::persistence::PaneContentSpec::TabbedWidget { tabs, .. } = &pane.content
    {
        let decoded: CandlestickTabConfig = tabs[0].config.as_ref().unwrap().decode().unwrap();
        assert_eq!(decoded.subplot_order.0[0], IndicatorKind::Macd);
        assert_eq!(decoded.subplot_order.0[1], IndicatorKind::Vol);
        assert!(!decoded.indicator.rsi.enabled);
    } else {
        panic!("expected tabbed candlestick pane");
    }
    let _ = vol;
}

#[test]
fn subplot_latest_value_badges_render_without_overlap_and_cull_offscreen() {
    let _g = COUNTER_GATE.read().unwrap();
    let hub = Arc::new(MockCandlestickHub::new());
    let sel = hub.setup_binance_btc(vec![Adjustment::None]);
    let candles = make_candles(120, 1_700_000_000_000, 60_000);
    hub.set_on_candles(move |_| Ok(candles.clone()));

    let mut h = build_loaded_harness(Arc::clone(&hub), Some(sel), all_subplots_config());
    h.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t.starts_with("O "))
    });
    h.pump_until_idle(60);

    assert_no_visible_text_overlap(h.window());

    let count_visible_sub_badges = |win: &ui::app::Window, label: &str| -> usize {
        let p = inspect_pane(win, label);
        win.children(p.yaxis_box)
            .into_iter()
            .filter(|&n| {
                win.z_index(n) == 6 && win.layout_style(n).is_some_and(|l| !l.is_display_none())
            })
            .count()
    };

    assert_eq!(count_visible_sub_badges(h.window(), "VOL"), 1);
    assert!(count_visible_sub_badges(h.window(), "MACD") >= 1);
    assert!(count_visible_sub_badges(h.window(), "RSI") >= 1);
    assert!(count_visible_sub_badges(h.window(), "KDJ") >= 1);

    h.resize(960.0, 480.0);
    h.pump_until_idle(40);
    assert_no_visible_text_overlap(h.window());

    let rsi = inspect_pane(h.window(), "RSI");
    let rsi_yx = rsi.yaxis_rect.origin.x.value() + rsi.yaxis_rect.size.width.value() * 0.5;
    let rsi_yy = rsi.yaxis_rect.origin.y.value() + rsi.yaxis_rect.size.height.value() * 0.5;
    h.drag((rsi_yx, rsi_yy), (rsi_yx, rsi_yy - 160.0), 4);
    h.pump_frames(4, 16.6);
    let rp_x = rsi.plot_rect.origin.x.value() + rsi.plot_rect.size.width.value() * 0.5;
    let rp_y = rsi.plot_rect.origin.y.value() + rsi.plot_rect.size.height.value() * 0.5;
    h.drag((rp_x, rp_y), (rp_x, rp_y + 240.0), 6);
    h.pump_frames(4, 16.6);
    assert_eq!(
        count_visible_sub_badges(h.window(), "RSI"),
        0,
        "subplot latest-value badges must hide when scrolled outside visible Y range"
    );
}

#[test]
fn state_lifecycle_price_scale_timeframe_and_tab_warm_cache() {
    let _g = COUNTER_GATE.read().unwrap();
    let hub = Arc::new(MockCandlestickHub::new());
    let sel = hub.setup_binance_btc(vec![Adjustment::None]);
    let candles = make_candles(120, 1_700_000_000_000, 60_000);
    hub.set_on_candles(move |_| Ok(candles.clone()));

    let mut h = build_loaded_harness(Arc::clone(&hub), Some(sel.clone()), all_subplots_config());
    h.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t.starts_with("O "))
    });
    h.pump_until_idle(40);

    let main = inspect_pane(h.window(), "Candlestick");
    let macd = inspect_pane(h.window(), "MACD");
    h.wheel_px(
        main.yaxis_rect.origin.x.value() + 20.0,
        main.yaxis_rect.origin.y.value() + 30.0,
        0.0,
        24.0,
        Modifiers::empty(),
    );
    h.wheel_px(
        macd.yaxis_rect.origin.x.value() + 20.0,
        macd.yaxis_rect.origin.y.value() + 20.0,
        0.0,
        24.0,
        Modifiers::empty(),
    );
    h.pump_frames(4, 16.6);
    assert!(find_pane_button(h.window(), "Reset Y", "MAIN").is_some());
    assert!(find_pane_button(h.window(), "Reset Y", "MACD").is_some());

    h.click_a11y(accesskit::Role::ComboBox, "Price scale");
    h.pump_frames(3, 16.6);
    let log_item =
        find_node_by_a11y(h.window(), accesskit::Role::ListBoxOption, "Logarithmic").expect("Log");
    h.click(
        log_item.x + log_item.width * 0.5,
        log_item.y + log_item.height * 0.5,
    );
    h.pump_frames(4, 16.6);
    assert!(
        find_pane_button(h.window(), "Reset Y", "MAIN").is_none(),
        "switching price scale resets Main Y only"
    );
    assert!(
        find_pane_button(h.window(), "Reset Y", "MACD").is_some(),
        "switching price scale preserves subplot manual Y"
    );

    let pane_id = h.primary_pane.clone();
    let add_btn = {
        let chrome = h
            .manager
            .stage()
            .pane_chrome_nodes(&pane_id)
            .expect("chrome");
        *h.window()
            .children(chrome.left_slot)
            .last()
            .expect("add tab btn")
    };
    h.click_node(add_btn);
    h.pump_frames(4, 16.6);
    let first_tab_btn = {
        let chrome = h
            .manager
            .stage()
            .pane_chrome_nodes(&pane_id)
            .expect("chrome");
        h.window().children(chrome.left_slot)[0]
    };
    h.click_node(first_tab_btn);
    h.pump_frames(6, 16.6);
    assert!(
        find_pane_button(h.window(), "Reset Y", "MACD").is_some(),
        "switching tabs must restore per-pane manual Y via warm cache"
    );

    h.click_text("15m");
    h.pump_frames(6, 16.6);
    assert!(
        find_pane_button(h.window(), "Reset Y", "MACD").is_none(),
        "switching timeframe must reset all panes manual Y"
    );
    let _ = sel;
}

#[test]
fn timeframe_quick_switch_full_menu_and_conditional_adjustment() {
    let _g = COUNTER_GATE.read().unwrap();
    let hub = Arc::new(MockCandlestickHub::new());
    let sel = hub.setup_binance_btc(vec![Adjustment::None, Adjustment::Forward]);
    let last_tf = Arc::new(Mutex::new(TimeFrame::Minute1));
    let last_adj = Arc::new(Mutex::new(Adjustment::None));
    let tf_rec = Arc::clone(&last_tf);
    let adj_rec = Arc::clone(&last_adj);
    hub.set_on_candles(move |q| {
        *tf_rec.lock().unwrap() = q.timeframe;
        *adj_rec.lock().unwrap() = q.adjustment;
        Ok(make_candles(60, 1_700_000_000_000, 60_000))
    });

    let mut h = build_loaded_harness(Arc::clone(&hub), Some(sel), CandlestickTabConfig::default());
    h.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t.starts_with("O "))
    });

    assert_contains_text(h.window(), "No adjustment");
    h.click_text("15m");
    h.pump_until(Duration::from_secs(2), |_| {
        *last_tf.lock().unwrap() == TimeFrame::Minute15
    });
    assert_contains_text(h.window(), "15m");

    h.click_a11y(accesskit::Role::ComboBox, "Candlestick interval");
    h.pump_frames(3, 16.6);
    assert_has_a11y_role(h.window(), accesskit::Role::ListBox, "options");
    let h4 = find_node_by_a11y(h.window(), accesskit::Role::ListBoxOption, "4H")
        .expect("4H select option");
    h.click(h4.x + h4.width * 0.5, h4.y + h4.height * 0.5);
    h.pump_until(Duration::from_secs(2), |_| {
        *last_tf.lock().unwrap() == TimeFrame::Hour4
    });

    h.click_text("No adjustment");
    h.pump_frames(3, 16.6);
    let fwd = find_node_by_a11y(
        h.window(),
        accesskit::Role::ListBoxOption,
        "Forward adjusted",
    )
    .expect("Forward adjusted select option");
    h.click(fwd.x + fwd.width * 0.5, fwd.y + fwd.height * 0.5);
    h.pump_until(Duration::from_secs(2), |_| {
        *last_adj.lock().unwrap() == Adjustment::Forward
    });
}

#[test]
fn duplicate_symbol_tabs_isolation_and_restart_template_inheritance() {
    let _g = COUNTER_GATE.read().unwrap();
    let hub = Arc::new(MockCandlestickHub::new());
    let sel = hub.setup_binance_btc(vec![Adjustment::None]);
    hub.set_on_candles(|_| Ok(make_candles(60, 1_700_000_000_000, 60_000)));

    let mut h = build_loaded_harness(
        Arc::clone(&hub),
        Some(sel.clone()),
        CandlestickTabConfig::default(),
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t.starts_with("O "))
    });

    let pane_id = h.primary_pane.clone();
    let add_btn = {
        let chrome = h
            .manager
            .stage()
            .pane_chrome_nodes(&pane_id)
            .expect("chrome");
        *h.window()
            .children(chrome.left_slot)
            .last()
            .expect("add tab btn")
    };
    h.click_node(add_btn);
    h.pump_frames(4, 16.6);
    h.spy.queue_picker_selection(sel.clone());
    let sym_btn = find_node_by_a11y(h.window(), accesskit::Role::Button, "Select instrument")
        .expect("sym btn");
    h.click(
        sym_btn.x + sym_btn.width * 0.5,
        sym_btn.y + sym_btn.height * 0.5,
    );
    h.pump_frames(4, 16.6);

    h.click_text("4H");
    h.pump_frames(4, 16.6);

    h.click_a11y(accesskit::Role::ComboBox, "Price scale");
    h.pump_frames(3, 16.6);
    let log_item =
        find_node_by_a11y(h.window(), accesskit::Role::ListBoxOption, "Logarithmic").expect("Log");
    h.click(
        log_item.x + log_item.width * 0.5,
        log_item.y + log_item.height * 0.5,
    );
    h.pump_frames(4, 16.6);

    h.click_a11y(accesskit::Role::ComboBox, "Time zone");
    h.pump_frames(3, 16.6);
    let utc8 =
        find_node_by_a11y(h.window(), accesskit::Role::ListBoxOption, "Shanghai").expect("UTC+8");
    h.click(utc8.x + utc8.width * 0.5, utc8.y + utc8.height * 0.5);
    h.pump_frames(4, 16.6);

    let add_btn_2 = {
        let chrome = h
            .manager
            .stage()
            .pane_chrome_nodes(&pane_id)
            .expect("chrome");
        *h.window()
            .children(chrome.left_slot)
            .last()
            .expect("add tab btn")
    };
    h.click_node(add_btn_2);
    h.pump_frames(4, 16.6);
    h.spy.queue_picker_selection(sel.clone());
    let sym_btn_2 = find_node_by_a11y(h.window(), accesskit::Role::Button, "Select instrument")
        .expect("sym btn 2");
    h.click(
        sym_btn_2.x + sym_btn_2.width * 0.5,
        sym_btn_2.y + sym_btn_2.height * 0.5,
    );
    h.pump_frames(4, 16.6);

    let snapshot = h.manager.snapshot_document();
    let json = serde_json::to_string(&snapshot).expect("serialize doc");
    let reloaded_doc: widget::persistence::WorkspacesDocument =
        serde_json::from_str(&json).expect("deserialize doc");
    assert!(
        reloaded_doc
            .widget_defaults
            .contains_key(CandlestickWidget::DESCRIPTOR.id.as_str())
    );

    let active_entry = &reloaded_doc.entries[0];
    if let widget::persistence::WorkspaceLayout::Pane { pane } = &active_entry.layout
        && let widget::persistence::PaneContentSpec::TabbedWidget { tabs, .. } = &pane.content
    {
        assert_eq!(tabs.len(), 3);
        let cfg0: CandlestickTabConfig = tabs[0].config.as_ref().unwrap().decode().unwrap();
        let cfg1: CandlestickTabConfig = tabs[1].config.as_ref().unwrap().decode().unwrap();
        let cfg2: CandlestickTabConfig = tabs[2].config.as_ref().unwrap().decode().unwrap();
        assert_eq!(cfg0.timeframe, TimeFrame::Minute1);
        assert_eq!(cfg0.price_scale, PriceScaleMode::Linear);
        assert_eq!(cfg0.time_zone, ChartTimeZone::Local);
        assert_eq!(cfg1.timeframe, TimeFrame::Hour4);
        assert_eq!(cfg1.price_scale, PriceScaleMode::Log);
        assert_eq!(cfg1.time_zone, ChartTimeZone::UtcOffsetHours(8));
        assert_eq!(cfg2.timeframe, TimeFrame::Hour4);
        assert_eq!(cfg2.price_scale, PriceScaleMode::Log);
        assert_eq!(cfg2.time_zone, ChartTimeZone::UtcOffsetHours(8));
    } else {
        panic!("expected tabbed candlestick pane");
    }

    let mut fresh_reg = WidgetRegistry::new();
    fresh_reg.register_tabbed::<CandlestickWidget>().unwrap();
    let fresh_ws = widget::persistence::WorkspaceId::generate();
    let fresh_doc = widget::persistence::WorkspacesDocument {
        schema_version: widget::persistence::WORKSPACES_SCHEMA_VERSION,
        active: Some(fresh_ws.clone()),
        entries: vec![widget::persistence::WorkspaceEntry {
            id: fresh_ws,
            name: SmolStr::new_static("Restarted"),
            layout: widget::persistence::WorkspaceLayout::Pane {
                pane: widget::persistence::PaneSpec {
                    id: PaneId::generate(),
                    content: widget::persistence::PaneContentSpec::TabbedWidget {
                        widget_id: SmolStr::new(CandlestickWidget::DESCRIPTOR.id.as_str()),
                        tabs: Vec::new(),
                        active_tab: 0,
                    },
                    follow_group: None,
                },
            },
        }],
        widget_defaults: reloaded_doc.widget_defaults,
    };
    let hub2 = Arc::clone(&hub);
    let mut h2 = WidgetTestHarness::for_workspace(
        fresh_reg,
        fresh_doc,
        LogicalSize::new(px(1280.0), px(800.0)),
        HeadlessBackend::WgpuAuto,
        move |_, services, _| {
            services.insert::<dyn CatalogReader>(Arc::clone(&hub2) as Arc<dyn CatalogReader>);
            services.insert::<dyn MarketDataSource>(Arc::clone(&hub2) as Arc<dyn MarketDataSource>);
        },
    );
    h2.pump_frames(4, 16.6);
    assert_not_contains_text(h2.window(), "Logarithmic");
    h2.spy.queue_picker_selection(sel);
    let sym_restarted =
        find_node_by_a11y(h2.window(), accesskit::Role::Button, "Select instrument")
            .expect("restarted symbol picker");
    h2.click(
        sym_restarted.x + sym_restarted.width * 0.5,
        sym_restarted.y + sym_restarted.height * 0.5,
    );
    h2.pump_frames(6, 16.6);
    assert_contains_text(h2.window(), "Logarithmic");
    assert_contains_text(h2.window(), "UTC+8");
}

#[test]
fn indicator_modal_search_checkbox_edit_reset_and_escape() {
    let _g = COUNTER_GATE.read().unwrap();
    let hub = Arc::new(MockCandlestickHub::new());
    let sel = hub.setup_binance_btc(vec![Adjustment::None]);
    hub.set_on_candles(|_| Ok(make_candles(80, 1_700_000_000_000, 60_000)));

    let mut h = build_loaded_harness(Arc::clone(&hub), Some(sel), CandlestickTabConfig::default());
    h.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t.starts_with("O "))
    });
    h.pump_until_idle(60);

    let main_before = inspect_pane(h.window(), "Candlestick");
    let stack = h.window().parent(main_before.row).expect("panes_stack");
    let stack_rect = h.window().node_rect(stack).expect("stack rect");
    let img_before = h.readback();

    h.click_a11y(accesskit::Role::Button, "Indicators");
    h.pump_frames(4, 16.6);
    assert_has_a11y_role(h.window(), accesskit::Role::Dialog, "Chart settings");
    assert_contains_text(h.window(), "Chart settings");
    assert_contains_text(h.window(), "MACD");
    assert_contains_text(h.window(), "KDJ");
    assert_contains_text(h.window(), "RSI");

    let macd_cb =
        find_node_by_a11y(h.window(), accesskit::Role::CheckBox, "MACD").expect("MACD checkbox");
    h.click(
        macd_cb.x + macd_cb.width * 0.5,
        macd_cb.y + macd_cb.height * 0.5,
    );
    h.pump_frames(4, 16.6);

    let search = find_node_by_a11y(h.window(), accesskit::Role::TextInput, "Search indicators")
        .expect("search input");
    h.click(
        search.x + search.width * 0.5,
        search.y + search.height * 0.5,
    );
    h.type_text("kd");
    h.pump_frames(4, 16.6);
    assert_contains_text(h.window(), "KDJ");
    assert!(find_node_by_a11y(h.window(), accesskit::Role::CheckBox, "MACD").is_none());

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    assert!(find_node_by_a11y(h.window(), accesskit::Role::Dialog, "Chart settings").is_none());

    let img_after = h.readback();
    assert_region_changed(&img_before, &img_after, stack_rect, 0.002);
    assert_contains_text(h.window(), "MACD(12,26,9)");
}

#[test]
fn goto_popover_validation_remote_jump_and_go_to_latest() {
    let _g = COUNTER_GATE.read().unwrap();
    let hub = Arc::new(MockCandlestickHub::new());
    let sel = hub.setup_binance_btc(vec![Adjustment::None]);
    let base_ts = 1_700_000_000_000i64;
    let remote_hits = Arc::new(AtomicUsize::new(0));
    let hits_clone = Arc::clone(&remote_hits);
    hub.set_on_candles(move |q| {
        if let Some(start) = q.start {
            hits_clone.fetch_add(1, Ordering::Relaxed);
            Ok(make_candles(100, start.as_i64(), 60_000))
        } else {
            Ok(make_candles(100, base_ts, 60_000))
        }
    });

    let cfg = CandlestickTabConfig {
        time_zone: ChartTimeZone::UtcOffsetHours(0),
        ..CandlestickTabConfig::default()
    };
    let mut h = build_loaded_harness(Arc::clone(&hub), Some(sel), cfg);
    h.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t.starts_with("O "))
    });

    h.click_text("Go to");
    h.pump_frames(4, 16.6);
    assert_contains_text(h.window(), "Go to Date & Time");

    h.click_text("1W ago");
    h.pump_until(Duration::from_secs(3), |_| {
        remote_hits.load(Ordering::Relaxed) >= 1
    });

    h.click_text("Latest");
    h.pump_frames(6, 16.6);
    assert_contains_text(h.window(), "O ");
}

#[test]
fn axis_drag_conditional_reset_x_button_and_older_prefetch() {
    let _g = COUNTER_GATE.read().unwrap();
    let hub = Arc::new(MockCandlestickHub::new());
    let sel = hub.setup_binance_btc(vec![Adjustment::None]);
    let base_ts = 1_700_000_000_000i64;
    let older_hits = Arc::new(AtomicUsize::new(0));
    let older_rec = Arc::clone(&older_hits);
    hub.set_on_candles(move |q| {
        if let Some(end) = q.end {
            older_rec.fetch_add(1, Ordering::Relaxed);
            Ok(make_candles(80, end.as_i64() - 80 * 60_000, 60_000))
        } else {
            Ok(make_candles(100, base_ts, 60_000))
        }
    });

    let mut h = build_loaded_harness(Arc::clone(&hub), Some(sel), CandlestickTabConfig::default());
    h.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t.starts_with("O "))
    });
    h.pump_until_idle(60);

    assert_not_contains_text(h.window(), "Reset X");
    assert_not_contains_text(h.window(), "Reset Y");

    let main = inspect_pane(h.window(), "Candlestick");
    let panes_stack = h.window().parent(main.row).expect("panes_stack");
    let stack_rect = h.window().node_rect(panes_stack).expect("stack_rect");

    let xaxis_x = main.plot_rect.origin.x.value() + main.plot_rect.size.width.value() * 0.5;
    let xaxis_y = stack_rect.origin.y.value() + stack_rect.size.height.value() + 10.0;
    h.drag((xaxis_x, xaxis_y), (xaxis_x - 90.0, xaxis_y), 6);
    h.pump_frames(4, 16.6);
    assert_contains_text(h.window(), "Reset X");
    h.click_text("Reset X");
    h.pump_frames(4, 16.6);
    assert_not_contains_text(h.window(), "Reset X");

    h.drag(
        (
            main.plot_rect.origin.x.value() + 80.0,
            main.plot_rect.origin.y.value() + main.plot_rect.size.height.value() * 0.5,
        ),
        (
            main.plot_rect.origin.x.value() + main.plot_rect.size.width.value() - 40.0,
            main.plot_rect.origin.y.value() + main.plot_rect.size.height.value() * 0.5,
        ),
        8,
    );
    h.pump_until(Duration::from_secs(3), |_| {
        older_hits.load(Ordering::Relaxed) >= 1
    });

    let _ = find_node_by_text(h.window(), "O ");
}

#[test]
fn live_ticker_fusion_canvas_grabbing_and_splitter_hover_drag() {
    let _g = COUNTER_GATE.read().unwrap();
    let hub = Arc::new(MockCandlestickHub::new());
    let sel = hub.setup_binance_btc(vec![Adjustment::None]);
    let base_ts = 1_700_000_000_000i64;
    let candles = make_candles(80, base_ts, 60_000);
    let last_ts = candles.last().unwrap().open_time.as_i64();
    hub.set_on_candles(move |_| Ok(candles.clone()));

    let mut cfg = CandlestickTabConfig::default();
    cfg.indicator.vol.enabled = true;
    let mut h = build_loaded_harness(Arc::clone(&hub), Some(sel.clone()), cfg);
    h.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t.starts_with("O "))
            && hub.ticker_producer.lock().unwrap().is_some()
    });
    h.pump_until_idle(40);

    {
        let guard = hub.ticker_producer.lock().unwrap();
        let prod = guard.as_ref().expect("ticker producer");
        let _ = prod.try_push(Ticker {
            listing: sel.listing.clone(),
            timestamp: UnixMillis::new(last_ts + 12_000).unwrap(),
            monotonic_id: None,
            open: dec(62_000.0),
            high: Some(dec(68_888.88)),
            low: Some(dec(61_000.0)),
            last: dec(68_888.88),
            volume: dec(1000.0),
            quote_volume: None,
            mark_price: None,
            index_price: None,
        });
    }
    h.pump_until(Duration::from_secs(2), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("68,888.88"))
    });
    assert_contains_text(h.window(), "68,888.88");

    {
        let guard = hub.producer.lock().unwrap();
        let prod = guard.as_ref().expect("candle producer");
        let _ = prod.try_push(Candle {
            open_time: UnixMillis::new(last_ts).unwrap(),
            open: dec(62_000.0),
            high: dec(62_500.0),
            low: dec(61_800.0),
            close: dec(62_100.0),
            volume: dec(1200.0),
            quote_volume: Decimal::ZERO,
            is_closed: false,
        });
    }
    h.pump_frames(4, 16.6);
    assert_contains_text(h.window(), "68,888.88");

    {
        let guard = hub.producer.lock().unwrap();
        let prod = guard.as_ref().expect("candle producer");
        let _ = prod.try_push(Candle {
            open_time: UnixMillis::new(last_ts).unwrap(),
            open: dec(62_000.0),
            high: dec(68_888.88),
            low: dec(61_800.0),
            close: dec(68_700.0),
            volume: dec(1500.0),
            quote_volume: Decimal::ZERO,
            is_closed: true,
        });
    }
    h.pump_until(Duration::from_secs(2), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("68,700.00"))
    });
    assert_contains_text(h.window(), "68,700.00");

    {
        let guard = hub.producer.lock().unwrap();
        let prod = guard.as_ref().expect("candle producer");
        let _ = prod.try_push(Candle {
            open_time: UnixMillis::new(last_ts).unwrap(),
            open: dec(62_000.0),
            high: dec(62_500.0),
            low: dec(61_800.0),
            close: dec(62_000.0),
            volume: dec(2000.0),
            quote_volume: Decimal::ZERO,
            is_closed: false,
        });
    }
    h.pump_frames(4, 16.6);
    assert_contains_text(h.window(), "68,700.00");

    let main = inspect_pane(h.window(), "Candlestick");
    let drag_start = LogicalPoint::new(
        px(main.plot_rect.origin.x.value() + main.plot_rect.size.width.value() * 0.5),
        px(main.plot_rect.origin.y.value() + main.plot_rect.size.height.value() * 0.4),
    );
    h.hover(drag_start.x.value(), drag_start.y.value());
    let down_out = h.headless.inject_input(
        h.win,
        InputKind::PointerDown {
            position: drag_start,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    assert_eq!(down_out.cursor, Cursor::Grabbing);
    h.pump_frames(2, 16.6);
    let up_out = h.headless.inject_input(
        h.win,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(drag_start.x.value() + 30.0), drag_start.y),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    assert_eq!(up_out.cursor, Cursor::Crosshair);
    h.pump_frames(2, 16.6);

    let splitter = visible_splitters(h.window(), main.row)[0];
    let split_rect = h.window().node_rect(splitter).expect("splitter rect");
    let split_center = LogicalPoint::new(
        px(split_rect.origin.x.value() + split_rect.size.width.value() * 0.5),
        px(split_rect.origin.y.value() + split_rect.size.height.value() * 0.5),
    );

    let split_hover = h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: split_center,
            modifiers: Modifiers::empty(),
        },
    );
    assert_eq!(split_hover.cursor, Cursor::RowResize);
    h.pump_frames(10, 16.6);
    let accent_line = h.window().children(splitter)[1];
    let hover_motion = h.window().node_motion(accent_line);
    assert!(hover_motion.opacity.unwrap_or(0.0) > 0.5 && hover_motion.scale.y > 2.0);

    let split_down = h.headless.inject_input(
        h.win,
        InputKind::PointerDown {
            position: split_center,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    assert_eq!(split_down.cursor, Cursor::Grabbing);
    h.pump_frames(2, 16.6);
    let _ = h.headless.inject_input(
        h.win,
        InputKind::PointerUp {
            position: LogicalPoint::new(split_center.x, px(split_center.y.value() - 18.0)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    h.hover(
        main.plot_rect.origin.x.value() + 10.0,
        main.plot_rect.origin.y.value() + 10.0,
    );
    h.pump_frames(12, 16.6);
    let rest_motion = h.window().node_motion(accent_line);
    assert!(rest_motion.opacity.unwrap_or(1.0) < 0.1 && rest_motion.scale.y < 1.2);
}

#[test]
fn crosshair_hover_pills_and_hairlines_align_physical_pixels_at_125_dpi() {
    let _g = COUNTER_GATE.read().unwrap();
    let hub = Arc::new(MockCandlestickHub::new());
    let sel = hub.setup_binance_btc(vec![Adjustment::None]);
    let candles = make_candles(120, 1_700_000_000_000, 60_000);
    hub.set_on_candles(move |_| Ok(candles.clone()));

    let mut h = build_loaded_harness(Arc::clone(&hub), Some(sel), CandlestickTabConfig::default());
    let dpr = 1.25f32;
    let vp = h.window().viewport();
    h.headless
        .resize_window(h.win, vp, ui::math::ScaleFactor::new(dpr));
    h.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t.starts_with("O "))
    });
    h.pump_until_idle(60);

    let main = inspect_pane(h.window(), "Candlestick");
    let vol = inspect_pane(h.window(), "VOL");
    let hover_x_pill = find_hover_x_pill(h.window(), main.row);

    for pane in [&main, &vol] {
        let base_px_x = (pane.plot_rect.origin.x.value() * dpr).round() as i32 + 180;
        let base_px_y = (pane.plot_rect.origin.y.value() * dpr).round() as i32 + 30;
        for step in 0..8i32 {
            let lx = (base_px_x + step * 7) as f32 / dpr;
            let ly = (base_px_y + step) as f32 / dpr;
            h.hover(lx, ly);

            let y_slot = h.window().gpu_motion_slot(pane.hover_y_pill);
            let x_slot = h.window().gpu_motion_slot(hover_x_pill);
            let cv_slot = h.window().gpu_motion_slot(pane.crosshair_v);
            let ch_slot = h.window().gpu_motion_slot(pane.crosshair_h);

            let ty_y = y_slot.affine_row1[2];
            let tx_x = x_slot.affine_row0[2];
            let tx_cv = cv_slot.affine_row0[2];
            let ty_ch = ch_slot.affine_row1[2];

            assert!((ty_y - ty_y.round()).abs() < 1e-3);
            assert!((tx_x - tx_x.round()).abs() < 1e-3);
            assert!((tx_cv - tx_cv.round()).abs() < 1e-3);
            assert!((ty_ch - ty_ch.round()).abs() < 1e-3);
        }
    }

    let base_px_x = (main.plot_rect.origin.x.value() * dpr).round() as i32 + 220;
    let base_px_y = (main.plot_rect.origin.y.value() * dpr).round() as i32 + 120;
    h.hover(base_px_x as f32 / dpr, base_px_y as f32 / dpr);

    let img = h.readback();
    let pill_geom = h
        .window()
        .node_geometry(main.hover_y_pill)
        .expect("hover_y_pill geom");
    let y_slot = h.window().gpu_motion_slot(main.hover_y_pill);
    let px0 = pill_geom.physical_rect[0].round() as u32;
    let py0 = (pill_geom.physical_rect[1] + y_slot.affine_row1[2]).round() as u32;
    let pw = pill_geom.physical_rect[2].round() as u32;
    let ph = pill_geom.physical_rect[3].round() as u32;
    assert_eq!(ph, 25);

    let mid_x = px0 + pw - 6;
    let top_edge = img.pixel_at(mid_x, py0);
    let interior = img.pixel_at(mid_x, py0 + ph / 2);
    let bot_edge = img.pixel_at(mid_x, py0 + ph - 1);

    for ch in 0..3 {
        assert!(top_edge[ch].abs_diff(interior[ch]) <= 2);
        assert!(bot_edge[ch].abs_diff(interior[ch]) <= 2);
    }

    let mut glyph_rows = 0u32;
    for y in py0..(py0 + ph) {
        let has_glyph = (px0 + 4..(px0 + pw - 8)).any(|x| {
            let p = img.pixel_at(x, y);
            p[0] > interior[0].saturating_add(60)
        });
        if has_glyph {
            glyph_rows += 1;
        }
    }
    assert!(glyph_rows >= 10);
}

#[test]
fn candlestick_top_toolbar_omits_symbol_picker_and_tab_coins_replaces_instrument() {
    let _g = COUNTER_GATE.read().unwrap();
    let hub = Arc::new(MockCandlestickHub::new());
    let binance_perp_route =
        VenueRoute::new_static(VenueId::Binance, market_model::BINANCE_USD_M_PERP);
    let okx_swap_route = VenueRoute::new_static(VenueId::Okx, market_model::OKX_SWAP);
    let caps = CapabilitySet::EMPTY
        .with(CapabilityId::Candlesticks)
        .with(CapabilityId::Tickers);
    let btc_perp_key = ListingKey::new(binance_perp_route.clone(), "BTCUSDT");
    let okx_inv_key = ListingKey::new(okx_swap_route.clone(), "BTC-USD-SWAP");
    let btc_perp_info = ListingInfo {
        key: btc_perp_key.clone(),
        kind: InstrumentKind::Perpetual,
        status: ListingStatus::Trading,
        base: SmolStr::new_static("BTC"),
        quote: SmolStr::new_static("USDT"),
        settle: Some(SmolStr::new_static("USDT")),
        display_name: SmolStr::new_static("BTC/USDT"),
        native_symbol: SmolStr::new_static("BTCUSDT"),
        price_tick: parse_decimal("0.1").unwrap(),
        qty_step: parse_decimal("0.001").unwrap(),
        contract_size: None,
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: caps,
    };
    let okx_inv_info = ListingInfo {
        key: okx_inv_key.clone(),
        kind: InstrumentKind::Perpetual,
        status: ListingStatus::Trading,
        base: SmolStr::new_static("BTC"),
        quote: SmolStr::new_static("USD"),
        settle: Some(SmolStr::new_static("BTC")),
        display_name: SmolStr::new_static("BTC/USD PERP"),
        native_symbol: SmolStr::new_static("BTC-USD-SWAP"),
        price_tick: parse_decimal("0.1").unwrap(),
        qty_step: parse_decimal("1").unwrap(),
        contract_size: Some(parse_decimal("100").unwrap()),
        quantity_kind: QuantityKind::Contracts,
        capabilities: caps,
    };
    hub.inner.set_catalog(
        vec![
            ScopeDescriptor {
                route: binance_perp_route.clone(),
                capabilities: caps,
                has_catalog: true,
            },
            ScopeDescriptor {
                route: okx_swap_route.clone(),
                capabilities: caps,
                has_catalog: true,
            },
        ],
        vec![btc_perp_info, okx_inv_info],
    );
    for route in [&binance_perp_route, &okx_swap_route] {
        hub.inner.state.write().timeframes.insert(
            route.clone(),
            vec![
                TimeFrame::Minute1,
                TimeFrame::Minute5,
                TimeFrame::Minute15,
                TimeFrame::Hour1,
            ],
        );
        hub.inner
            .state
            .write()
            .adjustments
            .insert(route.clone(), vec![Adjustment::None]);
    }
    hub.set_on_candles(|_| Ok(make_candles(60, 1_700_000_000_000, 60_000)));

    let hub_fmt = Arc::clone(&hub);
    let mut h = WidgetTestHarness::for_tabbed_widget::<CandlestickWidget>(
        vec![InstrumentTabSpec {
            id: TabId::new_static("t-main"),
            selection: None,
            pinned: true,
            config: VersionedWidgetConfig::encode(&CandlestickTabConfig::default()).ok(),
        }],
        0,
        move |_rt, services, host| {
            let hub_for_fmt = Arc::clone(&hub_fmt);
            host.set_instrument_formatter(move |sel| {
                hub_for_fmt
                    .inner
                    .snapshot()
                    .get(&sel.listing)
                    .map(ListingInfo::unified_symbol)
                    .unwrap_or_else(|| sel.listing.symbol.clone())
            });
            services.insert::<dyn CatalogReader>(Arc::clone(&hub_fmt) as Arc<dyn CatalogReader>);
            services
                .insert::<dyn MarketDataSource>(Arc::clone(&hub_fmt) as Arc<dyn MarketDataSource>);
        },
    );
    h.pump_frames(4, 16.6);

    let pane_id = h.primary_pane.clone();
    let chrome = h
        .manager
        .stage()
        .pane_chrome_nodes(&pane_id)
        .expect("chrome");

    let is_descendant = |w: &ui::app::Window, mut node: NodeId, ancestor: NodeId| -> bool {
        loop {
            if node == ancestor {
                return true;
            }
            let Some(p) = w.parent(node) else {
                return false;
            };
            node = p;
        }
    };

    let pick_buttons_empty: Vec<ui::headless::DomDumpNode> =
        widget::test_support::assertions::dom_nodes(h.window())
            .into_iter()
            .filter(|n| {
                n.visible
                    && n.a11y_role == Some(accesskit::Role::Button)
                    && n.a11y_label.as_deref() == Some("Select instrument")
            })
            .collect();
    assert_eq!(
        pick_buttons_empty.len(),
        2,
        "empty state should only have tab coins button + centered empty CTA button, got {pick_buttons_empty:?}"
    );
    let empty_cta = pick_buttons_empty
        .iter()
        .find(|n| !is_descendant(h.window(), n.id, chrome.left_slot))
        .expect("centered empty CTA button");

    let btc_sel = InstrumentSelection::new(btc_perp_key);
    let okx_sel = InstrumentSelection::new(okx_inv_key);
    h.spy.queue_picker_selection(btc_sel.clone());
    h.click(
        empty_cta.x + empty_cta.width * 0.5,
        empty_cta.y + empty_cta.height * 0.5,
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t.starts_with("O "))
    });

    let headers_loaded = h
        .manager
        .stage()
        .pane_tab_headers(&pane_id, &h.host)
        .expect("headers");
    assert_eq!(headers_loaded[0].label, "BTC/USDT:USDT · 1m");

    let pick_buttons_loaded: Vec<ui::headless::DomDumpNode> =
        widget::test_support::assertions::dom_nodes(h.window())
            .into_iter()
            .filter(|n| {
                n.visible
                    && n.a11y_role == Some(accesskit::Role::Button)
                    && n.a11y_label.as_deref() == Some("Select instrument")
            })
            .collect();
    assert_eq!(
        pick_buttons_loaded.len(),
        1,
        "loaded candlestick must have only the active tab coins button (no toolbar symbol button)"
    );
    assert!(
        is_descendant(h.window(), pick_buttons_loaded[0].id, chrome.left_slot),
        "only Select instrument button must live inside pane tab strip"
    );

    h.click_text("15m");
    h.pump_frames(4, 16.6);
    let headers_15m = h
        .manager
        .stage()
        .pane_tab_headers(&pane_id, &h.host)
        .expect("headers");
    assert_eq!(headers_15m[0].label, "BTC/USDT:USDT · 15m");

    let tab_coins = widget::test_support::assertions::dom_nodes(h.window())
        .into_iter()
        .find(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::Button)
                && n.a11y_label.as_deref() == Some("Select instrument")
                && is_descendant(h.window(), n.id, chrome.left_slot)
        })
        .expect("active tab coins button");
    h.spy.queue_picker_selection(okx_sel.clone());
    h.click(
        tab_coins.x + tab_coins.width * 0.5,
        tab_coins.y + tab_coins.height * 0.5,
    );
    h.pump_frames(6, 16.6);

    let reqs = h.spy.picker_requests();
    let last_req = reqs.last().expect("picker request");
    assert_eq!(
        last_req.purpose,
        widget::services::InstrumentPickerPurpose::ReplaceTab
    );
    assert_eq!(last_req.current, Some(btc_sel));

    let headers_okx = h
        .manager
        .stage()
        .pane_tab_headers(&pane_id, &h.host)
        .expect("headers");
    assert_eq!(headers_okx[0].label, "BTC/USD:BTC · 15m");
    assert_eq!(headers_okx[0].selection, Some(okx_sel));

    let mut stack = vec![h.window().children(chrome.left_slot)[0]];
    let mut saw_okx_brand = false;
    while let Some(node) = stack.pop() {
        if let Some(img) = h.window().image_content(node)
            && img.resource_id == ui::kit::icon::IconName::BrandOkx.resource_id()
        {
            saw_okx_brand = true;
            break;
        }
        for &ch in h.window().children(node).iter().rev() {
            stack.push(ch);
        }
    }
    assert!(saw_okx_brand, "replaced tab must switch to OKX brand icon");
    assert_no_visible_text_overlap(h.window());
}
