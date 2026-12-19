use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use data_core::{
    decimal::{Decimal, parse_decimal},
    download::BoxFuture,
    stream::{DataStream, StreamProducer, data_stream_channel},
    time::UnixMillis,
};
use i18n::locale::Locale;
use market_model::{
    error::{MarketError, VenueLoadState},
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
    ports::{CatalogReader, MarketDataSource, VenueDirectory},
    prediction::{
        PredictionEventDetail, PredictionEventRef, PredictionEventsPage, PredictionEventsQuery,
        PredictionLegRef, PredictionOrderBook, PredictionOrderBookUpdate, PredictionRange,
        PredictionSeries,
    },
    venue::{
        BINANCE_SPOT, CapabilityId, CapabilitySet, HYPERLIQUID_CORE_PERP, LONGBRIDGE_US, OKX_SWAP,
        ScopeDescriptor, VenueId, VenueMask, VenueRoute,
    },
};
use smol_str::SmolStr;
use ui::{
    event::{InputKind, KeyCode, Modifiers, PointerButton},
    headless::{HeadlessBackend, RgbaImage},
    kit::icon::IconName,
    math::{CornerRadii, LogicalPoint, LogicalRect, LogicalSize, px},
    style::Cursor,
    theme::{MarketColorScheme, Theme, ThemeConfig},
    tree::NodeId,
};
use widget::{
    contract::Widget,
    headless::{
        assertions::{
            assert_contains_text, assert_has_a11y_role, assert_no_visible_text_overlap,
            assert_not_blank, assert_not_contains_text, assert_region_changed,
            assert_region_non_uniform, find_node_by_a11y, find_node_by_text,
        },
        harness::WidgetHarness,
    },
    instrument_tabs::{InstrumentTabEntry, InstrumentTabsConfig},
    persistence::{PaneId, TabId, VersionedWidgetConfig},
    registry::WidgetRegistry,
    services::VenueHostRequest,
    status::ACTION_SELECT_INSTRUMENT,
};
use widget_candlestick::{
    config::{CandlestickTabConfig, ChartStyle, ChartTimeZone, IndicatorKind, PriceScaleMode},
    time_axis::{format_hover_timestamp, now_unix_ms},
    widget::{
        CandlestickWidget, base_chart_builds_total, live_chart_builds_total,
        pane_chart_builds_total,
    },
};

type CandlesFn = Box<dyn Fn(CandleQuery) -> Result<Vec<Candle>, MarketError> + Send + Sync>;

struct MockCandlestickHub {
    inner: InMemoryMarketHub,
    on_candles: Mutex<Option<CandlesFn>>,
    rest_tickers: Mutex<Vec<(ListingKey, Ticker)>>,
    producer: Mutex<Option<StreamProducer<Candle>>>,
    ticker_producer: Mutex<Option<StreamProducer<Ticker>>>,
}

impl MockCandlestickHub {
    fn new() -> Self {
        Self {
            inner: InMemoryMarketHub::new(),
            on_candles: Mutex::new(None),
            rest_tickers: Mutex::new(Vec::new()),
            producer: Mutex::new(None),
            ticker_producer: Mutex::new(None),
        }
    }

    fn set_rest_ticker(&self, ticker: Ticker) {
        let mut guard = self.rest_tickers.lock().expect("lock");
        guard.retain(|(k, _)| k != &ticker.listing);
        guard.push((ticker.listing.clone(), ticker));
    }

    fn setup_single_listing(
        &self,
        info: ListingInfo,
        adjustments: Vec<Adjustment>,
    ) -> InstrumentSelection {
        let route = info.key.route.clone();
        let listing = info.key.clone();
        let scope = ScopeDescriptor {
            route: route.clone(),
            capabilities: info.capabilities,
            has_catalog: true,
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

    fn setup_binance_btc(&self, adjustments: Vec<Adjustment>) -> InstrumentSelection {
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
            key: listing.clone(),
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

    fn clear_catalog(&self) {
        self.inner.set_catalog(Vec::new(), Vec::new());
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
        if let Some((_, t)) = self
            .rest_tickers
            .lock()
            .expect("lock")
            .iter()
            .find(|(k, _)| k == &l)
            .cloned()
        {
            return Box::pin(async move { Ok(t) });
        }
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
) -> WidgetHarness {
    WidgetHarness::for_widget::<CandlestickWidget>(
        i18n_locales::catalog::embedded(),
        InstrumentTabsConfig::single_with_config(sel, config),
        move |_, services, _| {
            services.insert::<dyn CatalogReader>(Arc::clone(&hub) as Arc<dyn CatalogReader>);
            services.insert::<dyn MarketDataSource>(Arc::clone(&hub) as Arc<dyn MarketDataSource>);
        },
    )
}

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
    let ch_offset = if plot_children.len() >= 5 { 2 } else { 1 };
    let crosshair_v = plot_children[ch_offset];
    let crosshair_h = plot_children[ch_offset + 1];
    let hover_y_pill = window
        .children(yaxis_box)
        .into_iter()
        .find(|&n| node_z(window, n) == ui::app::LocalLayer::Overlay as i32)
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

fn node_z(window: &ui::app::Window, node: NodeId) -> i32 {
    ui::headless::dump_dom_nodes(window)
        .into_iter()
        .find(|n| n.id == node)
        .map_or(0, |n| n.z_index)
}

fn visible_splitters(window: &ui::app::Window, main_row: NodeId) -> Vec<NodeId> {
    let panes_stack = window.parent(main_row).expect("panes_stack");
    let mut out: Vec<NodeId> = window
        .children(panes_stack)
        .into_iter()
        .filter(|&n| {
            node_z(window, n) == ui::app::LocalLayer::Overlay as i32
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
                        .any(|&gc| node_z(window, gc) == ui::app::LocalLayer::Overlay as i32)
                })
        })
        .expect("xaxis_and_corner");
    let xaxis_row = window.children(xaxis_and_corner)[0];
    window
        .children(xaxis_row)
        .into_iter()
        .find(|&n| node_z(window, n) == ui::app::LocalLayer::Overlay as i32)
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
    let strip_root = h
        .manager
        .stage()
        .pane_widget_ref::<CandlestickWidget>(&pane_id)
        .expect("candlestick widget")
        .tab_strip()
        .root();
    assert_eq!(h.window().children(chrome.header_slot), vec![strip_root]);

    assert_contains_text(h.window(), "Select instrument");
    assert_not_contains_text(h.window(), "Indicators");
    assert_not_contains_text(h.window(), "Go to");
    assert_not_contains_text(h.window(), "Latest");
    assert!(
        find_node_by_a11y(
            h.window(),
            accesskit::Role::ComboBox,
            "Candlestick interval"
        )
        .is_none()
    );
    assert!(find_node_by_a11y(h.window(), accesskit::Role::Button, "Indicators").is_none());
    assert!(find_node_by_a11y(h.window(), accesskit::Role::Button, "Go to date").is_none());
    assert!(find_node_by_a11y(h.window(), accesskit::Role::Button, "Go to latest").is_none());
    assert!(find_node_by_a11y(h.window(), accesskit::Role::ComboBox, "Price scale").is_none());
    assert!(find_node_by_a11y(h.window(), accesskit::Role::ComboBox, "Time zone").is_none());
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
fn full_render_gpu_non_blank_no_overlap_and_hover_zero_base_rebuild() {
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

    h.hover(4.0, 4.0);
    h.pump_until_idle(30);
    h.run_standard_ui_gates();
}

#[test]
fn per_pane_gpu_clipping_prevents_main_and_subplot_overflow_pixel_verified() {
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
        && let widget::persistence::PaneContentSpec::Widget { config, .. } = &pane.content
    {
        let tabs_cfg: InstrumentTabsConfig<CandlestickTabConfig> =
            config.as_ref().unwrap().decode().unwrap();
        let decoded = &tabs_cfg.tabs[0].config;
        assert_eq!(decoded.subplot_order.0[0], IndicatorKind::Macd);
        assert_eq!(decoded.subplot_order.0[1], IndicatorKind::Vol);
        assert!(!decoded.indicator.rsi.enabled);
    } else {
        panic!("expected candlestick widget pane");
    }
    let _ = vol;
}

#[test]
fn subplot_latest_value_badges_render_without_overlap_and_cull_offscreen() {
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
                node_z(win, n) == ui::app::LocalLayer::Raised as i32
                    && win.layout_style(n).is_some_and(|l| !l.is_display_none())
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
    let hub = Arc::new(MockCandlestickHub::new());
    let sel = hub.setup_binance_btc(vec![Adjustment::None]);
    let candles = make_candles(120, 1_700_000_000_000, 60_000);
    hub.set_on_candles(move |_| Ok(candles.clone()));

    let mut h = build_loaded_harness(Arc::clone(&hub), Some(sel), all_subplots_config());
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
    let add_btn = h
        .manager
        .stage()
        .pane_widget_ref::<CandlestickWidget>(&pane_id)
        .expect("candlestick widget")
        .tab_strip()
        .add_button_node();
    h.click_node(add_btn);
    h.pump_frames(4, 16.6);
    let first_tab_btn = h
        .manager
        .stage()
        .pane_widget_ref::<CandlestickWidget>(&pane_id)
        .expect("candlestick widget")
        .tab_strip()
        .tab_node_at(0)
        .expect("first tab");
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
    let add_btn = h
        .manager
        .stage()
        .pane_widget_ref::<CandlestickWidget>(&pane_id)
        .expect("candlestick widget")
        .tab_strip()
        .add_button_node();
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

    let add_btn_2 = h
        .manager
        .stage()
        .pane_widget_ref::<CandlestickWidget>(&pane_id)
        .expect("candlestick widget")
        .tab_strip()
        .add_button_node();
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
        && let widget::persistence::PaneContentSpec::Widget { config, .. } = &pane.content
    {
        let tabs_cfg: InstrumentTabsConfig<CandlestickTabConfig> =
            config.as_ref().unwrap().decode().unwrap();
        let tabs = &tabs_cfg.tabs;
        assert_eq!(tabs.len(), 3);
        let cfg0 = &tabs[0].config;
        let cfg1 = &tabs[1].config;
        let cfg2 = &tabs[2].config;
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
        panic!("expected candlestick widget pane");
    }

    let mut fresh_reg = WidgetRegistry::new();
    fresh_reg.register_widget::<CandlestickWidget>().unwrap();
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
                    content: widget::persistence::PaneContentSpec::Widget {
                        widget_id: SmolStr::new(CandlestickWidget::DESCRIPTOR.id.as_str()),
                        config: None,
                    },
                    follow_group: None,
                },
            },
        }],
        widget_defaults: reloaded_doc.widget_defaults,
    };
    let hub2 = Arc::clone(&hub);
    let mut h2 = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        fresh_reg,
        fresh_doc,
        LogicalSize::new(px(1280.0), px(800.0)),
        HeadlessBackend::Auto,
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

    assert_not_contains_text(h.window(), "Go to");
    assert_not_contains_text(h.window(), "Latest");
    assert!(find_node_by_a11y(h.window(), accesskit::Role::Button, "Go to latest").is_none());

    let goto_btn =
        find_node_by_a11y(h.window(), accesskit::Role::Button, "Go to date").expect("go to button");
    let goto_icon_child = h.window().children(goto_btn.id)[0];
    assert_eq!(
        h.window()
            .image_content(goto_icon_child)
            .and_then(|img| IconName::from_resource_id(img.resource_id)),
        Some(IconName::Calendar)
    );
    assert_eq!(h.window().tooltip(goto_btn.id), Some("Go to date"));

    h.hover_node(goto_btn.id);
    h.pump_frame(500.0);
    let (tip_anchor, tip_root) = h
        .window()
        .active_tooltip()
        .expect("go to date tooltip visible after dwell");
    assert_eq!(tip_anchor, goto_btn.id);
    assert_eq!(h.window().a11y_label(tip_root), Some("Go to date"));

    let theme = Theme::dark();
    let rest_bg = h.window().visual_style(goto_btn.id).unwrap().background;
    assert_eq!(rest_bg, theme.palette.control);

    h.click_node(goto_btn.id);
    h.pump_frames(4, 16.6);
    assert_contains_text(h.window(), "Go to Date & Time");
    let active_bg = h.window().visual_style(goto_btn.id).unwrap().background;
    assert_eq!(active_bg, theme.palette.accent_soft);

    h.click_text("1W ago");
    h.pump_until(Duration::from_secs(3), |harness| {
        remote_hits.load(Ordering::Relaxed) >= 1
            && find_node_by_a11y(harness.window(), accesskit::Role::Button, "Go to latest")
                .is_some()
    });
    let closed_bg = h.window().visual_style(goto_btn.id).unwrap().background;
    assert_eq!(closed_bg, theme.palette.control);

    let latest_btn = find_node_by_a11y(h.window(), accesskit::Role::Button, "Go to latest")
        .expect("go to latest button visible in remote historical window");
    let latest_icon_child = h.window().children(latest_btn.id)[0];
    assert_eq!(
        h.window()
            .image_content(latest_icon_child)
            .and_then(|img| IconName::from_resource_id(img.resource_id)),
        Some(IconName::CaretLineRight)
    );
    assert_eq!(h.window().tooltip(latest_btn.id), Some("Go to latest"));

    h.hover_node(latest_btn.id);
    h.pump_frame(500.0);
    let (latest_tip_anchor, latest_tip_root) = h
        .window()
        .active_tooltip()
        .expect("go to latest tooltip visible after dwell");
    assert_eq!(latest_tip_anchor, latest_btn.id);
    assert_eq!(h.window().a11y_label(latest_tip_root), Some("Go to latest"));

    h.click_node(latest_btn.id);
    h.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t.starts_with("O "))
            && find_node_by_a11y(harness.window(), accesskit::Role::Button, "Go to latest")
                .is_none()
    });
    assert_contains_text(h.window(), "O ");
}

