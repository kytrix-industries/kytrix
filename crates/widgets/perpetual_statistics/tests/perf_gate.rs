use std::{
    hint::black_box,
    sync::Arc,
    time::{Duration, Instant},
};

use data_core::{BoxFuture, DataStream, Decimal, UnixMillis, parse_decimal};
use i18n::{Locale, Translate};
use market_model::{
    Adjustment, BINANCE_USD_M_PERP, Candle, CandleQuery, CapabilityId, CapabilitySet,
    CatalogReader, CatalogSnapshot, ForceOrder, Instrument, InstrumentSelection, ListingInfo,
    ListingKey, ListingStatus, LongShortRatioPoint, MarketDataSource, MarketError, MarketTrade,
    OpenInterestPoint, OrderBookSnapshot, OrderBookUpdate, PredictionEventDetail,
    PredictionEventRef, PredictionEventsPage, PredictionEventsQuery, PredictionLegRef,
    PredictionOrderBook, PredictionOrderBookUpdate, PredictionRange, PredictionSeries,
    QuantityKind, ScopeDescriptor, StatsQuery, TakerVolumePoint, Ticker, TimeFrame, VenueId,
    VenueRoute, test_support::FakeMarketHub,
};
use perpetual_statistics::{
    OpenInterestTabConfig, OpenInterestUnit, OpenInterestWidget, RatioViewMode,
    TakerVolumeViewMode,
    config::StatisticsViewMode,
    metrics::{BaseSceneInput, MetricMode, SceneScratch, build_base_scene},
    model::{
        ListingMeta, MetricKind, QuantityUnitLabel, align_candles_to_timestamps, format_countdown,
        normalize_long_short_ratio, normalize_open_interest, normalize_taker_volume,
    },
    viewport::StatsViewport,
};
use smol_str::SmolStr;
use time::UtcOffset;
use ui::{
    event::{InputKind, Modifiers, PointerButton},
    headless::HeadlessBackend,
    math::{LogicalPoint, LogicalSize, px},
    reactive::ReactiveRuntime,
    theme::{MarketColorScheme, Theme},
};
use widget::{
    identity::PaneId,
    persistence::{
        PaneContentSpec, PaneSpec, VersionedWidgetConfig, WORKSPACES_SCHEMA_VERSION,
        WorkspaceEntry, WorkspaceId, WorkspaceLayout, WorkspacesDocument,
    },
    prelude::*,
    test_support::{WidgetTestHarness, find_node_by_a11y},
};

struct Invariant {
    name: &'static str,
    actual: u64,
    limit: u64,
    passed: bool,
}

struct Metric {
    name: &'static str,
    median_us: f64,
    max_us_redline: f64,
}

fn measure_median_us(warmup: usize, iters: usize, mut f: impl FnMut()) -> f64 {
    let (w, n) = if cfg!(debug_assertions) {
        (1, 3)
    } else {
        (warmup, iters)
    };
    for _ in 0..w {
        f();
    }
    let mut samples: Vec<Duration> = Vec::with_capacity(n);
    for _ in 0..n {
        let t0 = Instant::now();
        f();
        samples.push(t0.elapsed());
    }
    samples.sort();
    samples[samples.len() / 2].as_secs_f64() * 1_000_000.0
}

fn measure_median_batched_us(warmup: usize, iters: usize, mut f: impl FnMut()) -> f64 {
    if cfg!(debug_assertions) {
        f();
        let mut samples: Vec<Duration> = Vec::with_capacity(3);
        for _ in 0..3 {
            let t0 = Instant::now();
            f();
            samples.push(t0.elapsed());
        }
        samples.sort();
        return samples[samples.len() / 2].as_secs_f64() * 1_000_000.0;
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
    let mut samples: Vec<f64> = Vec::with_capacity(iters);
    for _ in 0..iters {
        let t0 = Instant::now();
        for _ in 0..batch {
            f();
        }
        samples.push((t0.elapsed().as_secs_f64() * 1_000_000.0) / (batch as f64));
    }
    samples.sort_by(f64::total_cmp);
    samples[samples.len() / 2]
}

fn format_json(backend: &str, invariants: &[Invariant], metrics: &[Metric]) -> String {
    let mut out = String::with_capacity(2048);
    out.push_str("{\"os\":\"");
    out.push_str(std::env::consts::OS);
    out.push_str("\",\"arch\":\"");
    out.push_str(std::env::consts::ARCH);
    out.push_str("\",\"backend\":\"");
    out.push_str(backend);
    out.push_str("\",\"invariants\":[");
    for (i, inv) in invariants.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&format!(
            "{{\"name\":\"{}\",\"actual\":{},\"limit\":{},\"passed\":{}}}",
            inv.name, inv.actual, inv.limit, inv.passed
        ));
    }
    out.push_str("],\"metrics\":[");
    for (i, m) in metrics.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&format!(
            "{{\"name\":\"{}\",\"median_us\":{:.3},\"max_us_redline\":{:.3}}}",
            m.name, m.median_us, m.max_us_redline
        ));
    }
    out.push_str("]}");
    out
}

