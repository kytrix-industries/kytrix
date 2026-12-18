use std::{
    hint::black_box,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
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
    headless::HeadlessBackend,
    math::{LogicalSize, px},
    perf::PerfSuite,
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
    animator::LiveBarVisual,
    config::{CandlestickIndicatorConfig, CandlestickTabConfig, ChartStyle, PaneId as ChartPaneId},
    indicators::IndicatorEngine,
    scene::{SceneScratch, build_chart_panes_scene, try_build_main_live_fast_path},
    store::{CandlePoint, CandleStore, MAX_CANDLES},
    toolbar::{
        TickerLabels, TickerMeta, TickerSlot, TickerState, build_item_tooltip,
        format_full_decimal_grouped,
    },
    viewport::{ChartViewport, DEFAULT_RIGHT_OFFSET, DirtyPanes, PaneYManual},
    widget::CandlestickWidget,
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

fn measure_batched_once_us(warmup: usize, iters: usize, mut f: impl FnMut()) -> f64 {
    if cfg!(debug_assertions) {
        f();
        let mut samples = Vec::with_capacity(3);
        for _ in 0..3 {
            let t0 = Instant::now();
            f();
            samples.push(t0.elapsed().as_secs_f64() * 1_000_000.0);
        }
        samples.sort_by(f64::total_cmp);
        return samples[samples.len() / 2];
    }
    for _ in 0..warmup {
        f();
    }
    let mut batch = 1usize;
    loop {
        let t0 = Instant::now();
        for _ in 0..batch {
            f();
        }
        let elapsed_us = t0.elapsed().as_secs_f64() * 1_000_000.0;
        if elapsed_us >= 250.0 || batch >= 16_384 {
            break;
        }
        batch = (batch * 2).min(16_384);
    }
    let n = iters.max(1);
    let mut samples = Vec::with_capacity(n);
    for _ in 0..n {
        let t0 = Instant::now();
        for _ in 0..batch {
            f();
        }
        samples.push((t0.elapsed().as_secs_f64() * 1_000_000.0) / (batch as f64));
    }
    samples.sort_by(f64::total_cmp);
    samples[samples.len() / 2]
}

struct PerfMarketHub {
    inner: InMemoryMarketHub,
    candles: Vec<Candle>,
    producer: Mutex<Option<StreamProducer<Candle>>>,
    ticker_producer: Mutex<Option<StreamProducer<Ticker>>>,
}

impl PerfMarketHub {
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

impl CatalogReader for PerfMarketHub {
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

impl MarketDataSource for PerfMarketHub {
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

fn main() {
    PerfSuite::spin_warmup_cpu();

    let mut store_20k = make_points_20k();
    let mut all_cfg = CandlestickIndicatorConfig::default();
    all_cfg.ma.enabled = true;
    all_cfg.ema.enabled = true;
    all_cfg.vol.enabled = true;
    all_cfg.macd.enabled = true;
    all_cfg.rsi.enabled = true;
    all_cfg.kdj.enabled = true;
    all_cfg.sanitize();
    let tab_cfg = CandlestickTabConfig {
        indicator: all_cfg.clone(),
        ..CandlestickTabConfig::default()
    };

    let base_ts = 1_700_000_000_000i64;
    let candles = make_candles(200, base_ts, 60_000);
    let last_ts = candles.last().unwrap().open_time.as_i64();
    let hub = Arc::new(PerfMarketHub::new(candles));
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
    let tabs_cfg = InstrumentTabsConfig::single_with_config(Some(sel), tab_cfg.clone());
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
    let backend_name = harness.window().last_render_stats().backend_name;

    let mut suite = PerfSuite::new(backend_name);

    let mut engine = IndicatorEngine::default();
    suite.measure_us("candlestick_20k_indicators_full_us", 2, 11, 8_000.0, || {
        engine.recompute_all(black_box(&store_20k), black_box(&all_cfg));
        black_box(&engine);
    });

    let mut tick_seq = 0u64;
    suite.measure_batched_us("candlestick_20k_live_tick_tail_us", 20, 101, 100.0, || {
        tick_seq += 1;
        let mut last = store_20k.latest_point().unwrap();
        last.close += if tick_seq.is_multiple_of(2) {
            2.0
        } else {
            -2.0
        };
        last.high = last.high.max(last.close);
        last.low = last.low.min(last.close);
        let out = store_20k.upsert_live_point(last);
        engine.update_tail(&store_20k, &all_cfg, out.appended_new_bar);
        black_box(&engine);
    });

    let vp_lod = ChartViewport {
        step_px: 1.0,
        right_offset: DEFAULT_RIGHT_OFFSET,
        x_custom_zoom: true,
        y_manual: PaneYManual::default(),
    };
    let theme = Theme::dark();
    let mut scratch = SceneScratch::default();
    suite.measure_us("candlestick_20k_lod_scene_build_us", 3, 21, 2_500.0, || {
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
        black_box(out.rebuilt_panes);
    });

    suite.measure_us(
        "candlestick_single_pane_20k_scene_build_us",
        5,
        31,
        800.0,
        || {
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
                DirtyPanes::single(ChartPaneId::Rsi),
                false,
                None,
                &mut scratch,
            );
            black_box(out.rebuilt_panes);
        },
    );

    suite.measure_probe_us("candlestick_20k_lod_all5_styles_max_us", 2_500.0, || {
        let (w, n) = if cfg!(debug_assertions) {
            (1, 3)
        } else {
            (3, 15)
        };
        let mut lod_all5_max_us = 0.0f64;
        for style in ChartStyle::ALL {
            let mut style_cfg = tab_cfg.clone();
            style_cfg.chart_style = style;
            for _ in 0..w {
                let out = build_chart_panes_scene(
                    &mut store_20k,
                    &engine,
                    &style_cfg,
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
                black_box(out.rendered_bars);
            }
            let mut samples = Vec::with_capacity(n);
            for _ in 0..n {
                let t0 = Instant::now();
                let out = build_chart_panes_scene(
                    &mut store_20k,
                    &engine,
                    &style_cfg,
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
                black_box(out.rendered_bars);
                samples.push(t0.elapsed().as_secs_f64() * 1_000_000.0);
            }
            samples.sort_by(f64::total_cmp);
            lod_all5_max_us = lod_all5_max_us.max(samples[samples.len() / 2]);
        }
        lod_all5_max_us
    });

    let vp_direct = ChartViewport::default();
    let last_pt_20k = store_20k.latest_point().expect("latest 20k");
    let fast_path_cases: Vec<_> = ChartStyle::ALL
        .into_iter()
        .map(|style| {
            let mut style_cfg = tab_cfg.clone();
            style_cfg.chart_style = style;
            let seeded = build_chart_panes_scene(
                &mut store_20k,
                &engine,
                &style_cfg,
                &vp_direct,
                1000.0,
                600.0,
                2,
                UtcOffset::UTC,
                &theme,
                DirtyPanes::ALL,
                true,
                Some(LiveBarVisual::settled(last_pt_20k)),
                &mut scratch,
            );
            let cache = seeded.main_base_cache.expect("main base cache");
            let vis = LiveBarVisual {
                open: last_pt_20k.open,
                high: last_pt_20k.high,
                low: last_pt_20k.low,
                close: (last_pt_20k.open + last_pt_20k.close) * 0.5,
                real_close: last_pt_20k.close,
                glow_pulse: 0.5,
            };
            (style_cfg, cache, vis)
        })
        .collect();

    suite.measure_probe_us("candlestick_live_anim_fast_path_us", 100.0, || {
        let mut fast_path_max_us = 0.0f64;
        for (style_cfg, cache, vis) in &fast_path_cases {
            let fp_us = measure_batched_once_us(20, 101, || {
                let out = try_build_main_live_fast_path(
                    cache, &store_20k, &engine, style_cfg, &vp_direct, *vis, 2, &theme,
                );
                black_box(out.is_some());
            });
            fast_path_max_us = fast_path_max_us.max(fp_us);
        }
        fast_path_max_us
    });

    let main_canvas = find_node_by_a11y(harness.window(), accesskit::Role::Canvas, "Candlestick")
        .expect("candlestick canvas");
    let main_wrapper = harness.window().parent(main_canvas.id).expect("wrapper");
    let main_row = harness.window().parent(main_wrapper).expect("main_row");
    let panes_stack = harness.window().parent(main_row).expect("panes_stack");
    let stack_rect = harness.window().node_rect(panes_stack).expect("stack_rect");

    let mut step = 0usize;
    suite.measure_us(
        "candlestick_hover_crosshair_frame_us",
        5,
        25,
        6_000.0,
        || {
            step += 1;
            let x =
                main_canvas.x + 60.0 + ((step * 17) as f32 % (main_canvas.width - 120.0).max(40.0));
            let y = stack_rect.origin.y.value()
                + 20.0
                + ((step * 53) as f32 % (stack_rect.size.height.value() - 40.0).max(40.0));
            harness.hover(x, y);
        },
    );

    let mut tick_i = 0u64;
    suite.measure_us("candlestick_live_tick_frame_us", 3, 21, 10_000.0, || {
        tick_i += 1;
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
    });

    let ticker_listing = ListingKey::new(
        VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT),
        "BTC/USDT",
    );
    let mut ticker_state_bench = TickerState::default();
    let ticker_meta = TickerMeta {
        is_us_session: false,
        price_decimals: 2,
        base_unit: SmolStr::new_static("BTC"),
        quote_unit: SmolStr::new_static("USDT"),
    };
    let ticker_labels = TickerLabels {
        last_price_prefix: SmolStr::new_static("Last price: "),
        change_prefix: SmolStr::new_static("24h change: "),
        change_percent_prefix: SmolStr::new_static("24h change %: "),
        high_prefix: SmolStr::new_static("24h high: "),
        low_prefix: SmolStr::new_static("24h low: "),
        base_volume_prefix: SmolStr::new_static("24h volume (BTC): "),
        quote_volume_prefix: SmolStr::new_static("24h volume (USDT): "),
    };
    let mut bench_seq = 0i64;
    suite.measure_batched_us(
        "candlestick_ticker_state_and_tooltip_format_us",
        20,
        101,
        50.0,
        || {
            bench_seq += 1;
            let t = Ticker {
                listing: ticker_listing.clone(),
                timestamp: UnixMillis::new(last_ts + bench_seq).unwrap(),
                monotonic_id: Some(bench_seq),
                open: dec(60_000.0),
                high: Some(dec(62_500.0)),
                low: Some(dec(59_100.0)),
                last: dec(60_100.0 + (bench_seq as f64) * 0.25),
                volume: dec(12_345.678),
                quote_volume: Some(dec(742_000_000.12)),
                mark_price: None,
                index_price: None,
            };
            black_box(ticker_state_bench.apply_ticker(t));
            black_box(format_full_decimal_grouped(dec(742_000_000.123456), 8));
            black_box(build_item_tooltip(
                TickerSlot::Price,
                &ticker_state_bench,
                &ticker_meta,
                &ticker_labels,
                theme.palette,
            ));
        },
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
    let mut t_seq = 1i64;
    suite.measure_us(
        "candlestick_live_ticker_toolbar_frame_us",
        3,
        21,
        10_000.0,
        || {
            t_seq += 1;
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
        },
    );

    suite.finish();
}