#[test]
fn axis_drag_conditional_reset_x_button_and_older_prefetch() {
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
            listing: sel.listing,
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
    let hub = Arc::new(MockCandlestickHub::new());
    let binance_perp_route =
        VenueRoute::new_static(VenueId::Binance, market_model::venue::BINANCE_USD_M_PERP);
    let okx_swap_route = VenueRoute::new_static(VenueId::Okx, market_model::venue::OKX_SWAP);
    let caps = CapabilitySet::EMPTY
        .with(CapabilityId::Candlesticks)
        .with(CapabilityId::Tickers);
    let btc_perp = Instrument::Perpetual {
        base: SmolStr::new_static("BTC"),
        quote: SmolStr::new_static("USDT"),
        settle: SmolStr::new_static("USDT"),
    };
    let okx_inv = Instrument::Perpetual {
        base: SmolStr::new_static("BTC"),
        quote: SmolStr::new_static("USD"),
        settle: SmolStr::new_static("BTC"),
    };
    let btc_perp_key = btc_perp.listing_key(binance_perp_route.clone());
    let okx_inv_key = okx_inv.listing_key(okx_swap_route.clone());
    let btc_perp_info = ListingInfo {
        key: btc_perp_key.clone(),
        instrument: btc_perp,
        status: ListingStatus::Trading,
        description: None,
        native_symbol: SmolStr::new_static("BTCUSDT"),
        price_tick: parse_decimal("0.1").unwrap(),
        qty_step: parse_decimal("0.001").unwrap(),
        contract_size: None,
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: caps,
    };
    let okx_inv_info = ListingInfo {
        key: okx_inv_key.clone(),
        instrument: okx_inv,
        status: ListingStatus::Trading,
        description: None,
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
    let mut h = WidgetHarness::for_widget::<CandlestickWidget>(
        i18n_locales::catalog::embedded(),
        InstrumentTabsConfig::from_tabs(
            vec![InstrumentTabEntry {
                id: TabId::new_static("t-main"),
                selection: None,
                pinned: true,
                config: CandlestickTabConfig::default(),
            }],
            0,
        ),
        move |_rt, services, _host| {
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
        widget::headless::assertions::dom_nodes(h.window())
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
        .find(|n| !is_descendant(h.window(), n.id, chrome.header_slot))
        .expect("centered empty CTA button");

    assert_eq!(
        h.manager
            .stage()
            .pane_widget_ref::<CandlestickWidget>(&pane_id)
            .expect("candlestick widget")
            .tab_labels(&h.host),
        vec![SmolStr::new_static("New tab")]
    );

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

    let labels_loaded = h
        .manager
        .stage()
        .pane_widget_ref::<CandlestickWidget>(&pane_id)
        .expect("candlestick widget")
        .tab_labels(&h.host);
    assert_eq!(labels_loaded[0], "BTC/USDT:USDT · 1m");

    let pick_buttons_loaded: Vec<ui::headless::DomDumpNode> =
        widget::headless::assertions::dom_nodes(h.window())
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
        is_descendant(h.window(), pick_buttons_loaded[0].id, chrome.header_slot),
        "only Select instrument button must live inside pane tab strip"
    );

    h.click_text("15m");
    h.pump_frames(4, 16.6);
    let labels_15m = h
        .manager
        .stage()
        .pane_widget_ref::<CandlestickWidget>(&pane_id)
        .expect("candlestick widget")
        .tab_labels(&h.host);
    assert_eq!(labels_15m[0], "BTC/USDT:USDT · 15m");

    let tab_coins = widget::headless::assertions::dom_nodes(h.window())
        .into_iter()
        .find(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::Button)
                && n.a11y_label.as_deref() == Some("Select instrument")
                && is_descendant(h.window(), n.id, chrome.header_slot)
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

    {
        let widget = h
            .manager
            .stage()
            .pane_widget_ref::<CandlestickWidget>(&pane_id)
            .expect("candlestick widget");
        assert_eq!(widget.tab_labels(&h.host)[0], "BTC/USD:BTC · 15m");
        assert_eq!(widget.tabs().tabs()[0].selection, Some(okx_sel));
    }

    let first_tab_pill = h
        .manager
        .stage()
        .pane_widget_ref::<CandlestickWidget>(&pane_id)
        .expect("candlestick widget")
        .tab_strip()
        .tab_node_at(0)
        .expect("first tab");
    let mut stack = vec![first_tab_pill];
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

fn hover_x_label(window: &ui::app::Window, hover_x_pill: NodeId) -> SmolStr {
    let text_node = window.children(hover_x_pill)[0];
    SmolStr::new(window.text(text_node).unwrap_or(""))
}

fn visible_x_tick_labels(window: &ui::app::Window, hover_x_pill: NodeId) -> Vec<(f32, SmolStr)> {
    let xaxis_row = window.parent(hover_x_pill).expect("xaxis_row");
    let mut out = Vec::new();
    for child in window.children(xaxis_row) {
        if child == hover_x_pill {
            continue;
        }
        if window
            .layout_style(child)
            .is_some_and(|l| !l.is_display_none())
            && let Some(rect) = window.node_rect(child)
            && let Some(txt) = window.text(child)
            && !txt.is_empty()
        {
            out.push((
                rect.origin.x.value() + rect.size.width.value() * 0.5,
                SmolStr::new(txt),
            ));
        }
    }
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    out
}

fn workspace_splitters_sorted_by_x(window: &ui::app::Window) -> Vec<ui::headless::DomDumpNode> {
    let mut splitters: Vec<_> = widget::headless::assertions::dom_nodes(window)
        .into_iter()
        .filter(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::Splitter)
                && n.a11y_label.as_deref() == Some("pane splitter")
        })
        .collect();
    splitters.sort_by(|a, b| a.x.total_cmp(&b.x));
    splitters
}

#[test]
fn left_and_right_drag_two_bar_limits_projected_blank_space_and_warm_cache() {
    let hub = Arc::new(MockCandlestickHub::new());
    let sel = hub.setup_binance_btc(vec![Adjustment::None]);
    let base_ts = 1_700_000_000_000i64;
    let step_ms = 60_000i64;
    let count = 120usize;
    let candles = make_candles(count, base_ts, step_ms);
    let first_ts = candles[0].open_time.as_i64();
    let second_ts = candles[1].open_time.as_i64();
    let penult_ts = candles[count - 2].open_time.as_i64();
    let last_ts = candles[count - 1].open_time.as_i64();
    let latest_open_text = format!(
        "O {}",
        ui::kit::format::format_price(
            rust_decimal::prelude::ToPrimitive::to_f64(&candles[count - 1].open).unwrap(),
            2
        )
    );
    hub.set_on_candles(move |q| {
        if q.end.is_some() {
            Ok(Vec::new())
        } else {
            Ok(candles.clone())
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
    h.pump_until_idle(60);

    let main = inspect_pane(h.window(), "Candlestick");
    let hover_x_pill = find_hover_x_pill(h.window(), main.row);
    let plot_x0 = main.plot_rect.origin.x.value();
    let plot_w = main.plot_rect.size.width.value();
    let mid_y = main.plot_rect.origin.y.value() + main.plot_rect.size.height.value() * 0.5;

    let default_last_x = plot_x0 + plot_w - 5.5 * 10.0;
    h.hover(default_last_x, mid_y);
    h.pump_frames(2, 16.6);
    assert_eq!(
        hover_x_label(h.window(), hover_x_pill),
        format_hover_timestamp(last_ts, TimeFrame::Minute1, time::UtcOffset::UTC),
        "initial load must leave 5 empty bars on the right"
    );

    for _ in 0..4 {
        h.drag((plot_x0 + plot_w - 30.0, mid_y), (plot_x0 + 30.0, mid_y), 8);
        h.pump_frames(3, 16.6);
    }
    h.pump_until_idle(30);

    h.hover(plot_x0 + 5.0, mid_y);
    h.pump_frames(2, 16.6);
    assert_eq!(
        hover_x_label(h.window(), hover_x_pill),
        format_hover_timestamp(penult_ts, TimeFrame::Minute1, time::UtcOffset::UTC),
        "left-drag limit must retain penultimate candle at leftmost slot"
    );
    h.hover(plot_x0 + 15.0, mid_y);
    h.pump_frames(2, 16.6);
    assert_eq!(
        hover_x_label(h.window(), hover_x_pill),
        format_hover_timestamp(last_ts, TimeFrame::Minute1, time::UtcOffset::UTC),
        "left-drag limit must retain latest candle at second leftmost slot"
    );

    let left_strip = LogicalRect::new(
        main.plot_rect.origin.x,
        main.plot_rect.origin.y,
        px(28.0),
        main.plot_rect.size.height,
    );
    h.hover(4.0, 4.0);
    h.pump_frames(2, 16.6);
    let img_left_limit = h.readback();
    assert_region_non_uniform(&img_left_limit, left_strip);

    let future_ticks = visible_x_tick_labels(h.window(), hover_x_pill);
    assert!(
        future_ticks.len() >= 4,
        "right blank area must show projected future X-axis ticks: got {future_ticks:?}"
    );
    assert!(
        future_ticks.last().unwrap().0 > plot_x0 + plot_w * 0.65,
        "projected X-axis ticks must extend across right blank space"
    );

    let blank_local_x = plot_w * 0.65;
    h.hover(plot_x0 + blank_local_x, mid_y);
    h.pump_frames(2, 16.6);
    let ch_tx = h.window().node_motion(main.crosshair_v).translate.x;
    assert!(
        (ch_tx - blank_local_x).abs() <= 12.0,
        "vertical crosshair must move freely into right blank space: got {ch_tx} vs {blank_local_x}"
    );
    let blank_label = hover_x_label(h.window(), hover_x_pill);
    let last_label = format_hover_timestamp(last_ts, TimeFrame::Minute1, time::UtcOffset::UTC);
    assert!(
        blank_label > last_label,
        "blank-space hover X label must project future timestamp: got {blank_label} vs last {last_label}"
    );
    assert_contains_text(h.window(), &latest_open_text);

    let pane_id = h.primary_pane.clone();
    let add_btn = h
        .manager
        .stage()
        .pane_widget_ref::<CandlestickWidget>(&pane_id)
        .expect("candlestick widget")
        .tab_strip()
        .add_button_node();
    h.click_node(add_btn);
    h.pump_frames(4, 16.6);
    let first_tab_btn = h
        .manager
        .stage()
        .pane_widget_ref::<CandlestickWidget>(&pane_id)
        .expect("candlestick widget")
        .tab_strip()
        .tab_node_at(0)
        .expect("first tab");
    h.click_node(first_tab_btn);
    h.pump_frames(6, 16.6);
    let main_after_tab = inspect_pane(h.window(), "Candlestick");
    let hover_x_after_tab = find_hover_x_pill(h.window(), main_after_tab.row);
    h.hover(main_after_tab.plot_rect.origin.x.value() + 15.0, mid_y);
    h.pump_frames(2, 16.6);
    assert_eq!(
        hover_x_label(h.window(), hover_x_after_tab),
        last_label,
        "warm cache must preserve left-dragged future right_offset across tab switches"
    );

    assert!(
        find_node_by_a11y(h.window(), accesskit::Role::Button, "Go to latest").is_none(),
        "go to latest icon must stay hidden while latest candle is visible on left side"
    );

    for _ in 0..5 {
        h.drag((plot_x0 + 30.0, mid_y), (plot_x0 + plot_w - 30.0, mid_y), 8);
        h.pump_frames(4, 16.6);
    }
    h.pump_until_idle(30);

    h.hover(plot_x0 + plot_w - 15.0, mid_y);
    h.pump_frames(2, 16.6);
    assert_eq!(
        hover_x_label(h.window(), hover_x_after_tab),
        format_hover_timestamp(first_ts, TimeFrame::Minute1, time::UtcOffset::UTC),
        "right-drag limit must retain oldest candle at second rightmost slot"
    );
    h.hover(plot_x0 + plot_w - 5.0, mid_y);
    h.pump_frames(2, 16.6);
    assert_eq!(
        hover_x_label(h.window(), hover_x_after_tab),
        format_hover_timestamp(second_ts, TimeFrame::Minute1, time::UtcOffset::UTC),
        "right-drag limit must retain second oldest candle at rightmost slot"
    );

    let right_strip = LogicalRect::new(
        px(plot_x0 + plot_w - 28.0),
        main.plot_rect.origin.y,
        px(28.0),
        main.plot_rect.size.height,
    );
    h.hover(4.0, 4.0);
    h.pump_frames(2, 16.6);
    let img_right_limit = h.readback();
    assert_region_non_uniform(&img_right_limit, right_strip);
    let past_ticks = visible_x_tick_labels(h.window(), hover_x_after_tab);
    assert!(
        past_ticks.len() >= 4 && past_ticks[0].0 < plot_x0 + plot_w * 0.35,
        "left pre-history blank area must show projected X-axis ticks: got {past_ticks:?}"
    );
    assert_no_visible_text_overlap(h.window());

    let latest_btn = find_node_by_a11y(h.window(), accesskit::Role::Button, "Go to latest")
        .expect("go to latest icon must appear when latest candle is scrolled off screen");
    h.click_node(latest_btn.id);
    h.pump_frames(4, 16.6);
    assert!(
        find_node_by_a11y(h.window(), accesskit::Role::Button, "Go to latest").is_none(),
        "go to latest icon must hide after jumping back to latest"
    );
    h.hover(default_last_x, mid_y);
    h.pump_frames(2, 16.6);
    assert_eq!(
        hover_x_label(h.window(), hover_x_after_tab),
        last_label,
        "clicking Go to latest must return to default 5-bar right margin"
    );
}

fn build_two_pane_split_harness(
    hub: Arc<MockCandlestickHub>,
    sel: InstrumentSelection,
    cfg: CandlestickTabConfig,
    chart_on_right: bool,
) -> WidgetHarness {
    let mut registry = WidgetRegistry::new();
    registry.register_widget::<CandlestickWidget>().unwrap();

    let empty_pane = widget::persistence::PaneSpec::empty();
    let chart_pane = widget::persistence::PaneSpec {
        id: widget::persistence::PaneId::generate(),
        content: widget::persistence::PaneContentSpec::Widget {
            widget_id: SmolStr::new(CandlestickWidget::DESCRIPTOR.id.as_str()),
            config: Some(
                VersionedWidgetConfig::encode(&InstrumentTabsConfig::single_with_config(
                    Some(sel),
                    cfg,
                ))
                .unwrap(),
            ),
        },
        follow_group: None,
    };
    let (ratio, head, tail) = if chart_on_right {
        (
            widget::persistence::SplitRatio::new(0.25).expect("ratio"),
            widget::persistence::WorkspaceLayout::Pane { pane: empty_pane },
            widget::persistence::WorkspaceLayout::Pane { pane: chart_pane },
        )
    } else {
        (
            widget::persistence::SplitRatio::new(0.75).expect("ratio"),
            widget::persistence::WorkspaceLayout::Pane { pane: chart_pane },
            widget::persistence::WorkspaceLayout::Pane { pane: empty_pane },
        )
    };
    let ws_id = widget::persistence::WorkspaceId::generate();
    let doc = widget::persistence::WorkspacesDocument {
        schema_version: widget::persistence::WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![widget::persistence::WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("TwoPaneResize"),
            layout: widget::persistence::WorkspaceLayout::Split {
                orientation: widget::persistence::SplitOrientation::Horizontal,
                ratio,
                head: Box::new(head),
                tail: Box::new(tail),
            },
        }],
        widget_defaults: Default::default(),
    };

    WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        LogicalSize::new(px(1400.0), px(800.0)),
        HeadlessBackend::Auto,
        move |_, services, _| {
            services.insert::<dyn CatalogReader>(Arc::clone(&hub) as Arc<dyn CatalogReader>);
            services.insert::<dyn MarketDataSource>(Arc::clone(&hub) as Arc<dyn MarketDataSource>);
        },
    )
}

#[test]
fn split_pane_resize_from_left_and_right_matches_tradingview_anchoring() {
    let hub = Arc::new(MockCandlestickHub::new());
    let sel = hub.setup_binance_btc(vec![Adjustment::None]);
    let base_ts = 1_700_000_000_000i64;
    let step_ms = 60_000i64;
    let count = 180usize;
    let candles = make_candles(count, base_ts, step_ms);
    let penult_ts = candles[count - 2].open_time.as_i64();
    let last_ts = candles[count - 1].open_time.as_i64();
    let last_label = format_hover_timestamp(last_ts, TimeFrame::Minute1, time::UtcOffset::UTC);
    let penult_label = format_hover_timestamp(penult_ts, TimeFrame::Minute1, time::UtcOffset::UTC);
    hub.set_on_candles(move |_| Ok(candles.clone()));

    let cfg = CandlestickTabConfig {
        time_zone: ChartTimeZone::UtcOffsetHours(0),
        ..CandlestickTabConfig::default()
    };

    {
        let mut h = build_two_pane_split_harness(Arc::clone(&hub), sel.clone(), cfg.clone(), true);
        h.pump_until(Duration::from_secs(3), |harness| {
            harness.visible_texts().iter().any(|t| t.starts_with("O "))
        });
        h.pump_until_idle(60);

        let main0 = inspect_pane(h.window(), "Candlestick");
        let hover_x_pill = find_hover_x_pill(h.window(), main0.row);
        let mid_y = main0.plot_rect.origin.y.value() + main0.plot_rect.size.height.value() * 0.5;

        let pan_start_x =
            main0.plot_rect.origin.x.value() + main0.plot_rect.size.width.value() * 0.6;
        h.drag((pan_start_x, mid_y), (pan_start_x - 100.0, mid_y), 5);
        h.pump_frames(4, 16.6);

        let main_panned = inspect_pane(h.window(), "Candlestick");
        let right_edge0 =
            main_panned.plot_rect.origin.x.value() + main_panned.plot_rect.size.width.value();
        let probe_screen_x = right_edge0 - 155.0;
        h.hover(probe_screen_x, mid_y);
        h.pump_frames(2, 16.6);
        assert_eq!(
            hover_x_label(h.window(), hover_x_pill),
            last_label,
            "after panning left by 100px (10 bars), latest candle must sit 15.5 bars from right edge"
        );

        let splitters = workspace_splitters_sorted_by_x(h.window());
        assert_eq!(splitters.len(), 1);
        let left_sp = &splitters[0];
        h.drag(
            (
                left_sp.x + left_sp.width * 0.5,
                left_sp.y + left_sp.height * 0.5,
            ),
            (
                left_sp.x + left_sp.width * 0.5 + 200.0,
                left_sp.y + left_sp.height * 0.5,
            ),
            8,
        );
        h.pump_frames(6, 16.6);

        let main_after_left = inspect_pane(h.window(), "Candlestick");
        let right_edge_after_left = main_after_left.plot_rect.origin.x.value()
            + main_after_left.plot_rect.size.width.value();
        assert!(
            main_after_left.plot_rect.origin.x.value()
                > main_panned.plot_rect.origin.x.value() + 140.0,
            "dragging left splitter right must move chart left edge rightward"
        );
        assert!(
            (right_edge_after_left - right_edge0).abs() <= 1.5,
            "dragging left splitter must keep chart right edge stationary on screen"
        );
        h.hover(probe_screen_x, mid_y);
        h.pump_frames(2, 16.6);
        assert_eq!(
            hover_x_label(h.window(), hover_x_pill),
            last_label,
            "resizing from the left must keep candles stationary on screen (anchored to right price axis)"
        );
        h.hover(probe_screen_x - 10.0, mid_y);
        h.pump_frames(2, 16.6);
        assert_eq!(
            hover_x_label(h.window(), hover_x_pill),
            penult_label,
            "step_px must remain 10px after left-side resize"
        );

        let cur_rect = main_after_left.plot_rect;
        for _ in 0..3 {
            h.drag(
                (
                    cur_rect.origin.x.value() + cur_rect.size.width.value() - 20.0,
                    mid_y,
                ),
                (cur_rect.origin.x.value() + 20.0, mid_y),
                6,
            );
            h.pump_frames(3, 16.6);
        }
        let splitters2 = workspace_splitters_sorted_by_x(h.window());
        let left_sp2 = &splitters2[0];
        h.drag(
            (
                left_sp2.x + left_sp2.width * 0.5,
                left_sp2.y + left_sp2.height * 0.5,
            ),
            (
                left_sp2.x + left_sp2.width * 0.5 + 140.0,
                left_sp2.y + left_sp2.height * 0.5,
            ),
            6,
        );
        h.pump_frames(6, 16.6);

        let after_clamp_left = inspect_pane(h.window(), "Candlestick");
        h.hover(after_clamp_left.plot_rect.origin.x.value() + 5.0, mid_y);
        h.pump_frames(2, 16.6);
        assert_eq!(
            hover_x_label(h.window(), hover_x_pill),
            penult_label,
            "shrinking from left at 2-bar limit must clamp right_offset to keep 2 bars visible"
        );
        h.hover(after_clamp_left.plot_rect.origin.x.value() + 15.0, mid_y);
        h.pump_frames(2, 16.6);
        assert_eq!(hover_x_label(h.window(), hover_x_pill), last_label);
        h.hover(4.0, 4.0);
        h.pump_frames(2, 16.6);
        let img_left_clamped = h.readback();
        assert_region_non_uniform(
            &img_left_clamped,
            LogicalRect::new(
                after_clamp_left.plot_rect.origin.x,
                after_clamp_left.plot_rect.origin.y,
                px(28.0),
                after_clamp_left.plot_rect.size.height,
            ),
        );
        assert_no_visible_text_overlap(h.window());
    }

    {
        let mut h = build_two_pane_split_harness(Arc::clone(&hub), sel, cfg, false);
        h.pump_until(Duration::from_secs(3), |harness| {
            harness.visible_texts().iter().any(|t| t.starts_with("O "))
        });
        h.pump_until_idle(60);

        let main0 = inspect_pane(h.window(), "Candlestick");
        let hover_x_pill = find_hover_x_pill(h.window(), main0.row);
        let mid_y = main0.plot_rect.origin.y.value() + main0.plot_rect.size.height.value() * 0.5;

        let pan_start_x =
            main0.plot_rect.origin.x.value() + main0.plot_rect.size.width.value() * 0.6;
        h.drag((pan_start_x, mid_y), (pan_start_x - 100.0, mid_y), 5);
        h.pump_frames(4, 16.6);

        let main_panned = inspect_pane(h.window(), "Candlestick");
        let left_edge0 = main_panned.plot_rect.origin.x.value();
        let right_edge0 = left_edge0 + main_panned.plot_rect.size.width.value();

        let splitters = workspace_splitters_sorted_by_x(h.window());
        assert_eq!(splitters.len(), 1);
        let right_sp = &splitters[0];
        h.drag(
            (
                right_sp.x + right_sp.width * 0.5,
                right_sp.y + right_sp.height * 0.5,
            ),
            (
                right_sp.x + right_sp.width * 0.5 - 200.0,
                right_sp.y + right_sp.height * 0.5,
            ),
            8,
        );
        h.pump_frames(6, 16.6);

        let main_after_right = inspect_pane(h.window(), "Candlestick");
        let right_edge_after_right = main_after_right.plot_rect.origin.x.value()
            + main_after_right.plot_rect.size.width.value();
        assert!(
            (main_after_right.plot_rect.origin.x.value() - left_edge0).abs() <= 1.5,
            "dragging right splitter must keep chart left edge stationary"
        );
        assert!(
            right_edge_after_right < right_edge0 - 140.0,
            "dragging right splitter left must narrow chart from the right"
        );
        h.hover(right_edge_after_right - 155.0, mid_y);
        h.pump_frames(2, 16.6);
        assert_eq!(
            hover_x_label(h.window(), hover_x_pill),
            last_label,
            "resizing from the right must keep latest candle anchored to right price axis with unchanged right_offset"
        );
        h.hover(right_edge_after_right - 165.0, mid_y);
        h.pump_frames(2, 16.6);
        assert_eq!(
            hover_x_label(h.window(), hover_x_pill),
            penult_label,
            "step_px must remain 10px after right-side resize"
        );

        let cur_rect = main_after_right.plot_rect;
        for _ in 0..3 {
            h.drag(
                (
                    cur_rect.origin.x.value() + cur_rect.size.width.value() - 20.0,
                    mid_y,
                ),
                (cur_rect.origin.x.value() + 20.0, mid_y),
                6,
            );
            h.pump_frames(3, 16.6);
        }
        let splitters2 = workspace_splitters_sorted_by_x(h.window());
        let right_sp2 = &splitters2[0];
        h.drag(
            (
                right_sp2.x + right_sp2.width * 0.5,
                right_sp2.y + right_sp2.height * 0.5,
            ),
            (
                right_sp2.x + right_sp2.width * 0.5 - 140.0,
                right_sp2.y + right_sp2.height * 0.5,
            ),
            6,
        );
        h.pump_frames(6, 16.6);

        let after_clamp_right = inspect_pane(h.window(), "Candlestick");
        h.hover(after_clamp_right.plot_rect.origin.x.value() + 5.0, mid_y);
        h.pump_frames(2, 16.6);
        assert_eq!(
            hover_x_label(h.window(), hover_x_pill),
            penult_label,
            "shrinking from right at 2-bar limit must clamp right_offset to keep 2 bars visible"
        );
        h.hover(after_clamp_right.plot_rect.origin.x.value() + 15.0, mid_y);
        h.pump_frames(2, 16.6);
        assert_eq!(hover_x_label(h.window(), hover_x_pill), last_label);
        h.hover(4.0, 4.0);
        h.pump_frames(2, 16.6);
        let img_clamped = h.readback();
        assert_region_non_uniform(
            &img_clamped,
            LogicalRect::new(
                after_clamp_right.plot_rect.origin.x,
                after_clamp_right.plot_rect.origin.y,
                px(28.0),
                after_clamp_right.plot_rect.size.height,
            ),
        );

        h.resize(960.0, 720.0);
        h.pump_frames(6, 16.6);
        let after_win_shrink = inspect_pane(h.window(), "Candlestick");
        h.hover(after_win_shrink.plot_rect.origin.x.value() + 15.0, mid_y);
        h.pump_frames(2, 16.6);
        assert_eq!(
            hover_x_label(h.window(), hover_x_pill),
            last_label,
            "window resize shrink at 2-bar limit must keep latest 2 bars visible"
        );
        assert_no_visible_text_overlap(h.window());
    }
}

#[test]
fn xaxis_drag_tradingview_direction_and_live_new_bar_follow_vs_history_lock() {
    let hub = Arc::new(MockCandlestickHub::new());
    let sel = hub.setup_binance_btc(vec![Adjustment::None]);
    let base_ts = 1_700_000_000_000i64;
    let step_ms = 60_000i64;
    let count = 160usize;
    let candles = make_candles(count, base_ts, step_ms);
    let last_ts = candles[count - 1].open_time.as_i64();
    hub.set_on_candles(move |_| Ok(candles.clone()));

    let cfg = CandlestickTabConfig {
        time_zone: ChartTimeZone::UtcOffsetHours(0),
        ..CandlestickTabConfig::default()
    };
    let mut h = build_loaded_harness(Arc::clone(&hub), Some(sel), cfg);
    let pane_id = h.primary_pane.clone();
    h.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t.starts_with("O "))
            && hub.producer.lock().unwrap().is_some()
    });
    h.pump_until_idle(60);

    let main = inspect_pane(h.window(), "Candlestick");
    let hover_x_pill = find_hover_x_pill(h.window(), main.row);
    let panes_stack = h.window().parent(main.row).expect("panes_stack");
    let stack_rect = h.window().node_rect(panes_stack).expect("stack_rect");
    let plot_x0 = main.plot_rect.origin.x.value();
    let plot_w = main.plot_rect.size.width.value();
    let mid_y = main.plot_rect.origin.y.value() + main.plot_rect.size.height.value() * 0.5;
    let xaxis_y = stack_rect.origin.y.value() + stack_rect.size.height.value() + 10.0;

    let drag_start_x = plot_x0 + plot_w * 0.5;
    let drag_left_x = plot_x0 + plot_w * 0.25;
    h.drag((drag_start_x, xaxis_y), (drag_left_x, xaxis_y), 6);
    h.pump_frames(4, 16.6);
    assert_contains_text(h.window(), "Reset X");

    let zoomed_in_step = 15.0f32;
    let expected_last_x_in = plot_x0 + plot_w - 5.5 * zoomed_in_step;
    h.hover(expected_last_x_in, mid_y);
    h.pump_frames(2, 16.6);
    let last_label = format_hover_timestamp(last_ts, TimeFrame::Minute1, time::UtcOffset::UTC);
    assert_eq!(
        hover_x_label(h.window(), hover_x_pill),
        last_label,
        "dragging X-axis LEFT must zoom IN (1.5x step_px) while keeping 5-bar right_offset anchored"
    );

    h.click_text("Reset X");
    h.pump_frames(4, 16.6);
    assert_not_contains_text(h.window(), "Reset X");

    let drag_right_x = plot_x0 + plot_w * 0.75;
    h.drag((drag_start_x, xaxis_y), (drag_right_x, xaxis_y), 6);
    h.pump_frames(4, 16.6);
    let zoomed_out_step = 5.0f32;
    let expected_last_x_out = plot_x0 + plot_w - 5.5 * zoomed_out_step;
    h.hover(expected_last_x_out, mid_y);
    h.pump_frames(2, 16.6);
    assert_eq!(
        hover_x_label(h.window(), hover_x_pill),
        last_label,
        "dragging X-axis RIGHT must zoom OUT (0.5x step_px) while keeping 5-bar right_offset anchored"
    );

    h.click_text("Reset X");
    h.pump_frames(4, 16.6);

    h.drag(
        (plot_x0 + plot_w * 0.7, mid_y),
        (plot_x0 + plot_w * 0.7 - 200.0, mid_y),
        6,
    );
    h.pump_frames(4, 16.6);
    let blank_last_x = plot_x0 + plot_w - 25.5 * 10.0;
    h.hover(blank_last_x, mid_y);
    h.pump_frames(2, 16.6);
    assert_eq!(hover_x_label(h.window(), hover_x_pill), last_label);

    let next_ts_1 = last_ts + step_ms;
    {
        let guard = hub.producer.lock().unwrap();
        let prod = guard.as_ref().expect("producer");
        let _ = prod.try_push(Candle {
            open_time: UnixMillis::new(next_ts_1).unwrap(),
            open: dec(62_500.0),
            high: dec(62_600.0),
            low: dec(62_400.0),
            close: dec(62_550.0),
            volume: dec(200.0),
            quote_volume: Decimal::ZERO,
            is_closed: false,
        });
    }
    h.pump_until(Duration::from_secs(2), |harness| {
        harness
            .manager
            .stage()
            .pane_widget_ref::<CandlestickWidget>(&pane_id)
            .is_some_and(|w| w.store_len() == count + 1)
    });
    h.pump_frames(2, 16.6);
    h.hover(blank_last_x, mid_y);
    h.pump_frames(2, 16.6);
    assert_eq!(
        hover_x_label(h.window(), hover_x_pill),
        format_hover_timestamp(next_ts_1, TimeFrame::Minute1, time::UtcOffset::UTC),
        "with right_offset >= 0, appended new live bar must shift chart left and preserve right margin"
    );

    h.drag((plot_x0 + 100.0, mid_y), (plot_x0 + 600.0, mid_y), 8);
    h.pump_frames(4, 16.6);
    let hist_probe_x = plot_x0 + plot_w * 0.5;
    h.hover(hist_probe_x, mid_y);
    h.pump_frames(2, 16.6);
    let hist_label_before = hover_x_label(h.window(), hover_x_pill);

    let next_ts_2 = next_ts_1 + step_ms;
    {
        let guard = hub.producer.lock().unwrap();
        let prod = guard.as_ref().expect("producer");
        let _ = prod.try_push(Candle {
            open_time: UnixMillis::new(next_ts_2).unwrap(),
            open: dec(62_550.0),
            high: dec(62_700.0),
            low: dec(62_500.0),
            close: dec(62_650.0),
            volume: dec(220.0),
            quote_volume: Decimal::ZERO,
            is_closed: false,
        });
    }
    h.pump_until(Duration::from_secs(2), |harness| {
        harness
            .manager
            .stage()
            .pane_widget_ref::<CandlestickWidget>(&pane_id)
            .is_some_and(|w| w.store_len() == count + 2)
    });
    h.pump_frames(2, 16.6);
    h.hover(hist_probe_x, mid_y);
    h.pump_frames(2, 16.6);
    assert_eq!(
        hover_x_label(h.window(), hover_x_pill),
        hist_label_before,
        "when scrolled into history (right_offset < 0), appended new live bar must keep historical view frozen"
    );
}

