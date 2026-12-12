use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use candlestick::{
    CandlestickTabConfig, CandlestickWidget, ChartTimeZone, PriceScaleMode,
    widget::base_chart_builds_total,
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
    headless::HeadlessBackend,
    math::{LogicalPoint, LogicalRect, LogicalSize, px},
    style::Cursor,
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

    let canvas =
        find_node_by_a11y(h.window(), accesskit::Role::Canvas, "Candlestick").expect("canvas");
    let plot_rect = LogicalRect::new(
        px(canvas.x),
        px(canvas.y),
        px(canvas.width),
        px(canvas.height),
    );
    assert_region_non_uniform(&img_before, plot_rect);

    let nodes_before = h.dom_nodes().len();
    let builds_before = base_chart_builds_total();
    h.hover(
        canvas.x + canvas.width * 0.45,
        canvas.y + canvas.height * 0.42,
    );
    h.hover(
        canvas.x + canvas.width * 0.55,
        canvas.y + canvas.height * 0.58,
    );
    let img_after = h.readback();

    assert_eq!(h.dom_nodes().len(), nodes_before);
    assert_eq!(base_chart_builds_total(), builds_before);
    assert_region_changed(&img_before, &img_after, plot_rect, 0.0005);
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
    let hub = Arc::new(MockCandlestickHub::new());
    let sel = hub.setup_binance_btc(vec![Adjustment::None]);
    hub.set_on_candles(|_| Ok(make_candles(80, 1_700_000_000_000, 60_000)));

    let mut h = build_loaded_harness(Arc::clone(&hub), Some(sel), CandlestickTabConfig::default());
    h.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t.starts_with("O "))
    });
    h.pump_until_idle(60);

    let canvas =
        find_node_by_a11y(h.window(), accesskit::Role::Canvas, "Candlestick").expect("canvas");
    let plot_rect = LogicalRect::new(
        px(canvas.x),
        px(canvas.y),
        px(canvas.width),
        px(canvas.height),
    );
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
    assert_region_changed(&img_before, &img_after, plot_rect, 0.002);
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
fn axis_drag_conditional_reset_buttons_and_older_prefetch() {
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

    let canvas =
        find_node_by_a11y(h.window(), accesskit::Role::Canvas, "Candlestick").expect("canvas");

    let yaxis_x = canvas.x + canvas.width + 20.0;
    let yaxis_y = canvas.y + canvas.height * 0.5;
    h.drag((yaxis_x, yaxis_y), (yaxis_x, yaxis_y + 80.0), 6);
    h.pump_frames(4, 16.6);
    assert_contains_text(h.window(), "Reset Y");
    h.click_text("Reset Y");
    h.pump_frames(4, 16.6);
    assert_not_contains_text(h.window(), "Reset Y");

    let xaxis_x = canvas.x + canvas.width * 0.5;
    let xaxis_y = canvas.y + canvas.height + 10.0;
    h.drag((xaxis_x, xaxis_y), (xaxis_x - 90.0, xaxis_y), 6);
    h.pump_frames(4, 16.6);
    assert_contains_text(h.window(), "Reset X");
    h.click_text("Reset X");
    h.pump_frames(4, 16.6);
    assert_not_contains_text(h.window(), "Reset X");

    h.drag(
        (canvas.x + 80.0, canvas.y + canvas.height * 0.5),
        (
            canvas.x + canvas.width - 40.0,
            canvas.y + canvas.height * 0.5,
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

    let canvas =
        find_node_by_a11y(h.window(), accesskit::Role::Canvas, "Candlestick").expect("canvas");
    let drag_start = LogicalPoint::new(
        px(canvas.x + canvas.width * 0.5),
        px(canvas.y + canvas.height * 0.4),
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
    assert_eq!(
        down_out.cursor,
        Cursor::Grabbing,
        "dragging chart canvas must switch cursor to Grabbing immediately"
    );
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

    let splitter = h
        .window()
        .children(canvas.id)
        .into_iter()
        .find(|&n| {
            h.window()
                .layout_style(n)
                .is_some_and(|l| !l.is_display_none())
                && h.window().node_rect(n).is_some_and(|r| {
                    (r.size.height.value() - 8.0).abs() < 0.5 && r.size.width.value() > 100.0
                })
                && h.window().children(n).len() == 2
        })
        .expect("visible subplot splitter handle");
    let split_rect = h.window().node_rect(splitter).expect("splitter rect");
    let split_center = LogicalPoint::new(
        px(split_rect.origin.x.value() + split_rect.size.width.value() * 0.5),
        px(split_rect.origin.y.value() + split_rect.size.height.value() * 0.5),
    );

    h.hover(split_center.x.value(), split_center.y.value());
    h.pump_frames(10, 16.6);
    let accent_line = h.window().children(splitter)[1];
    let hover_motion = h.window().node_motion(accent_line);
    assert!(
        hover_motion.opacity.unwrap_or(0.0) > 0.5 && hover_motion.scale.y > 2.0,
        "hovering subplot divider must animate accent fade-in and thickening, got {hover_motion:?}"
    );

    let split_down = h.headless.inject_input(
        h.win,
        InputKind::PointerDown {
            position: split_center,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    assert_eq!(
        split_down.cursor,
        Cursor::Grabbing,
        "dragging subplot divider must lock cursor to Grabbing"
    );
    h.pump_frames(2, 16.6);
    let _ = h.headless.inject_input(
        h.win,
        InputKind::PointerUp {
            position: LogicalPoint::new(split_center.x, px(split_center.y.value() - 18.0)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    h.hover(canvas.x + 10.0, canvas.y + 10.0);
    h.pump_frames(12, 16.6);
    let rest_motion = h.window().node_motion(accent_line);
    assert!(
        rest_motion.opacity.unwrap_or(1.0) < 0.1 && rest_motion.scale.y < 1.2,
        "leaving subplot divider must smoothly thin and fade out, got {rest_motion:?}"
    );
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

    let canvas =
        find_node_by_a11y(h.window(), accesskit::Role::Canvas, "Candlestick").expect("canvas");
    let plot_and_yaxis = h.window().parent(canvas.id).expect("plot_and_yaxis");
    let yaxis_col = *h
        .window()
        .children(plot_and_yaxis)
        .last()
        .expect("yaxis_column");
    let hover_y_pill = h
        .window()
        .children(yaxis_col)
        .into_iter()
        .find(|&n| h.window().z_index(n) == 10)
        .expect("hover_y_pill");

    let chart_region = h.window().parent(plot_and_yaxis).expect("chart_region");
    let xaxis_and_corner = h
        .window()
        .children(chart_region)
        .into_iter()
        .find(|&n| {
            n != plot_and_yaxis
                && h.window().children(n).iter().any(|&c| {
                    h.window()
                        .children(c)
                        .iter()
                        .any(|&gc| h.window().z_index(gc) == 10)
                })
        })
        .expect("xaxis_and_corner");
    let xaxis_row = h.window().children(xaxis_and_corner)[0];
    let hover_x_pill = h
        .window()
        .children(xaxis_row)
        .into_iter()
        .find(|&n| h.window().z_index(n) == 10)
        .expect("hover_x_pill");

    let canvas_children = h.window().children(canvas.id);
    let (crosshair_v, crosshair_h) = (canvas_children[1], canvas_children[2]);

    let base_px_x = (canvas.x * dpr).round() as i32 + 220;
    let base_px_y = (canvas.y * dpr).round() as i32 + 120;

    for step in 0..16i32 {
        let lx = (base_px_x + step * 7) as f32 / dpr;
        let ly = (base_px_y + step) as f32 / dpr;
        h.hover(lx, ly);

        let y_slot = h.window().gpu_motion_slot(hover_y_pill);
        let x_slot = h.window().gpu_motion_slot(hover_x_pill);
        let cv_slot = h.window().gpu_motion_slot(crosshair_v);
        let ch_slot = h.window().gpu_motion_slot(crosshair_h);

        let ty_y = y_slot.affine_row1[2];
        let tx_x = x_slot.affine_row0[2];
        let tx_cv = cv_slot.affine_row0[2];
        let ty_ch = ch_slot.affine_row1[2];

        assert!(
            (ty_y - ty_y.round()).abs() < 1e-3,
            "step={step}: hover_y_pill physical ty must be integer, got {ty_y}"
        );
        assert!(
            (tx_x - tx_x.round()).abs() < 1e-3,
            "step={step}: hover_x_pill physical tx must be integer, got {tx_x}"
        );
        assert!(
            (tx_cv - tx_cv.round()).abs() < 1e-3,
            "step={step}: crosshair_v physical tx must be integer, got {tx_cv}"
        );
        assert!(
            (ty_ch - ty_ch.round()).abs() < 1e-3,
            "step={step}: crosshair_h physical ty must be integer, got {ty_ch}"
        );
    }

    let img = h.readback();
    let pill_geom = h
        .window()
        .node_geometry(hover_y_pill)
        .expect("hover_y_pill geom");
    let y_slot = h.window().gpu_motion_slot(hover_y_pill);
    let px0 = pill_geom.physical_rect[0].round() as u32;
    let py0 = (pill_geom.physical_rect[1] + y_slot.affine_row1[2]).round() as u32;
    let pw = pill_geom.physical_rect[2].round() as u32;
    let ph = pill_geom.physical_rect[3].round() as u32;
    assert_eq!(
        ph, 25,
        "20px logical pill at 1.25 DPR must be 25 physical px"
    );

    let mid_x = px0 + pw - 6;
    let above_bg = img.pixel_at(mid_x, py0 - 1);
    let top_edge = img.pixel_at(mid_x, py0);
    let interior = img.pixel_at(mid_x, py0 + ph / 2);
    let bot_edge = img.pixel_at(mid_x, py0 + ph - 1);
    let below_bg = img.pixel_at(mid_x, py0 + ph);

    for ch in 0..3 {
        assert!(
            top_edge[ch].abs_diff(interior[ch]) <= 2,
            "pill top edge must be crisp full-alpha without 50% blur: top={top_edge:?} interior={interior:?} bg={above_bg:?}"
        );
        assert!(
            bot_edge[ch].abs_diff(interior[ch]) <= 2,
            "pill bottom edge must be crisp full-alpha without 50% blur: bot={bot_edge:?} interior={interior:?} bg={below_bg:?}"
        );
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
    assert!(
        glyph_rows >= 10,
        "hover_y_pill digits at 1.25 DPR must render full untruncated height (>=10 rows), got {glyph_rows}"
    );
}