fn dec(v: f64) -> Decimal {
    parse_decimal(&format!("{v:.4}")).expect("decimal")
}

fn ts(ms: i64) -> UnixMillis {
    UnixMillis::new(ms).expect("ts")
}

fn make_oi_500() -> Vec<OpenInterestPoint> {
    let base = 1_700_000_000_000i64;
    (0..500)
        .map(|i| {
            let qty = 10_000.0 + ((i as f64) * 0.17).sin() * 1_800.0 + (i as f64) * 12.0;
            OpenInterestPoint {
                timestamp: ts(base + (i as i64) * 300_000),
                quantity: dec(qty),
                notional: Some(dec(qty * 42_000.0)),
            }
        })
        .collect()
}

fn make_ratio_500() -> Vec<LongShortRatioPoint> {
    let base = 1_700_000_000_000i64;
    (0..500)
        .map(|i| {
            let r = 1.0 + ((i as f64) * 0.21).sin() * 0.45;
            LongShortRatioPoint {
                timestamp: ts(base + (i as i64) * 300_000),
                ratio: dec(r.max(0.2)),
            }
        })
        .collect()
}

fn make_taker_500() -> Vec<TakerVolumePoint> {
    let base = 1_700_000_000_000i64;
    (0..500)
        .map(|i| {
            let w = ((i as f64) * 0.27).sin();
            TakerVolumePoint {
                timestamp: ts(base + (i as i64) * 300_000),
                buy_volume: dec((600.0 + w * 320.0).max(40.0)),
                sell_volume: dec((580.0 - w * 290.0).max(40.0)),
            }
        })
        .collect()
}

fn make_candles_500() -> Vec<Candle> {
    let base = 1_700_000_000_000i64;
    let mut price = 42_000.0f64;
    (0..500)
        .map(|i| {
            let open = price;
            let close = (open + ((i as f64) * 0.23).sin() * 260.0 + 15.0).max(500.0);
            let high = open.max(close) + 90.0;
            let low = (open.min(close) - 85.0).max(200.0);
            price = close;
            Candle {
                open_time: ts(base + (i as i64) * 300_000),
                open: dec(open),
                high: dec(high),
                low: dec(low),
                close: dec(close),
                volume: dec(1_500.0),
                quote_volume: dec(1_500.0 * close),
                is_closed: true,
            }
        })
        .collect()
}

struct PerfStatsHub {
    inner: FakeMarketHub,
}

impl PerfStatsHub {
    fn new(oi: Vec<OpenInterestPoint>, candles: Vec<Candle>) -> (Arc<Self>, ListingKey) {
        let inner = FakeMarketHub::new();
        let route = VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP);
        let inst = Instrument::Perpetual {
            base: SmolStr::new_static("BTC"),
            quote: SmolStr::new_static("USDT"),
            settle: SmolStr::new_static("USDT"),
        };
        let listing = inst.listing_key(route.clone());
        let caps = CapabilitySet::EMPTY
            .with(CapabilityId::Candlesticks)
            .with(CapabilityId::OpenInterest)
            .with(CapabilityId::TopTraderAccountRatio)
            .with(CapabilityId::TopTraderPositionRatio)
            .with(CapabilityId::LongShortAccountRatio)
            .with(CapabilityId::TakerVolume);
        let scope = ScopeDescriptor {
            route: route.clone(),
            capabilities: caps,
            has_catalog: true,
        };
        let info = ListingInfo {
            key: listing.clone(),
            instrument: inst,
            status: ListingStatus::Trading,
            description: None,
            native_symbol: SmolStr::new_static("BTCUSDT"),
            price_tick: parse_decimal("0.1").unwrap(),
            qty_step: parse_decimal("0.001").unwrap(),
            contract_size: None,
            quantity_kind: QuantityKind::BaseUnits,
            capabilities: caps,
        };
        inner.set_catalog(vec![scope], vec![info]);
        {
            let mut st = inner.state.write();
            st.timeframes.insert(
                route,
                vec![
                    TimeFrame::Minute5,
                    TimeFrame::Minute15,
                    TimeFrame::Hour1,
                    TimeFrame::Hour4,
                    TimeFrame::Day1,
                ],
            );
            st.open_interest.insert(listing.clone(), Ok(oi));
            st.candles.insert(listing.clone(), Ok(candles));
        }
        (Arc::new(Self { inner }), listing)
    }
}