#[test]
fn bottom_toolbar_latest_visibility_boundary_and_zh_cn_tooltips() {
    let hub = Arc::new(MockCandlestickHub::new());
    let sel = hub.setup_binance_btc(vec![Adjustment::None]);
    let base_ts = 1_700_000_000_000i64;
    let candles = make_candles(200, base_ts, 60_000);
    hub.set_on_candles(move |_| Ok(candles.clone()));

    let mut h = build_loaded_harness(Arc::clone(&hub), Some(sel), CandlestickTabConfig::default());
    h.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t.starts_with("O "))
    });
    h.pump_until_idle(40);

    let main = inspect_pane(h.window(), "Candlestick");
    let plot_x0 = main.plot_rect.origin.x.value();
    let plot_w = main.plot_rect.size.width.value();
    let mid_y = main.plot_rect.origin.y.value() + main.plot_rect.size.height.value() * 0.5;

    assert!(find_node_by_a11y(h.window(), accesskit::Role::Button, "Go to latest").is_none());

    h.drag((plot_x0 + 200.0, mid_y), (plot_x0 + 255.0, mid_y), 4);
    h.pump_frames(4, 16.6);
    assert!(
        find_node_by_a11y(h.window(), accesskit::Role::Button, "Go to latest").is_none(),
        "partially clipped latest candle intersecting plot edge must keep icon hidden"
    );

    h.drag((plot_x0 + 200.0, mid_y), (plot_x0 + 220.0, mid_y), 4);
    h.pump_frames(4, 16.6);
    let latest_en = find_node_by_a11y(h.window(), accesskit::Role::Button, "Go to latest")
        .expect("completely off-screen latest candle must reveal Go to latest icon");
    assert_eq!(h.window().tooltip(latest_en.id), Some("Go to latest"));

    h.set_language(Locale::ZhCn);
    h.pump_frames(4, 16.6);
    let goto_zh = find_node_by_a11y(h.window(), accesskit::Role::Button, "跳转到日期")
        .expect("zh-CN go to date icon button");
    let latest_zh = find_node_by_a11y(h.window(), accesskit::Role::Button, "跳转到最新")
        .expect("zh-CN go to latest icon button");
    assert_eq!(h.window().tooltip(goto_zh.id), Some("跳转到日期"));
    assert_eq!(h.window().tooltip(latest_zh.id), Some("跳转到最新"));
    assert_not_contains_text(h.window(), "前往");
    assert_not_contains_text(h.window(), "跳转到日期");
    assert_not_contains_text(h.window(), "跳转到最新");

    h.hover_node(goto_zh.id);
    h.pump_frame(500.0);
    let (anchor_zh, tip_zh) = h
        .window()
        .active_tooltip()
        .expect("zh-CN go to date tooltip visible");
    assert_eq!(anchor_zh, goto_zh.id);
    assert_eq!(h.window().a11y_label(tip_zh), Some("跳转到日期"));

    h.drag(
        (plot_x0 + plot_w * 0.5, mid_y),
        (plot_x0 + plot_w * 0.5 - 30.0, mid_y),
        4,
    );
    h.pump_frames(4, 16.6);
    assert!(
        find_node_by_a11y(h.window(), accesskit::Role::Button, "跳转到最新").is_none(),
        "dragging latest candle back into viewport must immediately hide the icon"
    );
}

