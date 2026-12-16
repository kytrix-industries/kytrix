use std::{
    hint::black_box,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use data_core::{
    BoxFuture, DataStream, Decimal, StreamProducer, UnixMillis, data_stream_channel, parse_decimal,
};
use market_model::{
    Adjustment, BINANCE_SPOT, Candle, CandleQuery, CapabilityId, CapabilitySet, CatalogReader,
    CatalogSnapshot, ForceOrder, Instrument, InstrumentSelection, ListingInfo, ListingKey,
    ListingStatus, LongShortRatioPoint, MarketDataSource, MarketError, MarketTrade,
    OpenInterestPoint, OrderBookLevel, OrderBookSnapshot, OrderBookUpdate, PredictionEventDetail,
    PredictionEventRef, PredictionEventsPage, PredictionEventsQuery, PredictionLegRef,
    PredictionOrderBook, PredictionOrderBookUpdate, PredictionRange, PredictionSeries,
    QuantityKind, ScopeDescriptor, StatsQuery, TakerVolumePoint, Ticker, TimeFrame, VenueId,
    VenueRoute, test_support::FakeMarketHub,
};
use smol_str::SmolStr;
use ui::{
    headless::HeadlessBackend,
    math::{LogicalSize, px},
};
use widget::{prelude::*, test_support::WidgetTestHarness};
use widget_order_book::{
    OrderBookTabConfig, OrderBookWidget,
    book::{BookSide, GroupedBookSnapshot, ListingPrecision, OrderBookEngine},
    depth::{AdaptiveDepthState, build_depth_ladder},
    grouping::{AdaptiveGroupingState, build_adaptive_ladder, effective_min_step},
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

fn dec(s: &str) -> Decimal {
    parse_decimal(s).expect("decimal")
}

fn ts(ms: i64) -> UnixMillis {
    UnixMillis::new(ms).expect("ts")
}

fn make_depth_snapshot(listing: ListingKey, count: u64, sequence: u64) -> OrderBookSnapshot {
    let mut asks = Vec::with_capacity(count as usize);
    let mut bids = Vec::with_capacity(count as usize);
    for i in 1..=count {
        let ask_p = Decimal::new(5_000_000 + i as i64, 2);
        let bid_p = Decimal::new(5_000_000 - i as i64, 2);
        let qty = Decimal::new(100 + (i % 900) as i64, 3);
        asks.push(OrderBookLevel {
            price: ask_p,
            quantity: qty,
        });
        bids.push(OrderBookLevel {
            price: bid_p,
            quantity: qty,
        });
    }
    OrderBookSnapshot {
        listing,
        sequence,
        timestamp: ts(1_700_000_000_000 + sequence as i64 * 10),
        bids,
        asks,
    }
}

fn make_5k_snapshot(listing: ListingKey) -> OrderBookSnapshot {
    make_depth_snapshot(listing, 5_000, 100)
}

struct PerfOrderBookHub {
    inner: FakeMarketHub,
    snapshot: OrderBookSnapshot,
    producer: Mutex<Option<StreamProducer<OrderBookUpdate>>>,
}

impl PerfOrderBookHub {
    fn new(listing: ListingKey, snapshot: OrderBookSnapshot) -> Self {
        let inner = FakeMarketHub::new();
        let route = listing.route.clone();
        let caps = CapabilitySet::EMPTY.with(CapabilityId::OrderBook);
        let scope = ScopeDescriptor {
            route: route.clone(),
            capabilities: caps,
            has_catalog: true,
        };
        let info = ListingInfo {
            key: listing,
            instrument: Instrument::Spot {
                base: SmolStr::new_static("BTC"),
                quote: SmolStr::new_static("USDT"),
                disambiguator: None,
            },
            status: ListingStatus::Trading,
            description: None,
            native_symbol: SmolStr::new_static("BTCUSDT"),
            price_tick: dec("0.01"),
            qty_step: dec("0.001"),
            contract_size: None,
            quantity_kind: QuantityKind::BaseUnits,
            capabilities: caps,
        };
        inner.set_catalog(vec![scope], vec![info]);
        inner.state.write().order_book_depths.insert(route, 5_000);
        Self {
            inner,
            snapshot,
            producer: Mutex::new(None),
        }
    }

    fn push_delta(&self, update: OrderBookUpdate) {
        if let Some(prod) = self.producer.lock().unwrap().as_ref() {
            let _ = prod.try_push(update);
        }
    }
}

impl CatalogReader for PerfOrderBookHub {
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

impl MarketDataSource for PerfOrderBookHub {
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
        _listing: ListingKey,
        _depth: u16,
    ) -> BoxFuture<'_, Result<OrderBookSnapshot, MarketError>> {
        let snap = self.snapshot.clone();
        Box::pin(async move { Ok(snap) })
    }
    fn subscribe_order_book(
        &self,
        _listing: ListingKey,
        _depth: u16,
    ) -> BoxFuture<'_, Result<DataStream<OrderBookUpdate>, MarketError>> {
        let (prod, stream) = data_stream_channel(256);
        *self.producer.lock().unwrap() = Some(prod);
        Box::pin(async move { Ok(stream) })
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

    let route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let listing = ListingKey::new(route, "BTC/USDT");
    let precision = ListingPrecision {
        price_tick: dec("0.01"),
        quantity_tick: dec("0.001"),
    };
    let snap_5k = make_5k_snapshot(listing.clone());

    let mut engine = OrderBookEngine::new();
    engine.apply_snapshot(&snap_5k);
    let mut grouped = GroupedBookSnapshot::default();
    engine.group_into(
        precision,
        precision.price_tick,
        precision.price_tick,
        25,
        &mut grouped,
    );

    let group_5k_us = measure_median_batched_us(10, 101, || {
        engine.group_into(
            black_box(precision),
            black_box(precision.price_tick),
            black_box(precision.price_tick),
            25,
            &mut grouped,
        );
        black_box(grouped.asks.len());
    });
    metrics.push(Metric {
        name: "order_book_5k_early_exit_group_us",
        median_us: group_5k_us,
        max_us_redline: 150.0,
    });

    let group_150_us = measure_median_batched_us(10, 101, || {
        engine.group_into(
            black_box(precision),
            black_box(precision.price_tick),
            black_box(precision.price_tick),
            150,
            &mut grouped,
        );
        black_box(grouped.asks.len());
    });
    metrics.push(Metric {
        name: "order_book_5k_group_150_rows_us",
        median_us: group_150_us,
        max_us_redline: 250.0,
    });
    engine.group_into(
        precision,
        precision.price_tick,
        precision.price_tick,
        25,
        &mut grouped,
    );

    let depth_cases: [(u16, Option<usize>, Option<usize>); 12] = [
        (10, Some(10), None),
        (10, Some(4), Some(50)),
        (20, Some(20), Some(50)),
        (20, Some(12), None),
        (400, Some(400), Some(100)),
        (1_000, Some(1_000), None),
        (5_000, Some(5_000), Some(150)),
        (5_000, Some(80), Some(50)),
        (5_000, Some(42), Some(20)),
        (5_000, Some(18), Some(50)),
        (5_000, Some(3), None),
        (12, Some(12), Some(25)),
    ];
    let depth_ladder_us = measure_median_batched_us(20, 201, || {
        let mut acc = 0usize;
        for &(route_depth, raw_depth, pref) in &depth_cases {
            let ladder = build_depth_ladder(black_box(route_depth), black_box(raw_depth));
            acc = acc
                .wrapping_add(ladder.len())
                .wrapping_add(ladder.default_option())
                .wrapping_add(ladder.resolve_preference(black_box(pref)));
        }
        black_box(acc);
    });
    metrics.push(Metric {
        name: "order_book_adaptive_depth_ladder_build_us",
        median_us: depth_ladder_us,
        max_us_redline: 2.0,
    });

    let mut depth_hysteresis_state = AdaptiveDepthState::new(5_000);
    depth_hysteresis_state.on_initial_sync(engine.raw_depth(), None);
    let depth_hysteresis_us = measure_median_batched_us(20, 201, || {
        let raw = engine.raw_depth();
        black_box(depth_hysteresis_state.on_live_book(black_box(raw), None));
    });
    metrics.push(Metric {
        name: "order_book_live_depth_hysteresis_check_us",
        median_us: depth_hysteresis_us,
        max_us_redline: 1.0,
    });

    let ladder_cases = [
        (VenueId::Binance, dec("0.01"), dec("60000"), dec("1000")),
        (VenueId::Binance, dec("0.1"), dec("47600"), dec("200")),
        (VenueId::Binance, dec("0.01"), dec("3000"), dec("150")),
        (VenueId::Binance, dec("0.01"), dec("150"), dec("15")),
        (
            VenueId::Binance,
            dec("0.00000001"),
            dec("0.00001234"),
            dec("0.000003"),
        ),
        (VenueId::Binance, dec("0.0001"), dec("1.0000"), dec("0.004")),
        (VenueId::Hyperliquid, dec("0.1"), dec("60000"), dec("19")),
        (VenueId::Hyperliquid, dec("0.0001"), dec("150"), dec("0.19")),
    ];
    let adaptive_ladder_us = measure_median_batched_us(20, 201, || {
        let mut total = 0usize;
        for &(venue, tick, mid, span) in &ladder_cases {
            let eff = effective_min_step(black_box(venue), black_box(tick), Some(black_box(mid)));
            let ladder = build_adaptive_ladder(eff, Some(mid), black_box(span));
            total += ladder.len();
        }
        black_box(total);
    });
    metrics.push(Metric {
        name: "order_book_adaptive_ladder_build_us",
        median_us: adaptive_ladder_us,
        max_us_redline: 10.0,
    });

    let mut hysteresis_state = AdaptiveGroupingState::new(VenueId::Binance, precision.price_tick);
    let mut hysteresis_cfg = None;
    hysteresis_state.on_initial_sync(
        engine.mid_price(),
        engine.raw_book_span(),
        &mut hysteresis_cfg,
    );
    let hysteresis_check_us = measure_median_batched_us(20, 201, || {
        let mid = engine.mid_price();
        let span = engine.raw_book_span();
        black_box(hysteresis_state.on_live_book(
            black_box(mid),
            black_box(span),
            &mut hysteresis_cfg,
        ));
    });
    metrics.push(Metric {
        name: "order_book_live_hysteresis_check_us",
        median_us: hysteresis_check_us,
        max_us_redline: 5.0,
    });

    let (ask_cutoff, bid_cutoff) = grouped.window_cutoffs(25);
    let deep_noise = OrderBookUpdate {
        listing: listing.clone(),
        is_snapshot: false,
        first_sequence: 101,
        last_sequence: 101,
        previous_sequence: Some(100),
        timestamp: ts(1_700_000_000_500),
        asks: vec![OrderBookLevel {
            price: Decimal::new(5_004_000, 2),
            quantity: dec("4.000"),
        }],
        bids: vec![OrderBookLevel {
            price: Decimal::new(4_996_000, 2),
            quantity: dec("4.000"),
        }],
    };
    let deep_noise_us = measure_median_batched_us(20, 201, || {
        black_box(engine.update_affects_window(
            black_box(&deep_noise),
            black_box(ask_cutoff),
            black_box(bid_cutoff),
        ));
    });
    metrics.push(Metric {
        name: "order_book_deep_noise_skip_us",
        median_us: deep_noise_us,
        max_us_redline: 20.0,
    });

    let hub = Arc::new(PerfOrderBookHub::new(listing.clone(), snap_5k));
    let sel = InstrumentSelection::new(listing.clone());
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<OrderBookWidget>()
        .expect("register order_book");
    let pane_id = PaneId::generate();
    let tabs_cfg =
        InstrumentTabsConfig::single_with_config(Some(sel), OrderBookTabConfig::default());
    let pane = widget::persistence::PaneSpec {
        id: pane_id,
        content: widget::persistence::PaneContentSpec::Widget {
            widget_id: SmolStr::new(OrderBookWidget::DESCRIPTOR.id.as_str()),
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
            name: SmolStr::new_static("PerfOrderBook"),
            layout: widget::persistence::WorkspaceLayout::Pane { pane },
        }],
        widget_defaults: Default::default(),
    };
    let hub_setup = Arc::clone(&hub);
    let mut harness = WidgetTestHarness::for_workspace(
        registry,
        doc,
        LogicalSize::new(px(420.0), px(760.0)),
        HeadlessBackend::Auto,
        move |_, services, _| {
            services.insert::<dyn CatalogReader>(Arc::clone(&hub_setup) as Arc<dyn CatalogReader>);
            services.insert::<dyn MarketDataSource>(
                Arc::clone(&hub_setup) as Arc<dyn MarketDataSource>,
            );
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("50000.01"))
    });
    harness.pump_until_idle(80);

    let last_stats = harness.window().last_render_stats();
    let backend_name = last_stats.backend_name;
    let draw_calls = last_stats.draw_calls as u64;
    invariants.push(Invariant {
        name: "order_book_draw_calls_bounded",
        actual: draw_calls,
        limit: 35,
        passed: draw_calls > 0 && draw_calls <= 35,
    });

    let mut non_idle = 0u64;
    for _ in 0..10 {
        let out = harness.pump_frame(16.6);
        if !out.idle {
            non_idle += 1;
        }
    }
    invariants.push(Invariant {
        name: "order_book_idle_frames_zero_redraw",
        actual: non_idle,
        limit: 0,
        passed: non_idle == 0,
    });

    let baseline_nodes = harness.dom_nodes().len();
    let toolbar_rebuilds_before = harness
        .manager
        .stage()
        .pane_widget_ref::<OrderBookWidget>(&harness.primary_pane)
        .expect("order book widget")
        .toolbar_rebuilds();
    let mut seq = 100u64;
    let mut delta_max_churn = 0u64;
    let mut delta_layouts = 0u64;
    let live_delta_us = measure_median_us(3, 21, || {
        seq += 1;
        let qty = Decimal::new(150 + (seq % 700) as i64, 3);
        let far_jitter = Decimal::new(5_005_000 + ((seq % 20) as i64 * 10), 2);
        hub.push_delta(OrderBookUpdate {
            listing: listing.clone(),
            is_snapshot: false,
            first_sequence: seq,
            last_sequence: seq,
            previous_sequence: Some(seq - 1),
            timestamp: ts(1_700_000_001_000 + seq as i64 * 20),
            asks: vec![
                OrderBookLevel {
                    price: Decimal::new(5_000_002, 2),
                    quantity: qty,
                },
                OrderBookLevel {
                    price: far_jitter,
                    quantity: qty,
                },
            ],
            bids: vec![OrderBookLevel {
                price: Decimal::new(4_999_998, 2),
                quantity: qty,
            }],
        });
        let out = harness.pump_frame(16.6);
        if out.did_layout {
            delta_layouts += 1;
        }
        let cur = harness.dom_nodes().len();
        delta_max_churn = delta_max_churn.max(cur.abs_diff(baseline_nodes) as u64);
    });
    let toolbar_rebuilds_delta = harness
        .manager
        .stage()
        .pane_widget_ref::<OrderBookWidget>(&harness.primary_pane)
        .expect("order book widget")
        .toolbar_rebuilds()
        .saturating_sub(toolbar_rebuilds_before);
    invariants.push(Invariant {
        name: "order_book_live_jitter_zero_toolbar_rebuild",
        actual: toolbar_rebuilds_delta,
        limit: 0,
        passed: toolbar_rebuilds_delta == 0,
    });
    invariants.push(Invariant {
        name: "order_book_live_delta_zero_node_churn",
        actual: delta_max_churn,
        limit: 0,
        passed: delta_max_churn == 0,
    });
    invariants.push(Invariant {
        name: "order_book_live_delta_zero_layout",
        actual: delta_layouts,
        limit: 0,
        passed: delta_layouts == 0,
    });
    metrics.push(Metric {
        name: "order_book_live_delta_frame_us",
        median_us: live_delta_us,
        max_us_redline: 4_000.0,
    });

    seq += 1;
    hub.push_delta(OrderBookUpdate {
        listing: listing.clone(),
        is_snapshot: false,
        first_sequence: seq,
        last_sequence: seq,
        previous_sequence: Some(seq - 1),
        timestamp: ts(1_700_000_010_000),
        asks: vec![OrderBookLevel {
            price: Decimal::new(5_000_001, 2),
            quantity: dec("18.500"),
        }],
        bids: vec![OrderBookLevel {
            price: Decimal::new(4_999_999, 2),
            quantity: dec("42.000"),
        }],
    });
    let _ = harness.pump_frame(16.6);
    let _ = harness.pump_frame(16.6);

    let rebuilds_before_anim = harness.headless.batch_rebuilds(harness.win);
    let mut anim_paint_or_layout = 0u64;
    let anim_motion_us = measure_median_us(1, 7, || {
        let out = harness.pump_frame(16.6);
        if !out.idle && (out.did_paint || out.did_layout || !out.motion_only_update) {
            anim_paint_or_layout += 1;
        }
        black_box(out.motion_only_update);
    });
    let anim_rebuilds = harness
        .headless
        .batch_rebuilds(harness.win)
        .saturating_sub(rebuilds_before_anim);
    invariants.push(Invariant {
        name: "order_book_anim_motion_only_zero_paint",
        actual: anim_paint_or_layout + anim_rebuilds,
        limit: 0,
        passed: anim_paint_or_layout == 0 && anim_rebuilds == 0,
    });
    metrics.push(Metric {
        name: "order_book_motion_only_anim_frame_us",
        median_us: anim_motion_us,
        max_us_redline: 2_000.0,
    });

    harness.pump_until_idle(80);

    let bids_slot_rect = {
        let w_view = harness
            .manager
            .stage()
            .pane_widget_ref::<OrderBookWidget>(&harness.primary_pane)
            .expect("order book widget");
        let bar = w_view.side_bar_node(BookSide::Bid, 0).expect("bid bar 0");
        let parent_layer = harness.window().parent(bar).expect("bars layer");
        let bids_slot = harness.window().parent(parent_layer).expect("bids slot");
        harness.rect_of(bids_slot)
    };
    let nodes_idle_before_hover = harness.dom_nodes().len();
    harness.hover(
        bids_slot_rect.origin.x.value() + bids_slot_rect.size.width.value() * 0.5,
        bids_slot_rect.origin.y.value() + 10.0,
    );
    harness.pump_frame(16.6);
    let nodes_before_hover = harness.dom_nodes().len();
    let mut hover_max_churn = 0u64;
    let mut hover_layouts = 0u64;
    let mut step = 0usize;
    let hover_us = measure_median_us(3, 21, || {
        step += 1;
        let row_y = bids_slot_rect.origin.y.value()
            + 8.0
            + ((step % 8) as f32 * 26.0).min((bids_slot_rect.size.height.value() - 16.0).max(8.0));
        harness.headless.inject_input(
            harness.win,
            ui::event::InputKind::PointerMove {
                position: ui::math::LogicalPoint::new(
                    px(bids_slot_rect.origin.x.value() + bids_slot_rect.size.width.value() * 0.5),
                    px(row_y),
                ),
                modifiers: ui::event::Modifiers::empty(),
            },
        );
        let out = harness.pump_frame(16.6);
        if out.did_layout {
            hover_layouts += 1;
        }
        let cur = harness.dom_nodes().len();
        hover_max_churn = hover_max_churn.max(cur.abs_diff(nodes_before_hover) as u64);
    });
    harness.hover(4.0, 4.0);
    harness.pump_until_idle(60);
    hover_max_churn += harness.dom_nodes().len().abs_diff(nodes_idle_before_hover) as u64;
    invariants.push(Invariant {
        name: "order_book_hover_zero_node_churn",
        actual: hover_max_churn,
        limit: 0,
        passed: hover_max_churn == 0,
    });
    invariants.push(Invariant {
        name: "order_book_hover_zero_layout",
        actual: hover_layouts,
        limit: 0,
        passed: hover_layouts == 0,
    });
    metrics.push(Metric {
        name: "order_book_hover_sweep_frame_us",
        median_us: hover_us,
        max_us_redline: 2_500.0,
    });

    let thin_snap = make_depth_snapshot(listing.clone(), 100, 1);
    let thin_hub = Arc::new(PerfOrderBookHub::new(listing.clone(), thin_snap));
    let thin_sel = InstrumentSelection::new(listing.clone());
    let mut thin_reg = WidgetRegistry::new();
    thin_reg
        .register_widget::<OrderBookWidget>()
        .expect("register order_book");
    let thin_pane_id = PaneId::generate();
    let thin_tabs_cfg =
        InstrumentTabsConfig::single_with_config(Some(thin_sel), OrderBookTabConfig::default());
    let thin_pane = widget::persistence::PaneSpec {
        id: thin_pane_id,
        content: widget::persistence::PaneContentSpec::Widget {
            widget_id: SmolStr::new(OrderBookWidget::DESCRIPTOR.id.as_str()),
            config: Some(VersionedWidgetConfig::encode(&thin_tabs_cfg).unwrap()),
        },
        follow_group: None,
    };
    let thin_ws_id = widget::persistence::WorkspaceId::generate();
    let thin_doc = widget::persistence::WorkspacesDocument {
        schema_version: widget::persistence::WORKSPACES_SCHEMA_VERSION,
        active: Some(thin_ws_id.clone()),
        entries: vec![widget::persistence::WorkspaceEntry {
            id: thin_ws_id,
            name: SmolStr::new_static("PerfOrderBookThinDepth"),
            layout: widget::persistence::WorkspaceLayout::Pane { pane: thin_pane },
        }],
        widget_defaults: Default::default(),
    };
    let thin_hub_setup = Arc::clone(&thin_hub);
    let mut thin_harness = WidgetTestHarness::for_workspace(
        thin_reg,
        thin_doc,
        LogicalSize::new(px(420.0), px(760.0)),
        HeadlessBackend::Auto,
        move |_, services, _| {
            services
                .insert::<dyn CatalogReader>(Arc::clone(&thin_hub_setup) as Arc<dyn CatalogReader>);
            services.insert::<dyn MarketDataSource>(
                Arc::clone(&thin_hub_setup) as Arc<dyn MarketDataSource>
            );
        },
    );
    thin_harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("50000.01"))
    });
    thin_harness.pump_until_idle(60);

    let thin_rebuilds_before = thin_harness
        .manager
        .stage()
        .pane_widget_ref::<OrderBookWidget>(&thin_harness.primary_pane)
        .expect("thin order book widget")
        .toolbar_rebuilds();
    for step in 0..20u64 {
        let count = if step % 2 == 0 { 65 } else { 135 };
        let snap = make_depth_snapshot(listing.clone(), count, step + 2);
        thin_hub.push_delta(OrderBookUpdate {
            listing: listing.clone(),
            is_snapshot: true,
            first_sequence: snap.sequence,
            last_sequence: snap.sequence,
            previous_sequence: None,
            timestamp: snap.timestamp,
            bids: snap.bids,
            asks: snap.asks,
        });
        let _ = thin_harness.pump_frame(16.6);
    }
    let thin_rebuilds_delta = thin_harness
        .manager
        .stage()
        .pane_widget_ref::<OrderBookWidget>(&thin_harness.primary_pane)
        .expect("thin order book widget")
        .toolbar_rebuilds()
        .saturating_sub(thin_rebuilds_before);
    invariants.push(Invariant {
        name: "order_book_thin_depth_hysteresis_zero_toolbar_rebuild",
        actual: thin_rebuilds_delta,
        limit: 0,
        passed: thin_rebuilds_delta == 0,
    });

    println!(
        "PERF_GATE_JSON:{}",
        format_json(backend_name, &invariants, &metrics)
    );

    if std::env::var_os("KYTRIX_PERF_GATE_XTASK").is_none() {
        for inv in &invariants {
            assert!(
                inv.passed,
                "perf_gate invariant {} failed: actual={} limit={}",
                inv.name, inv.actual, inv.limit
            );
        }
        if !cfg!(debug_assertions) {
            for m in &metrics {
                assert!(
                    m.median_us <= m.max_us_redline,
                    "perf_gate redline {} failed: median={:.2}us > {:.2}us",
                    m.name,
                    m.median_us,
                    m.max_us_redline
                );
            }
        }
    }
}