impl CatalogReader for PerfStatsHub {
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

impl MarketDataSource for PerfStatsHub {
    fn candles(&self, q: CandleQuery) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
        self.inner.candles(q)
    }
    fn subscribe_candles(
        &self,
        l: ListingKey,
        tf: TimeFrame,
        adj: Adjustment,
    ) -> BoxFuture<'_, Result<DataStream<Candle>, MarketError>> {
        self.inner.subscribe_candles(l, tf, adj)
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
        l: ListingKey,
    ) -> BoxFuture<'_, Result<DataStream<Ticker>, MarketError>> {
        self.inner.subscribe_ticker(l)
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
fn perf_gate_suite() {
    let mut invariants = Vec::new();
    let mut metrics = Vec::new();

    let oi_500 = make_oi_500();
    let ratio_500 = make_ratio_500();
    let taker_500 = make_taker_500();
    let candles_500 = make_candles_500();

    let ingest_oi_us = measure_median_batched_us(10, 51, || {
        let store = normalize_open_interest(oi_500.iter().cloned()).expect("oi store");
        black_box(store.len());
    });
    metrics.push(Metric {
        name: "perpetual_stats_ingest_500_oi_us",
        median_us: ingest_oi_us,
        max_us_redline: 150.0,
    });

    let ingest_taker_us = measure_median_batched_us(10, 51, || {
        let store = normalize_taker_volume(taker_500.iter().cloned()).expect("taker store");
        black_box(store.len());
    });
    metrics.push(Metric {
        name: "perpetual_stats_ingest_500_taker_prefix_us",
        median_us: ingest_taker_us,
        max_us_redline: 150.0,
    });

    let oi_store = normalize_open_interest(oi_500.clone()).expect("oi store");
    let ratio_store = normalize_long_short_ratio(ratio_500).expect("ratio store");
    let taker_store = normalize_taker_volume(taker_500).expect("taker store");
    let aligned_prices = align_candles_to_timestamps(oi_store.timestamps(), &candles_500, 300_000);
    let meta = ListingMeta {
        price_tick: parse_decimal("0.1").unwrap(),
        qty_step: parse_decimal("0.001").unwrap(),
        base_unit: QuantityUnitLabel::Asset(SmolStr::new_static("BTC")),
        quote_label: SmolStr::new_static("USDT"),
    };
    let mut vp_500 = StatsViewport {
        visible_bars: 500.0,
        right_offset: 0.0,
        custom_zoom: true,
    };
    vp_500.clamp(500);
    let theme = Theme::dark();
    let mut reactive = ReactiveRuntime::new();
    let i18n_store = Arc::new(i18n_locales::load_embedded().expect("embedded i18n"));
    let lang = LanguageState::new(&mut reactive, Translate::new(i18n_store, Locale::En));
    let mut scratch = SceneScratch::default();

    let scene_oi_us = measure_median_batched_us(10, 51, || {
        let out = build_base_scene(
            BaseSceneInput {
                metric: MetricKind::OpenInterest,
                mode: MetricMode::OpenInterest(OpenInterestUnit::Usd),
                store: oi_store.as_ref(),
                prices: Some(&aligned_prices),
                meta: Some(&meta),
                viewport: &vp_500,
                show_price_overlay: true,
                canvas_w: 1100.0,
                canvas_h: 640.0,
                time_zone: UtcOffset::UTC,
                theme: &theme,
                lang: &lang,
            },
            &mut scratch,
        );
        black_box(out.visible.end);
    });
    metrics.push(Metric {
        name: "perpetual_stats_scene_500_oi_price_us",
        median_us: scene_oi_us,
        max_us_redline: 250.0,
    });

    let scene_ratio_us = measure_median_batched_us(10, 51, || {
        let out = build_base_scene(
            BaseSceneInput {
                metric: MetricKind::TopTraderAccountRatio,
                mode: MetricMode::Ratio(RatioViewMode::Ratio),
                store: ratio_store.as_ref(),
                prices: Some(&aligned_prices),
                meta: Some(&meta),
                viewport: &vp_500,
                show_price_overlay: true,
                canvas_w: 1100.0,
                canvas_h: 640.0,
                time_zone: UtcOffset::UTC,
                theme: &theme,
                lang: &lang,
            },
            &mut scratch,
        );
        black_box(out.visible.end);
    });
    metrics.push(Metric {
        name: "perpetual_stats_scene_500_ratio_fill_us",
        median_us: scene_ratio_us,
        max_us_redline: 250.0,
    });

    let scene_taker_us = measure_median_batched_us(10, 51, || {
        let out = build_base_scene(
            BaseSceneInput {
                metric: MetricKind::TakerVolume,
                mode: MetricMode::TakerVolume(TakerVolumeViewMode::DeltaCvd),
                store: taker_store.as_ref(),
                prices: Some(&aligned_prices),
                meta: Some(&meta),
                viewport: &vp_500,
                show_price_overlay: true,
                canvas_w: 1100.0,
                canvas_h: 640.0,
                time_zone: UtcOffset::UTC,
                theme: &theme,
                lang: &lang,
            },
            &mut scratch,
        );
        black_box(out.visible.end);
    });
    metrics.push(Metric {
        name: "perpetual_stats_scene_500_taker_cvd_price_us",
        median_us: scene_taker_us,
        max_us_redline: 250.0,
    });

    let (hub, listing) = PerfStatsHub::new(oi_500, candles_500);
    let sel = InstrumentSelection::new(listing);
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<OpenInterestWidget>()
        .expect("register oi");
    let pane_id = PaneId::generate();
    let tabs_cfg = InstrumentTabsConfig::single_with_config(
        Some(sel),
        OpenInterestTabConfig {
            timeframe: market_model::StatisticsTimeFrame::Minute5,
            mode: OpenInterestUnit::Usd,
            show_price_overlay: true,
        },
    );
    let pane = PaneSpec {
        id: pane_id,
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new(OpenInterestWidget::DESCRIPTOR.id.as_str()),
            config: Some(VersionedWidgetConfig::encode(&tabs_cfg).unwrap()),
        },
        follow_group: None,
    };
    let ws_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("PerfStats"),
            layout: WorkspaceLayout::Pane { pane },
        }],
        widget_defaults: Default::default(),
    };
    let hub_setup = Arc::clone(&hub);
    let mut harness = WidgetTestHarness::for_workspace(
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
        h.visible_texts()
            .iter()
            .any(|t| t == "01:00" || t == "00:59")
    });
    let _ = harness.readback();
    harness.pump_until_idle(60);
    let backend_name = harness.window().last_render_stats().backend_name;

    let toolbar_rebuilds_start = harness
        .manager
        .stage()
        .pane_widget_ref::<OpenInterestWidget>(&harness.primary_pane)
        .expect("oi widget")
        .toolbar_rebuilds();

    let mut non_idle = 0u64;
    for _ in 0..10 {
        let out = harness.pump_frame(16.6);
        if !out.idle {
            non_idle += 1;
        }
    }
    invariants.push(Invariant {
        name: "perpetual_stats_idle_zero_redraw",
        actual: non_idle,
        limit: 0,
        passed: non_idle == 0,
    });

    let canvas = find_node_by_a11y(
        harness.window(),
        accesskit::Role::Canvas,
        "Perpetual statistics chart",
    )
    .expect("canvas");
    harness.hover(
        canvas.x + canvas.width * 0.5,
        canvas.y + canvas.height * 0.5,
    );
    harness.pump_until_idle(20);

    let baseline_nodes_hover = harness.dom_nodes().len();
    let base_before_hover = harness
        .manager
        .stage()
        .pane_widget_ref::<OpenInterestWidget>(&harness.primary_pane)
        .expect("oi widget")
        .base_scene_builds();
    let mut hover_churn = 0u64;
    let mut h_step = 0usize;
    let hover_us = measure_median_us(5, 25, || {
        h_step += 1;
        let x = canvas.x + 40.0 + ((h_step * 23) as f32 % (canvas.width - 80.0).max(40.0));
        let y = canvas.y + 30.0 + ((h_step * 17) as f32 % (canvas.height - 60.0).max(30.0));
        harness.headless.inject_input(
            harness.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(x), px(y)),
                modifiers: Modifiers::empty(),
            },
        );
        let _ = harness.pump_frame(16.6);
        let cur = harness.dom_nodes().len();
        hover_churn = hover_churn.max(cur.abs_diff(baseline_nodes_hover) as u64);
    });
    harness.hover(4.0, 4.0);
    harness.pump_until_idle(30);
    hover_churn = hover_churn.max(harness.dom_nodes().len().abs_diff(baseline_nodes_hover) as u64);
    let hover_base_rebuilds = harness
        .manager
        .stage()
        .pane_widget_ref::<OpenInterestWidget>(&harness.primary_pane)
        .expect("oi widget")
        .base_scene_builds()
        .saturating_sub(base_before_hover);
    invariants.push(Invariant {
        name: "perpetual_stats_hover_zero_node_churn",
        actual: hover_churn,
        limit: 0,
        passed: hover_churn == 0,
    });
    invariants.push(Invariant {
        name: "perpetual_stats_hover_zero_base_rebuilds",
        actual: hover_base_rebuilds,
        limit: 0,
        passed: hover_base_rebuilds == 0,
    });
    metrics.push(Metric {
        name: "perpetual_stats_hover_crosshair_frame_us",
        median_us: hover_us,
        max_us_redline: 4_000.0,
    });

    let cd_nodes_before = harness.dom_nodes().len();
    let cd_base_before = harness
        .manager
        .stage()
        .pane_widget_ref::<OpenInterestWidget>(&harness.primary_pane)
        .expect("oi widget")
        .base_scene_builds();
    let initial_cd = harness
        .visible_texts()
        .into_iter()
        .find(|t| t.len() == 5 && t.as_bytes()[2] == b':')
        .unwrap_or_else(|| "01:00".to_owned());
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts()
            .into_iter()
            .any(|t| t.len() == 5 && t.as_bytes()[2] == b':' && t != initial_cd)
    });
    let cd_node_churn = harness.dom_nodes().len().abs_diff(cd_nodes_before) as u64;
    let cd_base_rebuilds = harness
        .manager
        .stage()
        .pane_widget_ref::<OpenInterestWidget>(&harness.primary_pane)
        .expect("oi widget")
        .base_scene_builds()
        .saturating_sub(cd_base_before);
    invariants.push(Invariant {
        name: "perpetual_stats_countdown_zero_node_churn",
        actual: cd_node_churn,
        limit: 0,
        passed: cd_node_churn == 0,
    });
    invariants.push(Invariant {
        name: "perpetual_stats_countdown_zero_base_rebuilds",
        actual: cd_base_rebuilds,
        limit: 0,
        passed: cd_base_rebuilds == 0,
    });

    let cd_box = harness
        .manager
        .stage()
        .pane_widget_ref::<OpenInterestWidget>(&harness.primary_pane)
        .expect("oi widget")
        .countdown_box_node();
    let cd_text = harness.window().children(cd_box)[0];
    let mut cd_tick_toggle = 0u64;
    let countdown_tick_us = measure_median_us(3, 15, || {
        cd_tick_toggle += 1;
        let secs = 59 - (cd_tick_toggle % 50);
        let label = format_countdown(secs);
        {
            let win = harness.headless.window_mut(harness.win).expect("window");
            win.set_text_paint_only(cd_text, label.clone());
            win.set_a11y_value(cd_box, Some(label));
        }
        let _ = harness.pump_frame(16.6);
    });
    metrics.push(Metric {
        name: "perpetual_stats_countdown_tick_frame_us",
        median_us: countdown_tick_us,
        max_us_redline: 2_500.0,
    });

    let zp_nodes_before = harness.dom_nodes().len();
    let mut zp_churn = 0u64;
    let mut zp_step = 0usize;
    let zoom_pan_us = measure_median_us(3, 15, || {
        zp_step += 1;
        let dy = if zp_step.is_multiple_of(2) {
            -120.0
        } else {
            120.0
        };
        harness.wheel_px(
            canvas.x + canvas.width * 0.5,
            canvas.y + canvas.height * 0.5,
            0.0,
            dy,
            Modifiers::empty(),
        );
        if zp_step.is_multiple_of(3) {
            let start = LogicalPoint::new(
                px(canvas.x + canvas.width * 0.4),
                px(canvas.y + canvas.height * 0.5),
            );
            let next = LogicalPoint::new(
                px(canvas.x + canvas.width * 0.55),
                px(canvas.y + canvas.height * 0.5),
            );
            harness.headless.inject_input(
                harness.win,
                InputKind::PointerDown {
                    position: start,
                    button: PointerButton::Primary,
                    modifiers: Modifiers::empty(),
                },
            );
            harness.headless.inject_input(
                harness.win,
                InputKind::PointerMove {
                    position: next,
                    modifiers: Modifiers::empty(),
                },
            );
            harness.headless.inject_input(
                harness.win,
                InputKind::PointerUp {
                    position: next,
                    button: PointerButton::Primary,
                    modifiers: Modifiers::empty(),
                },
            );
            let _ = harness.pump_frame(16.6);
        }
        let cur = harness.dom_nodes().len();
        zp_churn = zp_churn.max(cur.abs_diff(zp_nodes_before) as u64);
    });
    harness.double_click(
        canvas.x + canvas.width * 0.5,
        canvas.y + canvas.height + 12.0,
    );
    harness.pump_until_idle(30);
    zp_churn = zp_churn.max(harness.dom_nodes().len().abs_diff(zp_nodes_before) as u64);
    invariants.push(Invariant {
        name: "perpetual_stats_zoom_pan_zero_node_churn",
        actual: zp_churn,
        limit: 0,
        passed: zp_churn == 0,
    });
    metrics.push(Metric {
        name: "perpetual_stats_zoom_pan_frame_us",
        median_us: zoom_pan_us,
        max_us_redline: 6_000.0,
    });

    let toggle_nodes_before = harness.dom_nodes().len();
    let mut toggle_churn = 0u64;
    harness.click_text("Coin");
    harness.pump_until_idle(20);
    toggle_churn = toggle_churn.max(harness.dom_nodes().len().abs_diff(toggle_nodes_before) as u64);
    harness.click_text("USD");
    harness.pump_until_idle(20);
    toggle_churn = toggle_churn.max(harness.dom_nodes().len().abs_diff(toggle_nodes_before) as u64);
    harness.click_a11y(accesskit::Role::Button, "Toggle price overlay");
    harness.pump_until_idle(20);
    toggle_churn = toggle_churn.max(harness.dom_nodes().len().abs_diff(toggle_nodes_before) as u64);
    harness.click_a11y(accesskit::Role::Button, "Toggle price overlay");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "Price")
    });
    harness.pump_until_idle(20);
    toggle_churn = toggle_churn.max(harness.dom_nodes().len().abs_diff(toggle_nodes_before) as u64);
    invariants.push(Invariant {
        name: "perpetual_stats_mode_price_toggle_zero_node_churn",
        actual: toggle_churn,
        limit: 0,
        passed: toggle_churn == 0,
    });

    let resize_nodes_before = harness.dom_nodes().len();
    let mut resize_churn = 0u64;
    for next_w in [1040.0f32, 820.0, 640.0, 340.0, 1280.0] {
        harness.resize(next_w, 800.0);
        harness.pump_frames(2, 16.6);
        resize_churn =
            resize_churn.max(harness.dom_nodes().len().abs_diff(resize_nodes_before) as u64);
    }
    invariants.push(Invariant {
        name: "perpetual_stats_resize_zero_node_churn",
        actual: resize_churn,
        limit: 0,
        passed: resize_churn == 0,
    });

    harness.set_market_scheme(MarketColorScheme::Asia);
    harness.set_market_scheme(MarketColorScheme::International);
    harness.pump_until_idle(20);

    let toolbar_rebuilds = harness
        .manager
        .stage()
        .pane_widget_ref::<OpenInterestWidget>(&harness.primary_pane)
        .expect("oi widget")
        .toolbar_rebuilds()
        .saturating_sub(toolbar_rebuilds_start);
    invariants.push(Invariant {
        name: "perpetual_stats_toolbar_zero_runtime_rebuilds",
        actual: toolbar_rebuilds,
        limit: 0,
        passed: toolbar_rebuilds == 0,
    });

    let _ = OpenInterestUnit::from_index(0);
    let json = format_json(backend_name, &invariants, &metrics);
    println!("PERF_GATE_JSON:{json}");

    if std::env::var_os("KYTRIX_PERF_GATE_XTASK").is_none() {
        for inv in &invariants {
            assert!(
                inv.passed,
                "invariant {} failed: actual={} limit={}",
                inv.name, inv.actual, inv.limit
            );
        }
        if !cfg!(debug_assertions) {
            for m in &metrics {
                assert!(
                    m.median_us <= m.max_us_redline,
                    "metric {} exceeded redline: {:.2}us > {:.2}us",
                    m.name,
                    m.median_us,
                    m.max_us_redline
                );
            }
        }
    }
}