#[test]
fn unloaded_market_hides_toolbars_and_chart_with_empty_state_and_recovers() {
    let hub = Arc::new(MockCandlestickHub::new());
    let sel = InstrumentSelection::new(ListingKey::new(
        VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT),
        "BTC/USDT",
    ));
    let candles = make_candles(80, 1_700_000_000_000, 60_000);
    hub.set_on_candles(move |_| Ok(candles.clone()));

    let assert_only_unloaded_empty_state =
        |win: &ui::app::Window, expected_msg: &str, expected_action: &str| {
            assert_contains_text(win, expected_msg);
            assert_contains_text(win, expected_action);
            assert_not_contains_text(win, "Indicators");
            assert_not_contains_text(win, "Regular");
            assert_not_contains_text(win, "15m");
            assert!(
                find_node_by_a11y(win, accesskit::Role::ComboBox, "Candlestick interval").is_none()
            );
            assert!(find_node_by_a11y(win, accesskit::Role::Button, "Indicators").is_none());
            assert!(find_node_by_a11y(win, accesskit::Role::Button, "Go to date").is_none());
            assert!(find_node_by_a11y(win, accesskit::Role::Button, "跳转到日期").is_none());
            assert!(find_node_by_a11y(win, accesskit::Role::Button, "Go to latest").is_none());
            assert!(find_node_by_a11y(win, accesskit::Role::Button, "跳转到最新").is_none());
            assert!(find_node_by_a11y(win, accesskit::Role::ComboBox, "Price scale").is_none());
            assert!(find_node_by_a11y(win, accesskit::Role::ComboBox, "Time zone").is_none());
            assert!(find_node_by_a11y(win, accesskit::Role::Status, "").is_none());
            assert!(
                !h_visible_chart_exists(win),
                "chart canvas must stay hidden when market is unloaded"
            );
            let has_disconnected_icon = ui::headless::dump_dom_nodes(win).into_iter().any(|n| {
                n.visible
                    && win
                        .image_content(n.id)
                        .and_then(|img| IconName::from_resource_id(img.resource_id))
                        == Some(IconName::WifiSlash)
            });
            assert!(
                has_disconnected_icon,
                "EmptyState WifiSlash icon must be visible"
            );
        };

    let mut h = build_loaded_harness(Arc::clone(&hub), Some(sel), CandlestickTabConfig::default());
    h.pump_frames(4, 16.6);
    assert_only_unloaded_empty_state(h.window(), "Binance Disconnected", "Connect Binance");

    h.set_language(Locale::ZhCn);
    h.pump_frames(4, 16.6);
    assert_only_unloaded_empty_state(h.window(), "币安 未连接", "连接 币安");

    h.set_language(Locale::En);
    h.pump_frames(4, 16.6);
    assert_only_unloaded_empty_state(h.window(), "Binance Disconnected", "Connect Binance");

    let _ = hub.setup_binance_btc(vec![Adjustment::None]);
    h.bump_catalog();
    h.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t.starts_with("O "))
    });
    h.pump_until_idle(30);
    assert_not_contains_text(h.window(), "Binance Disconnected");
    assert_contains_text(h.window(), "Indicators");
    assert!(find_node_by_a11y(h.window(), accesskit::Role::Button, "Go to date").is_some());
    assert!(h_visible_chart_exists(h.window()));

    h.click_a11y(accesskit::Role::Button, "Indicators");
    h.pump_frames(4, 16.6);
    assert_contains_text(h.window(), "Chart settings");

    hub.clear_catalog();
    h.bump_catalog();
    h.pump_frames(6, 16.6);
    assert!(find_node_by_a11y(h.window(), accesskit::Role::Dialog, "Chart settings").is_none());
    assert_only_unloaded_empty_state(h.window(), "Binance Disconnected", "Connect Binance");

    let _ = hub.setup_binance_btc(vec![Adjustment::None]);
    h.bump_catalog();
    h.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t.starts_with("O "))
    });
    assert_contains_text(h.window(), "Indicators");
    assert!(h_visible_chart_exists(h.window()));

    let empty_hub = Arc::new(MockCandlestickHub::new());
    let mut empty_h = build_loaded_harness(empty_hub, None, CandlestickTabConfig::default());
    empty_h.pump_frames(4, 16.6);
    assert_contains_text(empty_h.window(), "Select instrument");
    assert_not_contains_text(empty_h.window(), "Indicators");
    assert!(!h_visible_chart_exists(empty_h.window()));
    empty_h.click_a11y(accesskit::Role::Button, "Select instrument");
    empty_h.pump_frames(2, 16.6);
    assert_eq!(empty_h.spy.picker_requests().len(), 1);
}

fn h_visible_chart_exists(win: &ui::app::Window) -> bool {
    ui::headless::dump_dom_nodes(win)
        .into_iter()
        .any(|n| n.visible && n.a11y_role == Some(accesskit::Role::Canvas))
}

fn yaxis_tick_span(win: &ui::app::Window, yaxis_box: NodeId) -> f64 {
    let mut min_v = f64::INFINITY;
    let mut max_v = f64::NEG_INFINITY;
    for node in ui::headless::dump_dom_nodes(win) {
        if !node.visible
            || node.z_index != ui::app::LocalLayer::Base as i32
            || win.parent(node.id) != Some(yaxis_box)
        {
            continue;
        }
        if let Some(txt) = win.text_content(node.id) {
            let cleaned: String = txt.text.chars().filter(|c| *c != ',').collect();
            if let Ok(v) = cleaned.trim().parse::<f64>()
                && v.is_finite()
            {
                min_v = min_v.min(v);
                max_v = max_v.max(v);
            }
        }
    }
    assert!(
        min_v.is_finite() && max_v.is_finite() && max_v > min_v,
        "expected numeric y-axis ticks, got min={min_v} max={max_v}"
    );
    max_v - min_v
}

fn hovered_ohlc_open(win: &ui::app::Window) -> f64 {
    let text = ui::headless::dump_dom_nodes(win)
        .into_iter()
        .filter(|n| n.visible)
        .filter_map(|n| win.text_content(n.id).map(|t| t.text.to_string()))
        .find(|t| t.starts_with("O "))
        .expect("OHLC legend text");
    let raw = text
        .strip_prefix("O ")
        .and_then(|rest| rest.split_whitespace().next())
        .expect("open token");
    let cleaned: String = raw.chars().filter(|c| *c != ',').collect();
    cleaned.parse::<f64>().expect("numeric open")
}

#[test]
fn wheel_zoom_direction_matches_canonical_convention_on_plot_and_yaxis() {
    let hub = Arc::new(MockCandlestickHub::new());
    let sel = hub.setup_binance_btc(vec![Adjustment::None]);
    let candles: Vec<Candle> = (0..600usize)
        .map(|i| {
            let open = 50_000.0 + i as f64 * 100.0;
            Candle {
                open_time: UnixMillis::new(1_700_000_000_000 + i as i64 * 60_000).unwrap(),
                open: dec(open),
                high: dec(open + 80.0),
                low: dec(open - 40.0),
                close: dec(open + 50.0),
                volume: dec(200.0),
                quote_volume: dec(1000.0),
                is_closed: true,
            }
        })
        .collect();
    hub.set_on_candles(move |_| Ok(candles.clone()));
    let mut h = build_loaded_harness(Arc::clone(&hub), Some(sel), CandlestickTabConfig::default());
    h.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t.starts_with("O "))
    });
    h.pump_until_idle(40);

    let main = inspect_pane(h.window(), "Candlestick");
    let left_probe_x = main.plot_rect.origin.x.value() + 36.0;
    let probe_y = main.plot_rect.origin.y.value() + main.plot_rect.size.height.value() * 0.5;
    let right_anchor_x = main.plot_rect.origin.x.value() + main.plot_rect.size.width.value() - 36.0;

    h.hover(left_probe_x, probe_y);
    h.pump_frames(2, 16.6);
    let open_initial = hovered_ohlc_open(h.window());

    for _ in 0..6 {
        h.wheel_px(right_anchor_x, probe_y, 0.0, -24.0, Modifiers::empty());
    }
    h.pump_frames(3, 16.6);
    h.hover(left_probe_x, probe_y);
    h.pump_frames(2, 16.6);
    let open_zoomed_in = hovered_ohlc_open(h.window());
    assert!(
        open_zoomed_in > open_initial,
        "wheel up (dy < 0) must zoom in so left-edge bar is newer/higher: initial={open_initial}, zoomed_in={open_zoomed_in}"
    );

    for _ in 0..12 {
        h.wheel_px(right_anchor_x, probe_y, 0.0, 24.0, Modifiers::empty());
    }
    h.pump_frames(3, 16.6);
    h.hover(left_probe_x, probe_y);
    h.pump_frames(2, 16.6);
    let open_zoomed_out = hovered_ohlc_open(h.window());
    assert!(
        open_zoomed_out < open_initial,
        "wheel down (dy > 0) must zoom out so left-edge bar is older/lower: initial={open_initial}, zoomed_out={open_zoomed_out}"
    );

    let yx = main.yaxis_rect.origin.x.value() + main.yaxis_rect.size.width.value() * 0.5;
    let yy = main.yaxis_rect.origin.y.value() + main.yaxis_rect.size.height.value() * 0.5;
    let span_initial = yaxis_tick_span(h.window(), main.yaxis_box);

    for _ in 0..12 {
        h.wheel_px(yx, yy, 0.0, -24.0, Modifiers::empty());
    }
    h.pump_frames(3, 16.6);
    let span_zoomed_in = yaxis_tick_span(h.window(), main.yaxis_box);
    assert!(
        span_zoomed_in < span_initial,
        "y-axis wheel up (dy < 0) must zoom in (narrow price span): initial={span_initial}, zoomed_in={span_zoomed_in}"
    );

    for _ in 0..24 {
        h.wheel_px(yx, yy, 0.0, 24.0, Modifiers::empty());
    }
    h.pump_frames(3, 16.6);
    let span_zoomed_out = yaxis_tick_span(h.window(), main.yaxis_box);
    assert!(
        span_zoomed_out > span_initial,
        "y-axis wheel down (dy > 0) must zoom out (widen price span): initial={span_initial}, zoomed_out={span_zoomed_out}"
    );
}

struct TopToolbarInspection {
    top_toolbar: NodeId,
    status_holder: NodeId,
    ticker_strip: NodeId,
    ticker_items: [NodeId; 5],
}

fn inspect_top_toolbar(win: &ui::app::Window) -> TopToolbarInspection {
    let nodes = ui::headless::dump_dom_nodes(win);
    let status = nodes
        .iter()
        .find(|n| n.visible && n.a11y_role == Some(accesskit::Role::Status))
        .expect("visible connection status node");
    let top_left = status.parent.expect("top_left parent");
    let top_toolbar = nodes
        .iter()
        .find(|n| n.id == top_left)
        .and_then(|n| n.parent)
        .expect("top_toolbar parent");
    let left_kids: Vec<NodeId> = nodes
        .iter()
        .filter(|n| n.parent == Some(top_left))
        .map(|n| n.id)
        .collect();
    assert_eq!(left_kids.len(), 2);
    assert_eq!(left_kids[0], status.id);
    let ticker_strip = left_kids[1];
    let item_ids: Vec<NodeId> = nodes
        .iter()
        .filter(|n| n.parent == Some(ticker_strip))
        .map(|n| n.id)
        .collect();
    assert_eq!(item_ids.len(), 5);
    TopToolbarInspection {
        top_toolbar,
        status_holder: status.id,
        ticker_strip,
        ticker_items: [
            item_ids[0],
            item_ids[1],
            item_ids[2],
            item_ids[3],
            item_ids[4],
        ],
    }
}

fn node_visible(win: &ui::app::Window, id: NodeId) -> bool {
    ui::headless::dump_dom_nodes(win)
        .into_iter()
        .find(|n| n.id == id)
        .is_some_and(|n| n.visible)
}

fn make_sample_ticker(
    listing: ListingKey,
    ts: i64,
    open: &str,
    last: &str,
    bounds: (Option<&str>, Option<&str>),
    vol: (&str, Option<&str>),
) -> Ticker {
    Ticker {
        listing,
        timestamp: UnixMillis::new(ts).unwrap(),
        monotonic_id: None,
        open: parse_decimal(open).unwrap(),
        high: bounds.0.map(|v| parse_decimal(v).unwrap()),
        low: bounds.1.map(|v| parse_decimal(v).unwrap()),
        last: parse_decimal(last).unwrap(),
        volume: parse_decimal(vol.0).unwrap(),
        quote_volume: vol.1.map(|v| parse_decimal(v).unwrap()),
        mark_price: None,
        index_price: None,
    }
}

#[test]
fn top_toolbar_layout_order_secondary_indicators_and_right_aligned_popups() {
    let hub = Arc::new(MockCandlestickHub::new());
    let us_route = VenueRoute::new_static(VenueId::Longbridge, LONGBRIDGE_US);
    let caps = CapabilitySet::EMPTY
        .with(CapabilityId::Candlesticks)
        .with(CapabilityId::Tickers);
    let nvda = Instrument::Spot {
        base: SmolStr::new_static("NVDA"),
        quote: SmolStr::new_static("USD"),
        disambiguator: None,
    };
    let nvda_key = nvda.listing_key(us_route);
    let nvda_info = ListingInfo {
        key: nvda_key.clone(),
        instrument: nvda,
        status: ListingStatus::Trading,
        description: Some(SmolStr::new_static("NVIDIA Corp.")),
        native_symbol: SmolStr::new_static("NVDA.US"),
        price_tick: parse_decimal("0.01").unwrap(),
        qty_step: parse_decimal("1").unwrap(),
        contract_size: None,
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: caps,
    };
    let sel = hub.setup_single_listing(nvda_info, vec![Adjustment::None, Adjustment::Forward]);
    let base_ts = 1_700_000_000_000i64;
    hub.set_on_candles(move |_| Ok(make_candles(60, base_ts, 60_000)));
    hub.set_rest_ticker(make_sample_ticker(
        nvda_key,
        base_ts + 60_000,
        "130.00",
        "135.42",
        (Some("136.10"), Some("129.50")),
        ("45678900", Some("6123456789.50")),
    ));

    let mut h = build_loaded_harness(Arc::clone(&hub), Some(sel), CandlestickTabConfig::default());
    h.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t == "135.42")
    });
    h.pump_until_idle(30);

    let tb = inspect_top_toolbar(h.window());
    let tb_rect = h.rect_of(tb.top_toolbar);
    let status_rect = h.rect_of(tb.status_holder);
    let item_a_rect = h.rect_of(tb.ticker_items[0]);
    let item_e_rect = h.rect_of(tb.ticker_items[4]);

    let adj_text = find_node_by_text(h.window(), "No adjustment").expect("adjustment trigger");
    let tf_btn = find_node_by_a11y(
        h.window(),
        accesskit::Role::ComboBox,
        "Candlestick interval",
    )
    .expect("timeframe select");
    let ind_btn = find_node_by_a11y(h.window(), accesskit::Role::Button, "Indicators")
        .expect("indicators button");

    assert!(status_rect.origin.x.0 < item_a_rect.origin.x.0);
    assert!(item_a_rect.origin.x.0 < item_e_rect.origin.x.0);
    assert!(item_e_rect.origin.x.0 + item_e_rect.size.width.0 < adj_text.x);
    assert!(adj_text.x < tf_btn.x);
    assert!(tf_btn.x + tf_btn.width <= ind_btn.x + 0.5);
    assert!(ind_btn.x + ind_btn.width <= tb_rect.origin.x.0 + tb_rect.size.width.0 + 0.5);

    let theme = Theme::dark();
    let ind_vis = h
        .window()
        .visual_style(ind_btn.id)
        .expect("indicators visual style");
    assert_eq!(ind_vis.background, theme.palette.control);
    assert_eq!(ind_vis.border.width, px(0.0));
    assert!(ind_vis.border.color.is_transparent());

    h.click_a11y(accesskit::Role::ComboBox, "Candlestick interval");
    h.pump_frames(3, 16.6);
    let tf_listbox = find_node_by_a11y(h.window(), accesskit::Role::ListBox, "options")
        .expect("timeframe popup listbox");
    assert!(
        (tf_listbox.x + tf_listbox.width - (tf_btn.x + tf_btn.width)).abs() <= 2.5,
        "timeframe popup must be right-aligned to trigger: popup_right={} trigger_right={}",
        tf_listbox.x + tf_listbox.width,
        tf_btn.x + tf_btn.width
    );
    assert!(tf_listbox.x + tf_listbox.width <= tb_rect.origin.x.0 + tb_rect.size.width.0 + 1.0);
    let opt_4h = find_node_by_a11y(h.window(), accesskit::Role::ListBoxOption, "4H")
        .expect("4H popup option");
    assert!(opt_4h.x + opt_4h.width <= tb_rect.origin.x.0 + tb_rect.size.width.0 + 1.0);
}

#[test]
fn top_toolbar_ticker_multi_venue_cold_start_missing_fields_and_fusion_isolation() {
    let base_ts = 1_700_000_000_000i64;
    let candles = make_candles(60, base_ts, 60_000);
    let last_ts = candles.last().unwrap().open_time.as_i64();
    let expected_last_close = candles.last().unwrap().close;

    let hub_no_ticker = Arc::new(MockCandlestickHub::new());
    let no_ticker_inst = Instrument::Spot {
        base: SmolStr::new_static("BTC"),
        quote: SmolStr::new_static("USDT"),
        disambiguator: None,
    };
    let no_ticker_key =
        no_ticker_inst.listing_key(VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT));
    let no_ticker_sel = hub_no_ticker.setup_single_listing(
        ListingInfo {
            key: no_ticker_key,
            instrument: no_ticker_inst,
            status: ListingStatus::Trading,
            description: None,
            native_symbol: SmolStr::new_static("NO_TICK"),
            price_tick: parse_decimal("0.01").unwrap(),
            qty_step: parse_decimal("0.001").unwrap(),
            contract_size: None,
            quantity_kind: QuantityKind::BaseUnits,
            capabilities: CapabilitySet::EMPTY.with(CapabilityId::Candlesticks),
        },
        vec![Adjustment::None],
    );
    let c_clone = candles.clone();
    hub_no_ticker.set_on_candles(move |_| Ok(c_clone.clone()));
    let mut h_no = build_loaded_harness(
        Arc::clone(&hub_no_ticker),
        Some(no_ticker_sel),
        CandlestickTabConfig::default(),
    );
    h_no.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t.starts_with("O "))
    });
    let tb_no = inspect_top_toolbar(h_no.window());
    assert!(!node_visible(h_no.window(), tb_no.ticker_strip));
    assert_not_contains_text(h_no.window(), "--");

    let hub_hl = Arc::new(MockCandlestickHub::new());
    let hl_caps = CapabilitySet::EMPTY
        .with(CapabilityId::Candlesticks)
        .with(CapabilityId::Tickers);
    let hl_inst = Instrument::Perpetual {
        base: SmolStr::new_static("HYPE"),
        quote: SmolStr::new_static("USDC"),
        settle: SmolStr::new_static("USDC"),
    };
    let hl_key = hl_inst.listing_key(VenueRoute::new_static(
        VenueId::Hyperliquid,
        HYPERLIQUID_CORE_PERP,
    ));
    let hl_sel = hub_hl.setup_single_listing(
        ListingInfo {
            key: hl_key.clone(),
            instrument: hl_inst,
            status: ListingStatus::Trading,
            description: None,
            native_symbol: SmolStr::new_static("HYPE"),
            price_tick: parse_decimal("0.01").unwrap(),
            qty_step: parse_decimal("0.1").unwrap(),
            contract_size: None,
            quantity_kind: QuantityKind::BaseUnits,
            capabilities: hl_caps,
        },
        vec![Adjustment::None],
    );
    let c_clone = candles.clone();
    hub_hl.set_on_candles(move |_| Ok(c_clone.clone()));
    hub_hl.set_rest_ticker(make_sample_ticker(
        hl_key,
        last_ts + 5_000,
        "20.00",
        "22.50",
        (None, None),
        ("123456.78", Some("2777777.55")),
    ));
    let mut h_hl = build_loaded_harness(
        Arc::clone(&hub_hl),
        Some(hl_sel),
        CandlestickTabConfig::default(),
    );
    h_hl.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t == "22.50")
    });
    let tb_hl = inspect_top_toolbar(h_hl.window());
    assert!(node_visible(h_hl.window(), tb_hl.ticker_items[0]));
    assert!(!node_visible(h_hl.window(), tb_hl.ticker_items[1]));
    assert!(!node_visible(h_hl.window(), tb_hl.ticker_items[2]));
    assert!(node_visible(h_hl.window(), tb_hl.ticker_items[3]));
    assert!(node_visible(h_hl.window(), tb_hl.ticker_items[4]));
    assert_contains_text(h_hl.window(), "123.46K");
    assert_contains_text(h_hl.window(), "2.78M");

    let hub_okx = Arc::new(MockCandlestickHub::new());
    let okx_inst = Instrument::Perpetual {
        base: SmolStr::new_static("BTC"),
        quote: SmolStr::new_static("USDT"),
        settle: SmolStr::new_static("USDT"),
    };
    let okx_key = okx_inst.listing_key(VenueRoute::new_static(VenueId::Okx, OKX_SWAP));
    let okx_sel = hub_okx.setup_single_listing(
        ListingInfo {
            key: okx_key.clone(),
            instrument: okx_inst,
            status: ListingStatus::Trading,
            description: None,
            native_symbol: SmolStr::new_static("BTC-USDT-SWAP"),
            price_tick: parse_decimal("0.1").unwrap(),
            qty_step: parse_decimal("1").unwrap(),
            contract_size: Some(parse_decimal("0.01").unwrap()),
            quantity_kind: QuantityKind::Contracts,
            capabilities: hl_caps,
        },
        vec![Adjustment::None],
    );
    let c_clone = candles.clone();
    hub_okx.set_on_candles(move |_| Ok(c_clone.clone()));
    hub_okx.set_rest_ticker(make_sample_ticker(
        okx_key,
        last_ts + 5_000,
        "60000.0",
        "61000.0",
        (Some("62000.0"), Some("59500.0")),
        ("987654", Some("602468940")),
    ));
    let mut h_okx = build_loaded_harness(
        Arc::clone(&hub_okx),
        Some(okx_sel),
        CandlestickTabConfig::default(),
    );
    h_okx.set_language(Locale::ZhCn);
    h_okx.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t == "61,000.0")
    });
    let tb_okx = inspect_top_toolbar(h_okx.window());
    assert_eq!(
        h_okx
            .window()
            .resolve_tooltip(tb_okx.ticker_items[3])
            .unwrap()
            .text
            .as_str(),
        "24小时成交量（合约）：987,654"
    );

    let hub_us = Arc::new(MockCandlestickHub::new());
    let us_inst = Instrument::Spot {
        base: SmolStr::new_static("AAPL"),
        quote: SmolStr::new_static("USD"),
        disambiguator: None,
    };
    let us_key = us_inst.listing_key(VenueRoute::new_static(VenueId::Longbridge, LONGBRIDGE_US));
    let us_sel = hub_us.setup_single_listing(
        ListingInfo {
            key: us_key.clone(),
            instrument: us_inst,
            status: ListingStatus::Trading,
            description: Some(SmolStr::new_static("Apple Inc.")),
            native_symbol: SmolStr::new_static("AAPL.US"),
            price_tick: parse_decimal("0.01").unwrap(),
            qty_step: parse_decimal("1").unwrap(),
            contract_size: None,
            quantity_kind: QuantityKind::BaseUnits,
            capabilities: hl_caps,
        },
        vec![Adjustment::None, Adjustment::Forward],
    );
    let c_clone = candles;
    hub_us.set_on_candles(move |_| Ok(c_clone.clone()));
    let us_cfg = CandlestickTabConfig {
        adjustment: Adjustment::Forward,
        ..CandlestickTabConfig::default()
    };
    let mut h_us = build_loaded_harness(Arc::clone(&hub_us), Some(us_sel), us_cfg);
    h_us.set_language(Locale::ZhCn);
    h_us.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t.starts_with("O "))
            && hub_us.ticker_producer.lock().unwrap().is_some()
    });
    {
        let guard = hub_us.ticker_producer.lock().unwrap();
        let prod = guard.as_ref().expect("us ticker producer");
        let _ = prod.try_push(make_sample_ticker(
            us_key,
            last_ts + 10_000,
            "200.00",
            "999.99",
            (Some("1005.00"), Some("198.00")),
            ("5000000", Some("1000000000")),
        ));
    }
    h_us.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t == "999.99")
    });
    let tb_us = inspect_top_toolbar(h_us.window());
    assert!(
        h_us.window()
            .resolve_tooltip(tb_us.ticker_items[0])
            .unwrap()
            .text
            .contains("当日价差：")
    );
    let close_legend = h_us
        .visible_texts()
        .into_iter()
        .find(|t| t.starts_with("C "))
        .expect("candle close legend");
    assert!(
        !close_legend.contains("999.99"),
        "forward-adjusted US candle must not fuse unadjusted live ticker, got {close_legend} vs expected close {expected_last_close}"
    );
}

#[test]
fn top_toolbar_ticker_colors_live_rich_tooltip_and_theme_locale_switch() {
    let hub = Arc::new(MockCandlestickHub::new());
    let sel = hub.setup_binance_btc(vec![Adjustment::None]);
    let base_ts = 1_700_000_000_000i64;
    let candles = make_candles(60, base_ts, 60_000);
    let last_ts = candles.last().unwrap().open_time.as_i64();
    hub.set_on_candles(move |_| Ok(candles.clone()));

    let mut h = build_loaded_harness(
        Arc::clone(&hub),
        Some(sel.clone()),
        CandlestickTabConfig::default(),
    );
    h.set_language(Locale::ZhCn);
    h.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t.starts_with("O "))
            && hub.ticker_producer.lock().unwrap().is_some()
    });
    h.pump_until_idle(30);

    let push = |open: &str, last: &str, high: &str, low: &str, vol: &str, qvol: &str| {
        let guard = hub.ticker_producer.lock().unwrap();
        let prod = guard.as_ref().expect("ticker producer");
        let _ = prod.try_push(make_sample_ticker(
            sel.listing.clone(),
            last_ts + 5_000,
            open,
            last,
            (Some(high), Some(low)),
            (vol, Some(qvol)),
        ));
    };

    let intl_palette = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::International,
        ..ThemeConfig::default()
    })
    .palette;

    push(
        "67000.00",
        "68000.00",
        "69120.50",
        "66400.00",
        "12345.678",
        "845231900.12",
    );
    h.pump_until(Duration::from_secs(2), |harness| {
        harness.visible_texts().iter().any(|t| t == "68,000.00")
    });
    let tb = inspect_top_toolbar(h.window());
    let price_node = find_node_by_text(h.window(), "68,000.00").expect("price text");
    assert_eq!(
        h.window()
            .text_content(price_node.id)
            .unwrap()
            .style_override
            .as_ref()
            .unwrap()
            .color,
        intl_palette.text_primary
    );

    let icon_nodes: Vec<_> = ui::headless::dump_dom_nodes(h.window())
        .into_iter()
        .filter(|n| {
            n.visible
                && n.parent.is_some_and(|p| tb.ticker_items[1..5].contains(&p))
                && h.window().image_content(n.id).is_some()
        })
        .collect();
    assert_eq!(icon_nodes.len(), 4);
    for icon in &icon_nodes {
        assert_eq!(
            h.window().image_content(icon.id).unwrap().tint,
            intl_palette.text_muted
        );
    }

    push(
        "67000.00",
        "68888.88",
        "69120.50",
        "66400.00",
        "12345.678",
        "845231900.12",
    );
    h.pump_until(Duration::from_secs(2), |harness| {
        harness.visible_texts().iter().any(|t| t == "68,888.88")
    });
    let price_up = find_node_by_text(h.window(), "68,888.88").expect("price up");
    assert_eq!(
        h.window()
            .text_content(price_up.id)
            .unwrap()
            .style_override
            .as_ref()
            .unwrap()
            .color,
        intl_palette.market_up
    );

    h.hover_node(tb.ticker_items[0]);
    h.pump_frame(500.0);
    let (active_anchor, _) = h.window().active_tooltip().expect("price tooltip open");
    assert_eq!(active_anchor, tb.ticker_items[0]);
    let tip_label = h.window().active_tooltip_label().expect("tooltip label");
    {
        let tc = h.window().text_content(tip_label).expect("tip content");
        assert_eq!(
            tc.text.as_str(),
            "最新成交价：68,888.88\n24小时价差：+1,888.88\n24小时涨跌幅：+2.82%"
        );
        assert_eq!(tc.spans.len(), 3);
        assert_eq!(tc.spans[0].color, Some(intl_palette.market_up));
        assert_eq!(tc.spans[1].color, Some(intl_palette.market_up));
        assert_eq!(tc.spans[2].color, Some(intl_palette.market_up));
    }

    push(
        "67000.00",
        "68888.88",
        "69120.50",
        "66400.00",
        "12500.000",
        "855000000.00",
    );
    h.pump_until(Duration::from_secs(2), |harness| {
        harness
            .window()
            .text_content(price_up.id)
            .and_then(|tc| tc.style_override.as_ref())
            .is_some_and(|style| style.color == intl_palette.text_primary)
    });
    assert_eq!(
        h.window()
            .text_content(price_up.id)
            .unwrap()
            .style_override
            .as_ref()
            .unwrap()
            .color,
        intl_palette.text_primary
    );
    {
        let tc = h
            .window()
            .text_content(tip_label)
            .expect("equal tick live tip");
        assert_eq!(tc.spans[0].color, Some(intl_palette.text_primary));
    }

    push(
        "67000.00",
        "66500.00",
        "69120.50",
        "66400.00",
        "12600.5",
        "860000000.25",
    );
    h.pump_until(Duration::from_secs(2), |harness| {
        harness.visible_texts().iter().any(|t| t == "66,500.00")
    });
    {
        let tc = h
            .window()
            .text_content(tip_label)
            .expect("down tick live tip");
        assert_eq!(
            tc.text.as_str(),
            "最新成交价：66,500.00\n24小时价差：-500.00\n24小时涨跌幅：-0.75%"
        );
        assert_eq!(tc.spans[0].color, Some(intl_palette.market_down));
        assert_eq!(tc.spans[1].color, Some(intl_palette.market_down));
        assert_eq!(tc.spans[2].color, Some(intl_palette.market_down));
    }

    h.hover_node(tb.ticker_items[1]);
    h.pump_frame(16.6);
    assert_eq!(
        h.window()
            .text_content(h.window().active_tooltip_label().unwrap())
            .unwrap()
            .text
            .as_str(),
        "24小时最高价：69,120.50"
    );

    h.hover_node(tb.ticker_items[2]);
    h.pump_frame(16.6);
    assert_eq!(
        h.window()
            .text_content(h.window().active_tooltip_label().unwrap())
            .unwrap()
            .text
            .as_str(),
        "24小时最低价：66,400.00"
    );

    h.hover_node(tb.ticker_items[3]);
    h.pump_frame(16.6);
    assert_eq!(
        h.window()
            .text_content(h.window().active_tooltip_label().unwrap())
            .unwrap()
            .text
            .as_str(),
        "24小时成交量（BTC）：12,600.5"
    );

    h.hover_node(tb.ticker_items[4]);
    h.pump_frame(16.6);
    assert_eq!(
        h.window()
            .text_content(h.window().active_tooltip_label().unwrap())
            .unwrap()
            .text
            .as_str(),
        "24小时成交量（USDT）：860,000,000.25"
    );

    let asia_palette = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::Asia,
        ..ThemeConfig::default()
    })
    .palette;
    h.set_market_scheme(MarketColorScheme::Asia);
    h.set_language(Locale::En);
    h.pump_frames(4, 16.6);
    let price_after = find_node_by_text(h.window(), "66,500.00").expect("price asia");
    assert_eq!(
        h.window()
            .text_content(price_after.id)
            .unwrap()
            .style_override
            .as_ref()
            .unwrap()
            .color,
        asia_palette.market_down
    );
    assert_eq!(
        h.window()
            .resolve_tooltip(tb.ticker_items[0])
            .unwrap()
            .text
            .as_str(),
        "Last price: 66,500.00\n24h change: -500.00\n24h change %: -0.75%"
    );
    assert_eq!(
        h.window()
            .resolve_tooltip(tb.ticker_items[4])
            .unwrap()
            .text
            .as_str(),
        "24h volume (USDT): 860,000,000.25"
    );
}

#[test]
fn top_toolbar_narrow_width_progressive_hiding_no_clip_and_tooltip_dismiss() {
    let hub = Arc::new(MockCandlestickHub::new());
    let sel = hub.setup_binance_btc(vec![Adjustment::None]);
    let base_ts = 1_700_000_000_000i64;
    hub.set_on_candles(move |_| Ok(make_candles(60, base_ts, 60_000)));
    hub.set_rest_ticker(make_sample_ticker(
        sel.listing.clone(),
        base_ts + 60_000,
        "67000.00",
        "68888.88",
        (Some("69120.50"), Some("66400.00")),
        ("12345.678", Some("845231900.12")),
    ));

    let mut h = build_loaded_harness(Arc::clone(&hub), Some(sel), CandlestickTabConfig::default());
    h.resize(1100.0, 640.0);
    h.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t == "68,888.88")
    });
    h.pump_until_idle(30);

    let tb = inspect_top_toolbar(h.window());
    let visible_count_and_assert_prefix = |harness: &WidgetHarness| -> usize {
        let strip_r = harness.rect_of(tb.ticker_strip);
        let mask: Vec<bool> = tb
            .ticker_items
            .iter()
            .map(|&id| node_visible(harness.window(), id))
            .collect();
        let mut seen_hidden = false;
        for (idx, &vis) in mask.iter().enumerate() {
            if !vis {
                seen_hidden = true;
            } else {
                assert!(
                    !seen_hidden,
                    "ticker visibility must be a strict left-to-right prefix, got {mask:?}"
                );
                let r = harness.rect_of(tb.ticker_items[idx]);
                assert!(
                    r.origin.x.0 + r.size.width.0
                        <= strip_r.origin.x.0 + strip_r.size.width.0 + 1.0,
                    "visible ticker item {idx} must never be half-clipped"
                );
            }
        }
        assert!(node_visible(harness.window(), tb.status_holder));
        assert!(
            find_node_by_a11y(
                harness.window(),
                accesskit::Role::ComboBox,
                "Candlestick interval"
            )
            .is_some()
        );
        assert!(
            find_node_by_a11y(harness.window(), accesskit::Role::Button, "Indicators").is_some()
        );
        mask.into_iter().filter(|&v| v).count()
    };

    assert_eq!(visible_count_and_assert_prefix(&h), 5);

    h.hover_node(tb.ticker_items[4]);
    h.pump_frame(500.0);
    assert_eq!(
        h.window().active_tooltip().map(|(a, _)| a),
        Some(tb.ticker_items[4])
    );

    let mut counts = Vec::new();
    for width in [650.0f32, 540.0, 460.0, 390.0, 300.0, 240.0] {
        h.resize(width, 640.0);
        let settled = h.pump_until_idle(10);
        assert!(
            settled.idle,
            "resize to {width} must settle without oscillation"
        );
        let c = visible_count_and_assert_prefix(&h);
        counts.push(c);
        if c < 5 {
            assert_eq!(h.window().active_tooltip(), None);
        }
        for _ in 0..4 {
            assert!(h.pump_frame(16.6).idle);
        }
    }
    for pair in counts.windows(2) {
        assert!(
            pair[0] >= pair[1],
            "counts must decrease monotonically: {counts:?}"
        );
    }
    assert_eq!(*counts.last().unwrap(), 0);

    h.click_a11y(accesskit::Role::Button, "Indicators");
    h.pump_frames(3, 16.6);
    assert!(
        find_node_by_a11y(h.window(), accesskit::Role::TextInput, "Search indicators").is_some()
    );
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_frames(3, 16.6);

    h.resize(1100.0, 640.0);
    h.pump_frames(2, 16.6);
    assert_eq!(visible_count_and_assert_prefix(&h), 5);
}

#[test]
fn top_toolbar_ticker_persists_across_timeframe_switch_and_tab_warm_cache() {
    let hub = Arc::new(MockCandlestickHub::new());
    let route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let caps = CapabilitySet::EMPTY
        .with(CapabilityId::Candlesticks)
        .with(CapabilityId::Tickers);
    let btc_inst = Instrument::Spot {
        base: SmolStr::new_static("BTC"),
        quote: SmolStr::new_static("USDT"),
        disambiguator: None,
    };
    let eth_inst = Instrument::Spot {
        base: SmolStr::new_static("ETH"),
        quote: SmolStr::new_static("USDT"),
        disambiguator: None,
    };
    let btc_key = btc_inst.listing_key(route.clone());
    let eth_key = eth_inst.listing_key(route.clone());
    let make_info = |key: ListingKey, instrument: Instrument, native: &'static str| ListingInfo {
        key,
        instrument,
        status: ListingStatus::Trading,
        description: None,
        native_symbol: SmolStr::new_static(native),
        price_tick: parse_decimal("0.01").unwrap(),
        qty_step: parse_decimal("0.001").unwrap(),
        contract_size: None,
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: caps,
    };
    hub.inner.set_catalog(
        vec![ScopeDescriptor {
            route: route.clone(),
            capabilities: caps,
            has_catalog: true,
        }],
        vec![
            make_info(btc_key.clone(), btc_inst, "BTCUSDT"),
            make_info(eth_key.clone(), eth_inst, "ETHUSDT"),
        ],
    );
    hub.inner.state.write().timeframes.insert(
        route.clone(),
        vec![TimeFrame::Minute1, TimeFrame::Minute5, TimeFrame::Hour1],
    );
    hub.inner
        .state
        .write()
        .adjustments
        .insert(route, vec![Adjustment::None]);
    let base_ts = 1_700_000_000_000i64;
    hub.set_on_candles(move |_| Ok(make_candles(60, base_ts, 60_000)));
    hub.set_rest_ticker(make_sample_ticker(
        btc_key.clone(),
        base_ts + 60_000,
        "67000.00",
        "68888.88",
        (Some("69000.00"), Some("66000.00")),
        ("1234.5", Some("85000000")),
    ));
    hub.set_rest_ticker(make_sample_ticker(
        eth_key.clone(),
        base_ts + 60_000,
        "3200.00",
        "3456.78",
        (Some("3500.00"), Some("3150.00")),
        ("54321", Some("180000000")),
    ));

    let hub_for_setup = Arc::clone(&hub);
    let mut h = WidgetHarness::for_widget::<CandlestickWidget>(
        i18n_locales::catalog::embedded(),
        InstrumentTabsConfig::from_tabs(
            vec![
                InstrumentTabEntry {
                    id: TabId::new_static("t-btc"),
                    selection: Some(InstrumentSelection::new(btc_key)),
                    pinned: false,
                    config: CandlestickTabConfig::default(),
                },
                InstrumentTabEntry {
                    id: TabId::new_static("t-eth"),
                    selection: Some(InstrumentSelection::new(eth_key)),
                    pinned: false,
                    config: CandlestickTabConfig::default(),
                },
            ],
            0,
        ),
        move |_rt, services, _host| {
            services
                .insert::<dyn CatalogReader>(Arc::clone(&hub_for_setup) as Arc<dyn CatalogReader>);
            services.insert::<dyn MarketDataSource>(
                Arc::clone(&hub_for_setup) as Arc<dyn MarketDataSource>
            );
        },
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t == "68,888.88")
    });

    h.click_text("5m");
    h.pump_frames(2, 16.6);
    assert_contains_text(h.window(), "68,888.88");

    h.click_text("ETH/USDT");
    h.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t == "3,456.78")
    });

    hub.rest_tickers.lock().unwrap().clear();
    h.click_text("BTC/USDT");
    h.pump_frames(2, 16.6);
    assert_contains_text(h.window(), "68,888.88");
}

#[test]
fn timeframe_labels_localize_across_dropdown_quick_bar_and_tab_on_locale_switch() {
    let hub = Arc::new(MockCandlestickHub::new());
    let route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let caps = CapabilitySet::EMPTY.with(CapabilityId::Candlesticks);
    let btc_inst = Instrument::Spot {
        base: SmolStr::new_static("BTC"),
        quote: SmolStr::new_static("USDT"),
        disambiguator: None,
    };
    let btc_key = btc_inst.listing_key(route.clone());
    hub.inner.set_catalog(
        vec![ScopeDescriptor {
            route: route.clone(),
            capabilities: caps,
            has_catalog: true,
        }],
        vec![ListingInfo {
            key: btc_key.clone(),
            instrument: btc_inst,
            status: ListingStatus::Trading,
            description: None,
            native_symbol: SmolStr::new_static("BTCUSDT"),
            price_tick: parse_decimal("0.01").unwrap(),
            qty_step: parse_decimal("0.001").unwrap(),
            contract_size: None,
            quantity_kind: QuantityKind::BaseUnits,
            capabilities: caps,
        }],
    );
    hub.inner.state.write().timeframes.insert(
        route.clone(),
        vec![
            TimeFrame::Second1,
            TimeFrame::Minute1,
            TimeFrame::Minute15,
            TimeFrame::Hour4,
            TimeFrame::Day1,
            TimeFrame::Week1,
            TimeFrame::Month1,
            TimeFrame::Quarter1,
            TimeFrame::Year1,
        ],
    );
    hub.inner
        .state
        .write()
        .adjustments
        .insert(route, vec![Adjustment::None]);
    let last_tf = Arc::new(Mutex::new(TimeFrame::Minute1));
    let tf_rec = Arc::clone(&last_tf);
    hub.set_on_candles(move |q| {
        *tf_rec.lock().unwrap() = q.timeframe;
        Ok(make_candles(60, 1_700_000_000_000, 60_000))
    });

    let hub_for_setup = Arc::clone(&hub);
    let mut h = WidgetHarness::for_widget::<CandlestickWidget>(
        i18n_locales::catalog::embedded(),
        InstrumentTabsConfig::from_tabs(
            vec![InstrumentTabEntry {
                id: TabId::new_static("t-btc-i18n"),
                selection: Some(InstrumentSelection::new(btc_key)),
                pinned: true,
                config: CandlestickTabConfig::default(),
            }],
            0,
        ),
        move |_rt, services, _host| {
            services
                .insert::<dyn CatalogReader>(Arc::clone(&hub_for_setup) as Arc<dyn CatalogReader>);
            services.insert::<dyn MarketDataSource>(
                Arc::clone(&hub_for_setup) as Arc<dyn MarketDataSource>
            );
        },
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t.starts_with("O "))
    });
    h.pump_until_idle(30);

    assert_contains_text(h.window(), "BTC/USDT · 1m");
    let tf_en = find_node_by_a11y(
        h.window(),
        accesskit::Role::ComboBox,
        "Candlestick interval",
    )
    .expect("en timeframe select");
    assert_eq!(h.window().a11y_value(tf_en.id), Some("1m"));
    assert_contains_text(h.window(), "15m");
    assert_contains_text(h.window(), "4H");

    h.set_language(Locale::ZhCn);
    h.pump_frames(4, 16.6);

    assert_contains_text(h.window(), "BTC/USDT · 1分钟");
    assert_not_contains_text(h.window(), "BTC/USDT · 1m");
    let tf_zh = find_node_by_a11y(h.window(), accesskit::Role::ComboBox, "K 线周期")
        .expect("zh timeframe select");
    assert_eq!(h.window().a11y_value(tf_zh.id), Some("1分钟"));
    assert_contains_text(h.window(), "15分钟");
    assert_contains_text(h.window(), "4小时");
    assert_contains_text(h.window(), "1天");
    assert_contains_text(h.window(), "1周");
    assert_contains_text(h.window(), "1月");
    assert_not_contains_text(h.window(), "15m");
    assert_not_contains_text(h.window(), "4H");

    h.click_text("15分钟");
    h.pump_until(Duration::from_secs(2), |_| {
        *last_tf.lock().unwrap() == TimeFrame::Minute15
    });
    h.pump_frames(4, 16.6);
    assert_contains_text(h.window(), "BTC/USDT · 15分钟");
    let tf_zh_15 = find_node_by_a11y(h.window(), accesskit::Role::ComboBox, "K 线周期")
        .expect("zh timeframe select after quick click");
    assert_eq!(h.window().a11y_value(tf_zh_15.id), Some("15分钟"));

    h.click_a11y(accesskit::Role::ComboBox, "K 线周期");
    h.pump_frames(3, 16.6);
    assert!(find_node_by_a11y(h.window(), accesskit::Role::ListBoxOption, "1秒").is_some());
    assert!(find_node_by_a11y(h.window(), accesskit::Role::ListBoxOption, "4小时").is_some());
    assert!(find_node_by_a11y(h.window(), accesskit::Role::ListBoxOption, "1年").is_some());
    let q1_zh = find_node_by_a11y(h.window(), accesskit::Role::ListBoxOption, "1季度")
        .expect("zh 1季度 option");
    h.click(q1_zh.x + q1_zh.width * 0.5, q1_zh.y + q1_zh.height * 0.5);
    h.pump_until(Duration::from_secs(2), |_| {
        *last_tf.lock().unwrap() == TimeFrame::Quarter1
    });
    h.pump_frames(4, 16.6);
    assert_contains_text(h.window(), "BTC/USDT · 1季度");
    let tf_zh_q1 = find_node_by_a11y(h.window(), accesskit::Role::ComboBox, "K 线周期")
        .expect("zh timeframe select after dropdown pick");
    assert_eq!(h.window().a11y_value(tf_zh_q1.id), Some("1季度"));

    h.set_language(Locale::En);
    h.pump_frames(4, 16.6);
    assert_contains_text(h.window(), "BTC/USDT · 1Q");
    let tf_en_q1 = find_node_by_a11y(
        h.window(),
        accesskit::Role::ComboBox,
        "Candlestick interval",
    )
    .expect("en timeframe select after switching back");
    assert_eq!(h.window().a11y_value(tf_en_q1.id), Some("1Q"));
    assert_contains_text(h.window(), "15m");
    assert_contains_text(h.window(), "4H");
}

#[test]
fn chart_style_selector_placement_localization_switching_and_persistence() {
    let hub = Arc::new(MockCandlestickHub::new());
    let sel = hub.setup_binance_btc(vec![Adjustment::None]);
    let base_ts = 1_700_000_000_000i64;
    let mut candles = make_candles(120, base_ts, 60_000);
    for (i, c) in candles.iter_mut().enumerate() {
        let o = 60_000.0 + ((i as f64) * 0.25).sin() * 400.0;
        let cl = o + if i % 2 == 0 { 160.0 } else { -140.0 };
        let hi = o.max(cl) + 220.0;
        let lo = o.min(cl) - 210.0;
        c.open = Decimal::from_f64_retain(o).unwrap();
        c.close = Decimal::from_f64_retain(cl).unwrap();
        c.high = Decimal::from_f64_retain(hi).unwrap();
        c.low = Decimal::from_f64_retain(lo).unwrap();
    }
    let fetch_calls = Arc::new(AtomicUsize::new(0));
    let fetch_cb = Arc::clone(&fetch_calls);
    hub.set_on_candles(move |_| {
        fetch_cb.fetch_add(1, Ordering::SeqCst);
        Ok(candles.clone())
    });

    let mut h = build_loaded_harness(Arc::clone(&hub), Some(sel), all_subplots_config());
    h.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t.starts_with("O "))
    });
    h.pump_until_idle(60);
    assert_no_visible_text_overlap(h.window());

    let tf_node = find_node_by_a11y(
        h.window(),
        accesskit::Role::ComboBox,
        "Candlestick interval",
    )
    .expect("timeframe combobox");
    let style_node = find_node_by_a11y(h.window(), accesskit::Role::ComboBox, "Chart style")
        .expect("chart style combobox");
    let ind_node = find_node_by_a11y(h.window(), accesskit::Role::Button, "Indicators")
        .expect("indicators button");

    assert!(
        style_node.x >= tf_node.x + tf_node.width - 0.5,
        "chart style selector (x={}) must sit to the right of timeframe selector (right={})",
        style_node.x,
        tf_node.x + tf_node.width
    );
    assert!(
        style_node.x + style_node.width <= ind_node.x + 0.5,
        "chart style selector (right={}) must sit to the left of indicators button (x={})",
        style_node.x + style_node.width,
        ind_node.x
    );
    assert!(
        style_node.width < 56.0,
        "chart style trigger must be compact icon-only: width={}",
        style_node.width
    );
    {
        let w = h.window();
        let children = w.children(style_node.id);
        assert_eq!(children.len(), 2);
        assert!(w.text_content(children[0]).is_none());
        assert_eq!(
            w.image_content(children[0])
                .expect("style icon")
                .resource_id,
            IconName::ChartCandles.resource_id()
        );
        assert_eq!(w.a11y_value(style_node.id), Some("Candles"));
        assert!(
            w.tooltip(style_node.id)
                .is_some_and(|t| t.contains("Candles"))
        );
    }

    h.set_language(Locale::ZhCn);
    h.pump_frames(4, 16.6);
    assert_no_visible_text_overlap(h.window());
    let style_zh = find_node_by_a11y(h.window(), accesskit::Role::ComboBox, "图表样式")
        .expect("zh chart style combobox");
    assert_eq!(h.window().a11y_value(style_zh.id), Some("蜡烛图"));
    assert!(
        h.window()
            .tooltip(style_zh.id)
            .is_some_and(|t| t.contains("蜡烛图"))
    );
    h.click(
        style_zh.x + style_zh.width * 0.5,
        style_zh.y + style_zh.height * 0.5,
    );
    h.pump_frames(3, 16.6);
    for opt in ["蜡烛图", "空心K线", "美国线", "线形图", "阶梯线"] {
        assert!(
            find_node_by_a11y(h.window(), accesskit::Role::ListBoxOption, opt).is_some(),
            "missing zh chart style option: {opt}"
        );
    }
    h.key_tap(KeyCode::Escape, Modifiers::default());
    h.pump_frames(4, 16.6);

    h.set_language(Locale::En);
    h.pump_frames(4, 16.6);
    h.pump_until_idle(60);

    let main = inspect_pane(h.window(), "Candlestick");
    let fetches_before = fetch_calls.load(Ordering::SeqCst);
    let mut prev_img = h.readback();

    let sequence = [
        (
            "Hollow candles",
            IconName::ChartHollowCandles,
            ChartStyle::HollowCandles,
        ),
        ("Bars", IconName::ChartOhlcBars, ChartStyle::Bars),
        ("Line", IconName::ChartLine, ChartStyle::Line),
        ("Step line", IconName::ChartStepLine, ChartStyle::StepLine),
    ];

    for (label, expected_icon, expected_style) in sequence {
        let style_btn = find_node_by_a11y(h.window(), accesskit::Role::ComboBox, "Chart style")
            .expect("style select");
        let nodes_before = h.dom_nodes().len();
        h.click(
            style_btn.x + style_btn.width * 0.5,
            style_btn.y + style_btn.height * 0.5,
        );
        h.pump_frames(3, 16.6);

        let pane_builds_before = pane_chart_builds_total();
        let opt = find_node_by_a11y(h.window(), accesskit::Role::ListBoxOption, label)
            .unwrap_or_else(|| panic!("option {label} not found"));
        h.click(opt.x + opt.width * 0.5, opt.y + opt.height * 0.5);
        h.pump_until_idle(60);

        let pane_delta = pane_chart_builds_total().saturating_sub(pane_builds_before);
        assert_eq!(
            pane_delta, 1,
            "switching style to {label} must rebuild ONLY Main pane (0 subplot rebuilds), got {pane_delta}"
        );
        assert_eq!(
            h.dom_nodes().len(),
            nodes_before,
            "switching style to {label} must have zero residual DOM node churn"
        );
        assert_eq!(
            fetch_calls.load(Ordering::SeqCst),
            fetches_before,
            "switching style must not restart network feed"
        );

        let updated = find_node_by_a11y(h.window(), accesskit::Role::ComboBox, "Chart style")
            .expect("updated style select");
        assert_eq!(h.window().a11y_value(updated.id), Some(label));
        let icon_node = h.window().children(updated.id)[0];
        assert_eq!(
            h.window()
                .image_content(icon_node)
                .expect("icon")
                .resource_id,
            expected_icon.resource_id()
        );

        let cur_img = h.readback();
        assert_region_changed(&prev_img, &cur_img, main.plot_rect, 0.0005);
        prev_img = cur_img;

        let saved_doc = h.spy.saved_documents();
        let last_doc = saved_doc.last().expect("saved workspace doc");
        let saved_cfg: CandlestickTabConfig = match &last_doc.entries[0].layout {
            widget::persistence::WorkspaceLayout::Pane { pane } => match &pane.content {
                widget::persistence::PaneContentSpec::Widget { config, .. } => {
                    let tabs_cfg: InstrumentTabsConfig<CandlestickTabConfig> =
                        config.as_ref().expect("widget config").decode().unwrap();
                    tabs_cfg.tabs[0].config.clone()
                }
                _ => panic!("expected widget"),
            },
            _ => panic!("expected single pane"),
        };
        assert_eq!(saved_cfg.chart_style, expected_style);
    }
}

#[test]
fn live_candle_and_ticker_animation_zero_overshoot_breakout_new_bar_and_reduce_motion() {
    let hub = Arc::new(MockCandlestickHub::new());
    let sel = hub.setup_binance_btc(vec![Adjustment::None]);
    let base_ts = 1_700_000_000_000i64;
    let mut candles = make_candles(80, base_ts, 60_000);
    for c in &mut candles {
        c.open = Decimal::from_f64_retain(60_000.0).unwrap();
        c.high = Decimal::from_f64_retain(60_020.0).unwrap();
        c.low = Decimal::from_f64_retain(59_980.0).unwrap();
        c.close = Decimal::from_f64_retain(60_000.0).unwrap();
    }
    candles[60].high = Decimal::from_f64_retain(60_400.0).unwrap();
    candles[60].close = Decimal::from_f64_retain(60_350.0).unwrap();
    candles[65].low = Decimal::from_f64_retain(59_600.0).unwrap();
    candles[65].close = Decimal::from_f64_retain(59_650.0).unwrap();
    candles.last_mut().unwrap().is_closed = false;
    let last_ts = candles.last().unwrap().open_time.as_i64();
    hub.set_on_candles(move |_| Ok(candles.clone()));

    let mut cfg = CandlestickTabConfig::default();
    cfg.indicator.vol.enabled = false;
    cfg.sanitize();
    let mut h = build_loaded_harness(Arc::clone(&hub), Some(sel.clone()), cfg);
    h.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t.starts_with("O "))
            && hub.producer.lock().unwrap().is_some()
            && hub.ticker_producer.lock().unwrap().is_some()
    });
    h.pump_until_idle(60);

    let push_candle = |c: Candle| {
        let guard = hub.producer.lock().unwrap();
        let _ = guard.as_ref().expect("candle producer").try_push(c);
    };
    let push_ticker = |t: Ticker| {
        let guard = hub.ticker_producer.lock().unwrap();
        let _ = guard.as_ref().expect("ticker producer").try_push(t);
    };

    let main = inspect_pane(h.window(), "Candlestick");
    let last_price_box = h
        .window()
        .children(main.yaxis_box)
        .into_iter()
        .find(|&n| node_z(h.window(), n) == ui::app::LocalLayer::Raised as i32)
        .expect("last_price_box");

    let start_ty = h.window().node_motion(last_price_box).translate.y;
    let start_img = h.readback();
    let base_builds_before = base_chart_builds_total();
    let live_builds_before = live_chart_builds_total();
    let nodes_before = h.dom_nodes().len();

    push_candle(Candle {
        open_time: UnixMillis::new(last_ts).unwrap(),
        open: Decimal::from_f64_retain(60_000.0).unwrap(),
        high: Decimal::from_f64_retain(60_260.0).unwrap(),
        low: Decimal::from_f64_retain(59_980.0).unwrap(),
        close: Decimal::from_f64_retain(60_240.0).unwrap(),
        volume: Decimal::from_f64_retain(800.0).unwrap(),
        quote_volume: Decimal::ZERO,
        is_closed: false,
    });

    let mut samples_ty = Vec::new();
    h.pump_until(Duration::from_secs(2), |harness| {
        harness.visible_texts().iter().any(|t| t == "C 60,240.00")
    });
    assert_contains_text(h.window(), "60,240.00");
    samples_ty.push(h.window().node_motion(last_price_box).translate.y);
    let mut mid_img = None;
    for frame in 1..12 {
        h.pump_frame(16.6);
        let ty = h.window().node_motion(last_price_box).translate.y;
        samples_ty.push(ty);
        if frame == 3 {
            mid_img = Some(h.readback());
        }
    }
    let settled_out = h.pump_until_idle(60);
    assert!(settled_out.idle);
    let end_ty = h.window().node_motion(last_price_box).translate.y;
    let end_img = h.readback();

    assert!(
        end_ty < start_ty - 15.0,
        "upward price jump must move last_price_box upward: start={start_ty} end={end_ty}"
    );
    assert!(
        samples_ty
            .iter()
            .any(|&ty| ty < start_ty - 2.0 && ty > end_ty + 2.0),
        "live animation must pass through smooth intermediate frames: start={start_ty} samples={samples_ty:?} end={end_ty}"
    );
    for &ty in &samples_ty {
        assert!(
            ty <= start_ty + 0.05 && ty >= end_ty - 0.05,
            "zero overshoot violated: ty={ty} outside [{end_ty}, {start_ty}]"
        );
    }
    assert_region_changed(
        &start_img,
        mid_img.as_ref().unwrap(),
        main.plot_rect,
        0.0002,
    );
    assert_region_changed(mid_img.as_ref().unwrap(), &end_img, main.plot_rect, 0.0002);
    assert_eq!(
        base_chart_builds_total(),
        base_builds_before,
        "in-range live animation must trigger ZERO base chart rebuilds"
    );
    assert!(
        live_chart_builds_total() > live_builds_before + 4,
        "live chart overlay must animate across multiple frames"
    );
    assert_eq!(h.dom_nodes().len(), nodes_before);

    for _ in 0..5 {
        assert!(
            h.pump_frame(16.6).idle,
            "settled live animation must produce zero idle redraws"
        );
    }

    let ticker_start_ty = end_ty;
    push_ticker(Ticker {
        listing: sel.listing,
        timestamp: UnixMillis::new(last_ts + 5_000).unwrap(),
        monotonic_id: Some(10),
        open: Decimal::from_f64_retain(60_000.0).unwrap(),
        high: Some(Decimal::from_f64_retain(60_500.0).unwrap()),
        low: Some(Decimal::from_f64_retain(59_500.0).unwrap()),
        last: Decimal::from_f64_retain(59_820.0).unwrap(),
        volume: Decimal::from_f64_retain(1000.0).unwrap(),
        quote_volume: None,
        mark_price: None,
        index_price: None,
    });
    let mut ticker_tys = Vec::new();
    h.pump_until(Duration::from_secs(2), |harness| {
        harness.visible_texts().iter().any(|t| t == "C 59,820.00")
    });
    ticker_tys.push(h.window().node_motion(last_price_box).translate.y);
    for _ in 1..10 {
        h.pump_frame(16.6);
        ticker_tys.push(h.window().node_motion(last_price_box).translate.y);
    }
    h.pump_until_idle(60);
    let ticker_end_ty = h.window().node_motion(last_price_box).translate.y;
    assert!(ticker_end_ty > ticker_start_ty + 20.0);
    assert!(
        ticker_tys
            .iter()
            .any(|&ty| ty > ticker_start_ty + 2.0 && ty < ticker_end_ty - 2.0),
        "ticker fusion update must animate smoothly: start={ticker_start_ty} samples={ticker_tys:?} end={ticker_end_ty}"
    );
    for &ty in &ticker_tys {
        assert!(ty >= ticker_start_ty - 0.05 && ty <= ticker_end_ty + 0.05);
    }

    let breakout_before = base_chart_builds_total();
    push_candle(Candle {
        open_time: UnixMillis::new(last_ts).unwrap(),
        open: Decimal::from_f64_retain(60_000.0).unwrap(),
        high: Decimal::from_f64_retain(60_950.0).unwrap(),
        low: Decimal::from_f64_retain(59_820.0).unwrap(),
        close: Decimal::from_f64_retain(60_900.0).unwrap(),
        volume: Decimal::from_f64_retain(900.0).unwrap(),
        quote_volume: Decimal::ZERO,
        is_closed: false,
    });
    h.pump_until(Duration::from_secs(2), |harness| {
        harness.visible_texts().iter().any(|t| t == "C 60,900.00")
    });
    h.pump_frames(4, 16.6);
    assert!(
        base_chart_builds_total() > breakout_before,
        "auto-Y breakout must smoothly update base transform"
    );
    let breakout_idle = h.pump_until_idle(80);
    assert!(breakout_idle.idle);

    let new_bar_ts = last_ts + 60_000;
    let new_bar_start_ty = h.window().node_motion(last_price_box).translate.y;
    push_candle(Candle {
        open_time: UnixMillis::new(new_bar_ts).unwrap(),
        open: Decimal::from_f64_retain(60_900.0).unwrap(),
        high: Decimal::from_f64_retain(60_900.0).unwrap(),
        low: Decimal::from_f64_retain(60_200.0).unwrap(),
        close: Decimal::from_f64_retain(60_250.0).unwrap(),
        volume: Decimal::from_f64_retain(20.0).unwrap(),
        quote_volume: Decimal::ZERO,
        is_closed: false,
    });
    let mut new_bar_tys = Vec::new();
    h.pump_until(Duration::from_secs(2), |harness| {
        harness.visible_texts().iter().any(|t| t == "C 60,250.00")
    });
    new_bar_tys.push(h.window().node_motion(last_price_box).translate.y);
    for _ in 1..8 {
        h.pump_frame(16.6);
        new_bar_tys.push(h.window().node_motion(last_price_box).translate.y);
    }
    h.pump_until_idle(60);
    let new_bar_end_ty = h.window().node_motion(last_price_box).translate.y;
    assert!(new_bar_end_ty > new_bar_start_ty + 15.0);
    assert!(
        new_bar_tys
            .iter()
            .any(|&ty| ty > new_bar_start_ty + 2.0 && ty < new_bar_end_ty - 2.0),
        "newly appended bar must expand smoothly from open: start={new_bar_start_ty} samples={new_bar_tys:?} end={new_bar_end_ty}"
    );

    h.set_reduce_motion(true);
    let rm_before_ty = h.window().node_motion(last_price_box).translate.y;
    push_candle(Candle {
        open_time: UnixMillis::new(new_bar_ts).unwrap(),
        open: Decimal::from_f64_retain(60_900.0).unwrap(),
        high: Decimal::from_f64_retain(60_900.0).unwrap(),
        low: Decimal::from_f64_retain(60_200.0).unwrap(),
        close: Decimal::from_f64_retain(60_750.0).unwrap(),
        volume: Decimal::from_f64_retain(35.0).unwrap(),
        quote_volume: Decimal::ZERO,
        is_closed: false,
    });
    h.pump_until(Duration::from_secs(2), |harness| {
        harness.visible_texts().iter().any(|t| t == "C 60,750.00")
    });
    let rm_frame1_ty = h.window().node_motion(last_price_box).translate.y;
    assert!(
        rm_frame1_ty < rm_before_ty - 10.0,
        "reduce_motion must snap immediately on frame 1: before={rm_before_ty} frame1={rm_frame1_ty}"
    );
    let rm_frame2 = h.pump_frame(16.6);
    let rm_frame2_ty = h.window().node_motion(last_price_box).translate.y;
    assert!(
        (rm_frame2_ty - rm_frame1_ty).abs() < 0.05 && rm_frame2.idle,
        "reduce_motion must settle with zero follow-up animation frames: f1={rm_frame1_ty} f2={rm_frame2_ty} idle={}",
        rm_frame2.idle
    );
}

#[test]
fn yaxis_price_pill_countdown_stays_visible_at_zero_and_resumes_on_new_bar() {
    let hub = Arc::new(MockCandlestickHub::new());
    let sel = hub.setup_binance_btc(vec![Adjustment::None]);
    let expired_candles = make_candles(40, 1_700_000_000_000i64, 60_000);
    hub.set_on_candles(move |_| Ok(expired_candles.clone()));

    let mut cfg = CandlestickTabConfig {
        timeframe: TimeFrame::Minute1,
        ..Default::default()
    };
    cfg.indicator.vol.enabled = false;
    cfg.sanitize();
    let mut h_expired = build_loaded_harness(Arc::clone(&hub), Some(sel), cfg.clone());
    h_expired.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t.starts_with("O "))
    });
    h_expired.pump_until_idle(40);

    let expired_main = inspect_pane(h_expired.window(), "Candlestick");
    let expired_pill = h_expired
        .window()
        .children(expired_main.yaxis_box)
        .into_iter()
        .find(|&n| node_z(h_expired.window(), n) == ui::app::LocalLayer::Raised as i32)
        .expect("expired last_price_box");
    let expired_cd = h_expired.window().children(expired_pill)[1];
    assert!(
        h_expired
            .window()
            .layout_style(expired_cd)
            .is_some_and(|l| !l.is_display_none())
    );
    assert_eq!(h_expired.window().text(expired_cd), Some("00:00"));
    assert!(
        h_expired
            .window()
            .node_rect(expired_cd)
            .is_some_and(|r| r.size.height.value() > 0.0)
    );
    assert!(h_expired.pump_frame(16.6).idle);

    let live_hub = Arc::new(MockCandlestickHub::new());
    let live_sel = live_hub.setup_binance_btc(vec![Adjustment::None]);
    let live_start_ts = now_unix_ms() - 57_600 - 39 * 60_000;
    let mut live_candles = make_candles(40, live_start_ts, 60_000);
    live_candles.last_mut().unwrap().is_closed = false;
    live_hub.set_on_candles(move |_| Ok(live_candles.clone()));

    let mut h = build_loaded_harness(Arc::clone(&live_hub), Some(live_sel), cfg);
    h.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t.starts_with("O "))
            && live_hub.producer.lock().unwrap().is_some()
    });
    h.pump_frames(2, 16.6);

    let main = inspect_pane(h.window(), "Candlestick");
    let last_price_box = h
        .window()
        .children(main.yaxis_box)
        .into_iter()
        .find(|&n| node_z(h.window(), n) == ui::app::LocalLayer::Raised as i32)
        .expect("last_price_box");
    let countdown_node = h.window().children(last_price_box)[1];
    assert!(
        h.window()
            .layout_style(countdown_node)
            .is_some_and(|l| !l.is_display_none())
    );
    let initial_cd = h.window().text(countdown_node).unwrap_or("").to_string();
    assert!(
        initial_cd != "00:00" && initial_cd.starts_with("00:0"),
        "expected active live countdown before reaching zero, got `{initial_cd}`"
    );

    h.pump_until(Duration::from_secs(4), |harness| {
        harness.window().text(countdown_node) == Some("00:00")
    });
    assert!(
        h.window()
            .layout_style(countdown_node)
            .is_some_and(|l| !l.is_display_none()),
        "countdown node must stay visible at 00:00"
    );
    assert_eq!(h.window().text(countdown_node), Some("00:00"));
    assert!(
        h.window()
            .node_rect(countdown_node)
            .is_some_and(|r| r.size.height.value() > 0.0)
    );
    let settled = h.pump_until_idle(30);
    assert!(settled.idle);
    assert!(h.pump_frame(16.6).idle);
    assert_eq!(h.window().text(countdown_node), Some("00:00"));

    let next_open_ts = now_unix_ms();
    {
        let guard = live_hub.producer.lock().unwrap();
        let prod = guard.as_ref().expect("candle producer");
        let _ = prod.try_push(Candle {
            open_time: UnixMillis::new(next_open_ts).unwrap(),
            open: dec(62_000.0),
            high: dec(62_100.0),
            low: dec(61_950.0),
            close: dec(62_050.0),
            volume: dec(100.0),
            quote_volume: Decimal::ZERO,
            is_closed: false,
        });
    }
    h.pump_until(Duration::from_secs(2), |harness| {
        harness
            .window()
            .text(countdown_node)
            .is_some_and(|t| t != "00:00" && t.starts_with("00:5"))
    });
    assert!(
        h.window()
            .layout_style(countdown_node)
            .is_some_and(|l| !l.is_display_none())
    );
}

#[test]
fn floating_huds_are_borderless_with_shadow_and_axis_capsules_keep_base_radius() {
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

    let rsi_yx = rsi.yaxis_rect.origin.x.value() + rsi.yaxis_rect.size.width.value() * 0.5;
    let rsi_yy = rsi.yaxis_rect.origin.y.value() + rsi.yaxis_rect.size.height.value() * 0.5;
    h.drag((rsi_yx, rsi_yy), (rsi_yx, rsi_yy - 40.0), 3);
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

    let assert_hud_and_capsules = |window: &ui::app::Window, theme: &Theme| {
        let base_radii = CornerRadii::all(theme.radius.base);

        for (name, node) in [
            ("auto_y_panel", rsi_reset_panel),
            ("hover_actions", rsi_actions_panel),
        ] {
            let vis = window
                .visual_style(node)
                .unwrap_or_else(|| panic!("{name} visual style"));
            assert_eq!(vis.border.width, px(0.0), "{name} must be borderless");
            assert_eq!(
                vis.shadow,
                Some(theme.palette.shadow_tooltip),
                "{name} must apply shadow_tooltip"
            );
            assert_eq!(vis.corner_radius, base_radii, "{name} must use radius.base");
        }

        let last_price_box = window
            .children(main.yaxis_box)
            .into_iter()
            .find(|&n| node_z(window, n) == ui::app::LocalLayer::Raised as i32)
            .expect("last_price_box");
        assert_eq!(
            window
                .visual_style(last_price_box)
                .expect("last_price_box style")
                .corner_radius,
            base_radii,
            "last_price_box must use radius.base"
        );

        let mut sub_badge_count = 0usize;
        for p in [&vol, &macd, &rsi, &kdj] {
            for n in window.children(p.yaxis_box) {
                if node_z(window, n) == ui::app::LocalLayer::Raised as i32
                    && window.layout_style(n).is_some_and(|l| !l.is_display_none())
                {
                    sub_badge_count += 1;
                    assert_eq!(
                        window
                            .visual_style(n)
                            .expect("sub_badge style")
                            .corner_radius,
                        base_radii,
                        "sub_badges must use radius.base"
                    );
                }
            }
        }
        assert!(sub_badge_count > 0, "expected visible subplot badges");

        assert_eq!(
            window
                .visual_style(main.hover_y_pill)
                .expect("main hover_y_pill style")
                .corner_radius,
            base_radii,
            "main hover_y_pill must use radius.base"
        );
        assert_eq!(
            window
                .visual_style(rsi.hover_y_pill)
                .expect("rsi hover_y_pill style")
                .corner_radius,
            base_radii,
            "rsi hover_y_pill must use radius.base"
        );
        assert_eq!(
            window
                .visual_style(hover_x_pill)
                .expect("hover_x_pill style")
                .corner_radius,
            base_radii,
            "hover_x_pill must use radius.base"
        );
    };

    let mut theme = Theme::dark();
    assert_hud_and_capsules(h.window(), &theme);

    h.set_market_scheme(MarketColorScheme::Asia);
    h.pump_frames(3, 16.6);
    theme = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::Asia,
        ..ThemeConfig::default()
    });
    assert_hud_and_capsules(h.window(), &theme);
}

#[test]
fn indicator_modal_scroll_area_floating_scrollbars_and_overflow() {
    let hub = Arc::new(MockCandlestickHub::new());
    let sel = hub.setup_binance_btc(vec![Adjustment::None]);
    hub.set_on_candles(|_| Ok(make_candles(80, 1_700_000_000_000, 60_000)));

    let mut cfg = CandlestickTabConfig::default();
    cfg.indicator.ma.lines = (0..6)
        .map(|i| widget_candlestick::config::IndicatorLineConfig::new(5 + i * 5, i as u8))
        .collect();
    let mut h = build_loaded_harness(Arc::clone(&hub), Some(sel), cfg);
    h.resize(900.0, 360.0);
    h.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t.starts_with("O "))
    });
    h.pump_until_idle(60);

    h.click_a11y(accesskit::Role::Button, "Indicators");
    h.pump_frames(4, 16.6);
    assert_has_a11y_role(h.window(), accesskit::Role::Dialog, "Chart settings");

    let mut scroll_views: Vec<_> = h
        .dom_nodes()
        .into_iter()
        .filter(|n| n.visible && n.a11y_role == Some(accesskit::Role::ScrollView))
        .collect();
    scroll_views.sort_by(|a, b| a.x.total_cmp(&b.x));
    assert_eq!(
        scroll_views.len(),
        2,
        "IndicatorModal must mount ScrollArea for both list_slot and detail_slot"
    );

    let list_vp = scroll_views[0].id;
    let detail_vp = scroll_views[1].id;
    assert!(
        h.window().scroll_max_offset(list_vp).y.value() > 1.0,
        "list ScrollArea must overflow at compact modal height"
    );
    assert!(
        h.window().scroll_max_offset(detail_vp).y.value() > 1.0,
        "detail ScrollArea must overflow when content exceeds viewport height"
    );

    for vp in [list_vp, detail_vp] {
        let outer = h.window().parent(vp).expect("scroll area outer");
        let mut thumb_rect = None;
        let mut hit_rect = None;
        for c in h.window().children(outer) {
            let m = h.window().node_motion(c);
            if let Some(r) = m.rect_override()
                && r[2] > 0.5
                && r[3] > 0.5
            {
                if m.opacity.is_some() {
                    thumb_rect = Some(r);
                } else {
                    hit_rect = Some(r);
                }
            }
        }
        let tr = thumb_rect.expect("modal ScrollArea floating 3px thumb");
        let hr = hit_rect.expect("modal ScrollArea hit target");
        assert!((tr[2] - 3.0).abs() < 0.2, "rest thumb width must be 3px");
        let dx = hr[0] + hr[2] * 0.5;
        let dy = hr[1] + hr[3] * 0.5;
        h.drag((dx, dy), (dx, dy + 40.0), 4);
        h.pump_frames(3, 16.6);
        assert!(
            h.window().scroll_offset(vp).y.value() > 0.0,
            "dragging modal ScrollArea thumb must scroll viewport"
        );
    }
}

#[test]
fn empty_zero_venues_disconnect_preserves_selection_stops_streams_and_reconnect_resumes() {
    let empty_hub = Arc::new(MockCandlestickHub::new());
    let mut empty_h = build_loaded_harness(empty_hub, None, CandlestickTabConfig::default());
    empty_h.pump_frames(4, 16.6);
    assert_contains_text(empty_h.window(), "Select instrument");
    assert_eq!(
        empty_h
            .manager
            .stage()
            .pane_widget_ref::<CandlestickWidget>(&empty_h.primary_pane)
            .expect("candlestick")
            .referenced_venues(),
        VenueMask::EMPTY
    );
    empty_h.click_a11y(accesskit::Role::Button, "Select instrument");
    empty_h.pump_frames(2, 16.6);
    assert_eq!(empty_h.spy.picker_requests().len(), 1);
    let primary = empty_h.primary_pane.clone();
    empty_h.trigger_surface_action(&primary, ACTION_SELECT_INSTRUMENT);
    assert_eq!(empty_h.spy.picker_requests().len(), 2);

    let hub = Arc::new(MockCandlestickHub::new());
    let sel = hub.setup_binance_btc(vec![Adjustment::None]);
    let candles = make_candles(80, 1_700_000_000_000, 60_000);
    hub.set_on_candles(move |_| Ok(candles.clone()));

    let mut h = build_loaded_harness(
        Arc::clone(&hub),
        Some(sel.clone()),
        CandlestickTabConfig::default(),
    );
    h.set_venue_state(VenueId::Binance, VenueLoadState::Loaded);
    h.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t.starts_with("O "))
    });
    assert_eq!(
        h.manager
            .stage()
            .pane_widget_ref::<CandlestickWidget>(&h.primary_pane)
            .expect("candlestick")
            .referenced_venues(),
        VenueMask::single(VenueId::Binance)
    );

    hub.clear_catalog();
    h.bump_catalog();
    h.set_venue_state(VenueId::Binance, VenueLoadState::Unloaded);
    h.pump_frames(4, 16.6);

    assert_contains_text(h.window(), "Binance Disconnected");
    assert_contains_text(h.window(), "Connect Binance");
    assert_contains_text(h.window(), "Switch Instrument");
    {
        let w = h
            .manager
            .stage()
            .pane_widget_ref::<CandlestickWidget>(&h.primary_pane)
            .expect("candlestick");
        assert_eq!(w.active_selection(), Some(sel.clone()));
        assert_eq!(w.tabs().config().tabs.len(), 1);
        assert_eq!(w.tabs().config().tabs[0].selection, Some(sel.clone()));
        assert_eq!(w.referenced_venues(), VenueMask::single(VenueId::Binance));
    }
    h.pump_until(Duration::from_secs(2), |_| {
        hub.producer
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|p| p.is_closed())
    });

    h.click_a11y(accesskit::Role::Button, "Connect Binance");
    h.pump_frames(2, 16.6);
    assert_eq!(
        h.spy.venue_requests(),
        vec![VenueHostRequest::Connect(VenueId::Binance)]
    );

    h.set_venue_state(VenueId::Binance, VenueLoadState::Loading);
    assert_contains_text(h.window(), "Connecting Binance...");

    h.set_venue_state(
        VenueId::Binance,
        VenueLoadState::Failed(MarketError::Timeout),
    );
    assert_contains_text(h.window(), "Retry");
    h.click_a11y(accesskit::Role::Button, "Retry");
    h.pump_frames(2, 16.6);
    assert_eq!(
        h.spy.venue_requests(),
        vec![
            VenueHostRequest::Connect(VenueId::Binance),
            VenueHostRequest::Connect(VenueId::Binance),
        ]
    );

    h.set_venue_needs_credentials(VenueId::Binance, true);
    assert_contains_text(h.window(), "Configure Credentials");
    h.click_a11y(accesskit::Role::Button, "Configure Credentials");
    h.pump_frames(2, 16.6);
    assert_eq!(
        h.spy.venue_requests().last(),
        Some(&VenueHostRequest::ConfigureCredentials(VenueId::Binance))
    );

    h.click_a11y(accesskit::Role::Button, "Switch Instrument");
    h.pump_frames(2, 16.6);
    assert_eq!(h.spy.picker_requests().len(), 1);

    h.set_venue_needs_credentials(VenueId::Binance, false);
    let _ = hub.setup_binance_btc(vec![Adjustment::None]);
    h.bump_catalog();
    h.set_venue_state(VenueId::Binance, VenueLoadState::Loaded);
    h.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t.starts_with("O "))
    });
    assert_not_contains_text(h.window(), "Binance Disconnected");
    assert_eq!(
        h.manager
            .stage()
            .pane_widget_ref::<CandlestickWidget>(&h.primary_pane)
            .expect("candlestick")
            .active_selection(),
        Some(sel)
    );
}

#[test]
fn rapid_inmemory_connect_disconnect_credentials_reconnect_preserves_multitab_config() {
    let hub = Arc::new(MockCandlestickHub::new());
    let bin_route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let okx_route = VenueRoute::new_static(VenueId::Okx, OKX_SWAP);
    let caps = CapabilitySet::EMPTY
        .with(CapabilityId::Candlesticks)
        .with(CapabilityId::Tickers);
    let btc_inst = Instrument::Spot {
        base: SmolStr::new_static("BTC"),
        quote: SmolStr::new_static("USDT"),
        disambiguator: None,
    };
    let eth_inst = Instrument::Perpetual {
        base: SmolStr::new_static("ETH"),
        quote: SmolStr::new_static("USDT"),
        settle: SmolStr::new_static("USDT"),
    };
    let btc_key = btc_inst.listing_key(bin_route.clone());
    let eth_key = eth_inst.listing_key(okx_route.clone());
    let btc_info = ListingInfo {
        key: btc_key.clone(),
        instrument: btc_inst,
        status: ListingStatus::Trading,
        description: None,
        native_symbol: SmolStr::new_static("BTCUSDT"),
        price_tick: parse_decimal("0.01").unwrap(),
        qty_step: parse_decimal("0.0001").unwrap(),
        contract_size: None,
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: caps,
    };
    let eth_info = ListingInfo {
        key: eth_key.clone(),
        instrument: eth_inst,
        status: ListingStatus::Trading,
        description: None,
        native_symbol: SmolStr::new_static("ETH-USDT-SWAP"),
        price_tick: parse_decimal("0.01").unwrap(),
        qty_step: parse_decimal("0.01").unwrap(),
        contract_size: None,
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: caps,
    };

    hub.inner.set_venue_load_fixture(
        VenueId::Binance,
        vec![ScopeDescriptor {
            route: bin_route.clone(),
            capabilities: caps,
            has_catalog: true,
        }],
        vec![btc_info],
    );
    hub.inner.set_venue_load_fixture(
        VenueId::Okx,
        vec![ScopeDescriptor {
            route: okx_route.clone(),
            capabilities: caps,
            has_catalog: true,
        }],
        vec![eth_info],
    );
    {
        let mut st = hub.inner.state.write();
        st.timeframes.insert(
            bin_route.clone(),
            vec![TimeFrame::Minute5, TimeFrame::Hour1],
        );
        st.timeframes.insert(
            okx_route.clone(),
            vec![TimeFrame::Minute15, TimeFrame::Hour4],
        );
        st.adjustments.insert(bin_route, vec![Adjustment::None]);
        st.adjustments.insert(okx_route, vec![Adjustment::None]);
    }

    let candles = make_candles(60, 1_700_000_000_000, 300_000);
    hub.set_on_candles(move |_| Ok(candles.clone()));

    let btc_sel = InstrumentSelection::new(btc_key);
    let eth_sel = InstrumentSelection::new(eth_key);
    let tab1_cfg = CandlestickTabConfig {
        timeframe: TimeFrame::Minute5,
        chart_style: ChartStyle::HollowCandles,
        ..CandlestickTabConfig::default()
    };
    let tab2_cfg = CandlestickTabConfig {
        timeframe: TimeFrame::Hour4,
        price_scale: PriceScaleMode::Percent,
        ..CandlestickTabConfig::default()
    };

    let mut t1 = InstrumentTabEntry::with_selection(btc_sel.clone(), true);
    t1.config = tab1_cfg;
    let mut t2 = InstrumentTabEntry::with_selection(eth_sel.clone(), false);
    t2.config = tab2_cfg;
    let cfg = InstrumentTabsConfig::from_tabs(vec![t1, t2], 0);

    let hub_srv = Arc::clone(&hub);
    let mut h = WidgetHarness::for_widget::<CandlestickWidget>(
        i18n_locales::catalog::embedded(),
        cfg,
        move |_rt, services, _host| {
            services.insert::<dyn CatalogReader>(Arc::clone(&hub_srv) as Arc<dyn CatalogReader>);
            services
                .insert::<dyn MarketDataSource>(Arc::clone(&hub_srv) as Arc<dyn MarketDataSource>);
        },
    );
    assert!(h.spy.venue_requests().is_empty());

    for cycle in 0..2 {
        h.runtime
            .block_on(hub.inner.load(VenueId::Binance))
            .expect("load binance");
        h.runtime
            .block_on(hub.inner.load(VenueId::Okx))
            .expect("load okx");
        h.sync_venue_directory(&hub.inner);
        h.bump_catalog();
        h.pump_until(Duration::from_secs(3), |harness| {
            harness.visible_texts().iter().any(|t| t.starts_with("O "))
        });
        assert!(hub.producer.lock().expect("lock").is_some());

        h.runtime.block_on(hub.inner.disconnect(VenueId::Binance));
        h.sync_venue_directory(&hub.inner);
        h.bump_catalog();
        h.pump_frames(3, 16.6);
        assert_contains_text(h.window(), "Binance Disconnected");
        assert!(
            hub.producer
                .lock()
                .expect("lock")
                .as_ref()
                .is_some_and(|p| p.is_closed())
        );

        h.set_venue_needs_credentials(VenueId::Binance, true);
        h.pump_frames(2, 16.6);
        assert_contains_text(h.window(), "Configure Credentials");

        h.set_venue_needs_credentials(VenueId::Binance, false);
        h.pump_frames(2, 16.6);
        if cycle == 0 {
            assert_contains_text(h.window(), "Connect Binance");
        }

        let tabs_cfg = h
            .manager
            .stage()
            .pane_widget_ref::<CandlestickWidget>(&h.primary_pane)
            .expect("candlestick")
            .tabs()
            .config();
        assert_eq!(tabs_cfg.tabs.len(), 2);
        assert_eq!(tabs_cfg.tabs[0].selection, Some(btc_sel.clone()));
        assert!(tabs_cfg.tabs[0].pinned);
        assert_eq!(tabs_cfg.tabs[0].config.timeframe, TimeFrame::Minute5);
        assert_eq!(
            tabs_cfg.tabs[0].config.chart_style,
            ChartStyle::HollowCandles
        );
        assert_eq!(tabs_cfg.tabs[1].selection, Some(eth_sel.clone()));
        assert_eq!(tabs_cfg.tabs[1].config.timeframe, TimeFrame::Hour4);
        assert_eq!(tabs_cfg.tabs[1].config.price_scale, PriceScaleMode::Percent);
    }

    h.runtime
        .block_on(hub.inner.load(VenueId::Binance))
        .expect("reload binance");
    h.sync_venue_directory(&hub.inner);
    h.bump_catalog();
    h.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t.starts_with("O "))
    });
    assert_not_contains_text(h.window(), "Binance Disconnected");
}
