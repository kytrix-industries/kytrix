use std::{
    hint::black_box,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use ahash::AHashMap;
use data_core::{
    BoxFuture, DataStream, Decimal, StreamProducer, UnixMillis, data_stream_channel, parse_decimal,
};
use i18n::{Locale, Translate};
use market_model::{
    Adjustment, BINANCE_SPOT, Candle, CandleQuery, CapabilityId, CapabilitySet, CatalogReader,
    CatalogSnapshot, ForceOrder, InstrumentKind, ListingInfo, ListingKey, ListingStatus,
    LongShortRatioPoint, MarketDataSource, MarketError, MarketTrade, OpenInterestPoint,
    OrderBookSnapshot, OrderBookUpdate, PredictionEventDetail, PredictionEventRef,
    PredictionEventsPage, PredictionEventsQuery, PredictionLegRef, PredictionOrderBook,
    PredictionOrderBookUpdate, PredictionRange, PredictionSeries, QuantityKind, ScopeDescriptor,
    StatsQuery, TakerVolumePoint, Ticker, TimeFrame, VenueId, VenueRoute,
    test_support::FakeMarketHub,
};
use smol_str::{SmolStr, format_smolstr};
use ui::{
    event::{InputKind, KeyCode, Modifiers, PointerButton, ScrollDelta, ScrollPhase},
    headless::HeadlessBackend,
    kit::icon::IconName,
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    reactive::ReactiveRuntime,
    runtime::types::Dispatcher,
    style::Cursor,
    theme::{Density, MarketColorScheme, ThemeConfig, ThemeSignal},
};
use watch_list::{
    FilterPolarity, MAX_WATCH_LIST_ENTRIES, SortDirection, WatchColumn, WatchListConfig,
    WatchListGroupConfig, WatchListSort, WatchListSortColumn, WatchListWidget,
    engine::WatchListEngine,
};
use widget::{prelude::*, test_support::WidgetTestHarness};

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

fn make_ticker(key: &ListingKey, seq: i64, idx: usize) -> Ticker {
    let open = Decimal::new(10_000 + (idx as i64) * 50, 2);
    let delta = ((seq + idx as i64) % 41) - 20;
    let last = open + Decimal::new(delta * 10, 2);
    Ticker {
        listing: key.clone(),
        timestamp: UnixMillis::new(1_700_000_000_000 + seq * 16).expect("ts"),
        monotonic_id: Some(seq),
        open,
        high: Some(last + Decimal::new(300, 2)),
        low: Some(open - Decimal::new(250, 2)),
        last,
        volume: Decimal::new(150_000 + seq * 10, 2),
        quote_volume: Some(Decimal::new(15_000_000 + seq * 1_000, 2)),
        mark_price: None,
        index_price: None,
    }
}

struct PerfWatchHub {
    inner: FakeMarketHub,
    keys: Vec<ListingKey>,
    initial: AHashMap<ListingKey, Ticker>,
    producers: Mutex<AHashMap<ListingKey, StreamProducer<Ticker>>>,
}

impl PerfWatchHub {
    fn new(count: usize) -> Self {
        let inner = FakeMarketHub::new();
        let route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
        let caps = CapabilitySet::EMPTY.with(CapabilityId::Tickers);
        let mut keys = Vec::with_capacity(count);
        let mut infos = Vec::with_capacity(count);
        let mut initial = AHashMap::with_capacity(count);
        for i in 0..count {
            let sym = format_smolstr!("SYM{i}USDT");
            let base = format_smolstr!("SYM{i}");
            let key = ListingKey::new(route.clone(), sym.clone());
            infos.push(ListingInfo {
                key: key.clone(),
                kind: InstrumentKind::Spot,
                status: ListingStatus::Trading,
                base: base.clone(),
                quote: SmolStr::new_static("USDT"),
                settle: None,
                display_name: format_smolstr!("{base}/USDT"),
                native_symbol: sym,
                price_tick: dec("0.01"),
                qty_step: dec("0.001"),
                contract_size: None,
                quantity_kind: QuantityKind::BaseUnits,
                capabilities: caps,
            });
            initial.insert(key.clone(), make_ticker(&key, 1, i));
            keys.push(key);
        }
        inner.set_catalog(
            vec![ScopeDescriptor {
                route,
                capabilities: caps,
                has_catalog: true,
            }],
            infos,
        );
        Self {
            inner,
            keys,
            initial,
            producers: Mutex::new(AHashMap::with_capacity(count)),
        }
    }

    fn push_ticker(&self, key: &ListingKey, ticker: Ticker) {
        if let Some(prod) = self.producers.lock().unwrap().get(key) {
            let _ = prod.try_push(ticker);
        }
    }
}

impl CatalogReader for PerfWatchHub {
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

impl MarketDataSource for PerfWatchHub {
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
        let ans = self
            .initial
            .get(&l)
            .cloned()
            .ok_or(MarketError::ListingNotFound(l));
        Box::pin(async move { ans })
    }
    fn all_tickers(&self, r: VenueRoute) -> BoxFuture<'_, Result<Vec<Ticker>, MarketError>> {
        self.inner.all_tickers(r)
    }
    fn subscribe_ticker(
        &self,
        l: ListingKey,
    ) -> BoxFuture<'_, Result<DataStream<Ticker>, MarketError>> {
        let (prod, stream) = data_stream_channel(128);
        self.producers.lock().unwrap().insert(l, prod);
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
fn perf_gate_suite() {
    let mut invariants = Vec::new();
    let mut metrics = Vec::new();

    let hub = Arc::new(PerfWatchHub::new(MAX_WATCH_LIST_ENTRIES));
    let keys = hub.keys.clone();

    {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("rt");
        let mut reactive = ReactiveRuntime::new();
        let theme = ThemeSignal::new(&mut reactive, ThemeConfig::default());
        let store = Arc::new(i18n_locales::load_embedded().expect("i18n"));
        let host = WidgetHost::new(
            &mut reactive,
            rt.handle().clone(),
            Dispatcher::new(),
            theme,
            Translate::new(store, Locale::En),
        );
        let snapshot = hub.snapshot();
        let mut engine =
            WatchListEngine::from_config(WatchListConfig::from_entries(keys.clone()), None, &host);
        let _ = engine.reconcile_catalog(Some(&snapshot), &host, 0.0);
        let mut flashes = Vec::with_capacity(MAX_WATCH_LIST_ENTRIES);
        for (idx, key) in keys.iter().enumerate() {
            let _ = engine.apply_ticker_update(key, 1, make_ticker(key, 1, idx), &[], &mut flashes);
        }
        let _ = engine.finish_live_batch(true, 0.0, false);

        let mut seq = 2_i64;
        let mut now_s = 1.0_f64;
        let live_us = measure_median_batched_us(10, 101, || {
            flashes.clear();
            seq += 1;
            now_s += 0.016;
            for (idx, key) in keys.iter().enumerate() {
                let _ = engine.apply_ticker_update(
                    key,
                    1,
                    make_ticker(key, seq, idx),
                    &[],
                    &mut flashes,
                );
            }
            let out = engine.finish_live_batch(true, now_s, false);
            black_box(out.any_updated);
        });
        metrics.push(Metric {
            name: "watch_list_engine_100_live_batch_us",
            median_us: live_us,
            max_us_redline: 60.0,
        });

        let mut toggle = false;
        let sort_us = measure_median_batched_us(10, 101, || {
            toggle = !toggle;
            engine.set_sort(
                Some(WatchListSort::new(
                    WatchListSortColumn::ChangePercent,
                    if toggle {
                        SortDirection::Desc
                    } else {
                        SortDirection::Asc
                    },
                )),
                black_box(2.0),
            );
            let _ = engine.set_polarity(
                if toggle {
                    FilterPolarity::UpOnly
                } else {
                    FilterPolarity::All
                },
                black_box(2.0),
            );
            black_box(engine.projected().len());
        });
        metrics.push(Metric {
            name: "watch_list_engine_100_sort_filter_us",
            median_us: sort_us,
            max_us_redline: 30.0,
        });

        engine.set_sort(None, 2.0);
        let _ = engine.set_polarity(FilterPolarity::All, 2.0);
        let mut pol_step = 0usize;
        let polarity_us = measure_median_batched_us(10, 101, || {
            pol_step = (pol_step + 1) % 3;
            let next = match pol_step {
                1 => FilterPolarity::UpOnly,
                2 => FilterPolarity::DownOnly,
                _ => FilterPolarity::All,
            };
            let _ = engine.set_polarity(next, black_box(3.0));
            black_box(engine.projected().len());
        });
        metrics.push(Metric {
            name: "watch_list_engine_100_polarity_filter_us",
            median_us: polarity_us,
            max_us_redline: 5.0,
        });
    }

    let cfg = WatchListConfig {
        lists: vec![
            WatchListGroupConfig {
                id: SmolStr::new_static("main"),
                name: SmolStr::new_static("All 100"),
                entries: keys.clone(),
                pinned: vec![keys[0].clone(), keys[1].clone()],
                sort: None,
            },
            WatchListGroupConfig {
                id: SmolStr::new_static("top"),
                name: SmolStr::new_static("Top 30"),
                entries: keys[..30].to_vec(),
                pinned: vec![keys[0].clone()],
                sort: Some(WatchListSort::new(
                    WatchListSortColumn::ChangePercent,
                    SortDirection::Desc,
                )),
            },
        ],
        active_list_id: SmolStr::new_static("main"),
    };

    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<WatchListWidget>()
        .expect("register watch_list");
    let pane_id = PaneId::generate();
    let pane = PaneSpec {
        id: pane_id.clone(),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new(WatchListWidget::DESCRIPTOR.id.as_str()),
            config: Some(VersionedWidgetConfig::encode(&cfg).expect("encode cfg")),
        },
        follow_group: None,
    };
    let ws_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("PerfWatchList"),
            layout: WorkspaceLayout::Pane { pane },
        }],
        widget_defaults: Default::default(),
    };

    let hub_setup = Arc::clone(&hub);
    let mut harness = WidgetTestHarness::for_workspace(
        registry,
        doc,
        LogicalSize::new(px(960.0), px(720.0)),
        HeadlessBackend::Auto,
        move |_, services, _| {
            services.insert::<dyn CatalogReader>(Arc::clone(&hub_setup) as Arc<dyn CatalogReader>);
            services.insert::<dyn MarketDataSource>(
                Arc::clone(&hub_setup) as Arc<dyn MarketDataSource>,
            );
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("SYM0/USDT"))
    });
    harness.pump_until_idle(80);

    let last_stats = harness.window().last_render_stats();
    let backend_name = last_stats.backend_name;
    let draw_calls = last_stats.draw_calls as u64;
    invariants.push(Invariant {
        name: "watch_list_draw_calls_bounded",
        actual: draw_calls,
        limit: 32,
        passed: draw_calls > 0 && draw_calls <= 32,
    });

    let mut non_idle = 0u64;
    for _ in 0..10 {
        let out = harness.pump_frame(16.6);
        if !out.idle {
            non_idle += 1;
        }
    }
    invariants.push(Invariant {
        name: "watch_list_idle_frames_zero_redraw",
        actual: non_idle,
        limit: 0,
        passed: non_idle == 0,
    });

    let baseline_nodes = harness.dom_nodes().len();
    let mut live_seq = 10_i64;
    let mut live_churn = 0u64;
    let mut live_layouts = 0u64;
    let live_frame_us = measure_median_us(3, 21, || {
        live_seq += 1;
        for (i, key) in keys.iter().enumerate().take(16) {
            hub.push_ticker(key, make_ticker(key, live_seq, i));
        }
        let out = harness.pump_frame(16.6);
        if out.did_layout {
            live_layouts += 1;
        }
        live_churn = live_churn.max(harness.dom_nodes().len().abs_diff(baseline_nodes) as u64);
    });
    invariants.push(Invariant {
        name: "watch_list_live_batch_zero_node_churn",
        actual: live_churn,
        limit: 0,
        passed: live_churn == 0,
    });
    invariants.push(Invariant {
        name: "watch_list_live_batch_zero_layout",
        actual: live_layouts,
        limit: 0,
        passed: live_layouts == 0,
    });
    metrics.push(Metric {
        name: "watch_list_live_batch_frame_us",
        median_us: live_frame_us,
        max_us_redline: 4_000.0,
    });

    live_seq += 1;
    hub.push_ticker(&keys[0], make_ticker(&keys[0], live_seq + 7, 0));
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
        name: "watch_list_anim_motion_only_zero_paint",
        actual: anim_paint_or_layout + anim_rebuilds,
        limit: 0,
        passed: anim_paint_or_layout == 0 && anim_rebuilds == 0,
    });
    metrics.push(Metric {
        name: "watch_list_motion_only_anim_frame_us",
        median_us: anim_motion_us,
        max_us_redline: 2_000.0,
    });

    harness.pump_until_idle(80);

    let slot_rect = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&pane_id)
            .expect("wl");
        harness.rect_of(wl.table_slot_node())
    };

    let nodes_before_scroll = harness.dom_nodes().len();
    let mut scroll_churn = 0u64;
    let mut scroll_layouts = 0u64;
    for i in 0..8 {
        let dy = if i < 4 { 140.0 } else { -140.0 };
        harness.headless.inject_input(
            harness.win,
            InputKind::Scroll {
                position: LogicalPoint::new(
                    px(slot_rect.origin.x.value() + slot_rect.size.width.value() * 0.5),
                    px(slot_rect.origin.y.value() + slot_rect.size.height.value() * 0.5),
                ),
                delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(dy))),
                phase: ScrollPhase::Update,
                modifiers: Modifiers::empty(),
            },
        );
        let out = harness.pump_frame(16.6);
        if out.did_layout {
            scroll_layouts += 1;
        }
        scroll_churn =
            scroll_churn.max(harness.dom_nodes().len().abs_diff(nodes_before_scroll) as u64);
    }
    invariants.push(Invariant {
        name: "watch_list_scroll_zero_node_churn",
        actual: scroll_churn,
        limit: 0,
        passed: scroll_churn == 0,
    });
    invariants.push(Invariant {
        name: "watch_list_scroll_zero_layout",
        actual: scroll_layouts,
        limit: 0,
        passed: scroll_layouts == 0,
    });

    harness.pump_until_idle(60);

    let nodes_before_hover = harness.dom_nodes().len();
    harness.hover(
        slot_rect.origin.x.value() + 100.0,
        slot_rect.origin.y.value() + 12.0,
    );
    let mut hover_churn = 0u64;
    let mut hover_layouts = 0u64;
    let mut step = 0usize;
    let hover_us = measure_median_us(3, 21, || {
        step += 1;
        let row_y = slot_rect.origin.y.value()
            + 8.0
            + ((step % 10) as f32 * 28.0).min((slot_rect.size.height.value() - 16.0).max(8.0));
        harness.headless.inject_input(
            harness.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(slot_rect.origin.x.value() + 100.0), px(row_y)),
                modifiers: Modifiers::empty(),
            },
        );
        let out = harness.pump_frame(16.6);
        if out.did_layout {
            hover_layouts += 1;
        }
        hover_churn =
            hover_churn.max(harness.dom_nodes().len().abs_diff(nodes_before_hover) as u64);
    });
    harness.hover(4.0, 4.0);
    harness.pump_until_idle(60);

    invariants.push(Invariant {
        name: "watch_list_hover_zero_node_churn",
        actual: hover_churn,
        limit: 0,
        passed: hover_churn == 0,
    });
    invariants.push(Invariant {
        name: "watch_list_hover_zero_layout",
        actual: hover_layouts,
        limit: 0,
        passed: hover_layouts == 0,
    });
    metrics.push(Metric {
        name: "watch_list_hover_sweep_frame_us",
        median_us: hover_us,
        max_us_redline: 2_500.0,
    });

    let (tab0_rect, tab1_rect) = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&pane_id)
            .expect("wl");
        (
            harness.rect_of(wl.tab_node(0).expect("tab 0")),
            harness.rect_of(wl.tab_node(1).expect("tab 1")),
        )
    };
    let nodes_before_tab = harness.dom_nodes().len();
    let mut tab_churn = 0u64;
    let mut tab_layouts = 0u64;
    let mut tab_idx = 0usize;
    let tab_switch_us = measure_median_us(2, 15, || {
        tab_idx = 1 - tab_idx;
        let r = if tab_idx == 1 { tab1_rect } else { tab0_rect };
        let pt = LogicalPoint::new(
            px(r.origin.x.value() + r.size.width.value() * 0.5),
            px(r.origin.y.value() + r.size.height.value() * 0.5),
        );
        harness.headless.inject_input(
            harness.win,
            InputKind::PointerDown {
                position: pt,
                button: ui::event::PointerButton::Primary,
                modifiers: Modifiers::empty(),
            },
        );
        harness.headless.inject_input(
            harness.win,
            InputKind::PointerUp {
                position: pt,
                button: ui::event::PointerButton::Primary,
                modifiers: Modifiers::empty(),
            },
        );
        let out = harness.pump_frame(16.6);
        if out.did_layout {
            tab_layouts += 1;
        }
        tab_churn = tab_churn.max(harness.dom_nodes().len().abs_diff(nodes_before_tab) as u64);
    });
    invariants.push(Invariant {
        name: "watch_list_tab_switch_zero_node_churn",
        actual: tab_churn,
        limit: 0,
        passed: tab_churn == 0,
    });
    invariants.push(Invariant {
        name: "watch_list_tab_switch_zero_layout",
        actual: tab_layouts,
        limit: 0,
        passed: tab_layouts == 0,
    });
    metrics.push(Metric {
        name: "watch_list_tab_switch_frame_us",
        median_us: tab_switch_us,
        max_us_redline: 3_000.0,
    });

    let pct_hdr_rect = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&pane_id)
            .expect("wl");
        harness.rect_of(wl.header_col_node(WatchColumn::ChangePercent))
    };
    let nodes_before_sort = harness.dom_nodes().len();
    let mut sort_churn = 0u64;
    let mut sort_layouts = 0u64;
    for _ in 0..6 {
        let pt = LogicalPoint::new(
            px(pct_hdr_rect.origin.x.value() + pct_hdr_rect.size.width.value() * 0.5),
            px(pct_hdr_rect.origin.y.value() + pct_hdr_rect.size.height.value() * 0.5),
        );
        harness.headless.inject_input(
            harness.win,
            InputKind::PointerDown {
                position: pt,
                button: ui::event::PointerButton::Primary,
                modifiers: Modifiers::empty(),
            },
        );
        harness.headless.inject_input(
            harness.win,
            InputKind::PointerUp {
                position: pt,
                button: ui::event::PointerButton::Primary,
                modifiers: Modifiers::empty(),
            },
        );
        let out = harness.pump_frame(16.6);
        if out.did_layout {
            sort_layouts += 1;
        }
        sort_churn = sort_churn.max(harness.dom_nodes().len().abs_diff(nodes_before_sort) as u64);
    }
    invariants.push(Invariant {
        name: "watch_list_sort_refresh_zero_node_churn",
        actual: sort_churn,
        limit: 0,
        passed: sort_churn == 0,
    });
    invariants.push(Invariant {
        name: "watch_list_sort_refresh_zero_layout",
        actual: sort_layouts,
        limit: 0,
        passed: sort_layouts == 0,
    });

    harness.pump_until_idle(60);
    let hdr_rects: Vec<_> = WatchColumn::ALL
        .iter()
        .map(|&col| {
            let wl = harness
                .manager
                .stage()
                .pane_widget_ref::<WatchListWidget>(&pane_id)
                .expect("wl");
            harness.rect_of(wl.header_col_node(col))
        })
        .collect();
    let nodes_before_hdr_hover = harness.dom_nodes().len();
    let mut hdr_hover_churn = 0u64;
    let mut hdr_hover_layouts = 0u64;
    for r in hdr_rects {
        harness.headless.inject_input(
            harness.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(
                    px(r.origin.x.value() + r.size.width.value() * 0.5),
                    px(r.origin.y.value() + r.size.height.value() * 0.5),
                ),
                modifiers: Modifiers::empty(),
            },
        );
        let out = harness.pump_frame(16.6);
        if out.did_layout {
            hdr_hover_layouts += 1;
        }
        hdr_hover_churn =
            hdr_hover_churn.max(harness.dom_nodes().len().abs_diff(nodes_before_hdr_hover) as u64);
    }
    harness.hover(4.0, 4.0);
    harness.pump_until_idle(60);
    invariants.push(Invariant {
        name: "watch_list_header_hover_zero_layout",
        actual: hdr_hover_layouts + hdr_hover_churn,
        limit: 0,
        passed: hdr_hover_layouts == 0 && hdr_hover_churn == 0,
    });

    harness.click(
        slot_rect.origin.x.value() + 100.0,
        slot_rect.origin.y.value() + 14.0,
    );
    harness.hover(
        slot_rect.origin.x.value() + 100.0,
        slot_rect.origin.y.value() + 14.0,
    );
    live_seq += 1;
    hub.push_ticker(&keys[1], make_ticker(&keys[1], live_seq + 9, 1));
    harness.pump_frames(2, 16.6);
    harness.headless.resize_window(
        harness.win,
        LogicalSize::new(px(1120.0), px(720.0)),
        ScaleFactor::ONE,
    );
    harness.pump_frame(16.6);
    let resize_max_err = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&pane_id)
            .expect("wl");
        let cur_slot = harness.rect_of(wl.table_slot_node());
        let mut max_err = 0.0_f32;
        for node in [
            wl.hover_veil_node(),
            wl.hover_edge_node(),
            wl.row_flash_node(1).expect("flash 1"),
        ] {
            let r = harness.rect_of(node);
            max_err = max_err
                .max((r.origin.x.value() - cur_slot.origin.x.value()).abs())
                .max((r.size.width.value() - cur_slot.size.width.value()).abs());
        }
        let drag_r = harness.rect_of(wl.hover_drag_handle_node());
        max_err = max_err.max((drag_r.origin.x.value() - (cur_slot.origin.x.value() + 2.0)).abs());
        max_err.round() as u64
    };
    invariants.push(Invariant {
        name: "watch_list_resize_overlay_aligned",
        actual: resize_max_err,
        limit: 1,
        passed: resize_max_err <= 1,
    });

    let (cur_slot, pin_hdr_rect, price_hdr_rect) = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&pane_id)
            .expect("wl");
        (
            harness.rect_of(wl.table_slot_node()),
            harness.rect_of(wl.header_col_node(WatchColumn::Pin)),
            harness.rect_of(wl.header_col_node(WatchColumn::Price)),
        )
    };
    let mut cursor_violations = 0u64;
    for sample_y in [14.0_f32, 42.0, 98.0] {
        let out = harness.headless.inject_input(
            harness.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(
                    px(cur_slot.origin.x.value() + 140.0),
                    px(cur_slot.origin.y.value() + sample_y),
                ),
                modifiers: Modifiers::empty(),
            },
        );
        if out.cursor != Cursor::Default {
            cursor_violations += 1;
        }
    }
    let pin_hdr_out = harness.headless.inject_input(
        harness.win,
        InputKind::PointerMove {
            position: LogicalPoint::new(
                px(pin_hdr_rect.origin.x.value() + pin_hdr_rect.size.width.value() * 0.5),
                px(pin_hdr_rect.origin.y.value() + pin_hdr_rect.size.height.value() * 0.5),
            ),
            modifiers: Modifiers::empty(),
        },
    );
    if pin_hdr_out.cursor != Cursor::Default {
        cursor_violations += 1;
    }
    let price_hdr_out = harness.headless.inject_input(
        harness.win,
        InputKind::PointerMove {
            position: LogicalPoint::new(
                px(price_hdr_rect.origin.x.value() + price_hdr_rect.size.width.value() * 0.5),
                px(price_hdr_rect.origin.y.value() + price_hdr_rect.size.height.value() * 0.5),
            ),
            modifiers: Modifiers::empty(),
        },
    );
    if price_hdr_out.cursor != Cursor::Pointer {
        cursor_violations += 1;
    }
    invariants.push(Invariant {
        name: "watch_list_table_row_default_cursor",
        actual: cursor_violations,
        limit: 0,
        passed: cursor_violations == 0,
    });

    let ctx_pt = LogicalPoint::new(
        px(cur_slot.origin.x.value() + 140.0),
        px(cur_slot.origin.y.value() + 42.0),
    );
    harness.headless.inject_input(
        harness.win,
        InputKind::PointerMove {
            position: ctx_pt,
            modifiers: Modifiers::empty(),
        },
    );
    harness.pump_frame(16.6);
    harness.headless.inject_input(
        harness.win,
        InputKind::PointerDown {
            position: ctx_pt,
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
        },
    );
    harness.headless.inject_input(
        harness.win,
        InputKind::PointerUp {
            position: ctx_pt,
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
        },
    );
    harness.pump_frames(2, 16.6);
    let (popup_items, hover_veil_node, hover_edge_node) = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&pane_id)
            .expect("wl");
        let root = wl.active_popup_root().expect("row context menu popup");
        let items = harness.window().children(root);
        (items, wl.hover_veil_node(), wl.hover_edge_node())
    };
    let mut ctx_hover_violations = 0u64;
    if popup_items.is_empty() {
        ctx_hover_violations += 1;
    }
    for item in popup_items.into_iter().take(2) {
        let r = harness.rect_of(item);
        harness.headless.inject_input(
            harness.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(
                    px(r.origin.x.value() + r.size.width.value() * 0.5),
                    px(r.origin.y.value() + r.size.height.value() * 0.5),
                ),
                modifiers: Modifiers::empty(),
            },
        );
        let out = harness.pump_frame(16.6);
        if out.did_layout {
            ctx_hover_violations += 1;
        }
        let veil_op = harness
            .window()
            .node_motion(hover_veil_node)
            .opacity
            .unwrap_or(0.0);
        let edge_op = harness
            .window()
            .node_motion(hover_edge_node)
            .opacity
            .unwrap_or(0.0);
        if veil_op < 0.99 || edge_op < 0.99 {
            ctx_hover_violations += 1;
        }
    }
    harness.key_tap(KeyCode::Escape, Modifiers::empty());
    harness.pump_frames(2, 16.6);
    invariants.push(Invariant {
        name: "watch_list_context_menu_hover_retained",
        actual: ctx_hover_violations,
        limit: 0,
        passed: ctx_hover_violations == 0,
    });

    let active_tab_now = harness
        .manager
        .stage()
        .pane_widget_ref::<WatchListWidget>(&pane_id)
        .expect("wl")
        .active_list_index();
    if active_tab_now != 0 {
        let t0 = {
            let wl = harness
                .manager
                .stage()
                .pane_widget_ref::<WatchListWidget>(&pane_id)
                .expect("wl");
            wl.tab_node(0).expect("tab 0")
        };
        harness.click_node(t0);
        harness.pump_until_idle(60);
    }
    harness.hover(4.0, 4.0);
    harness.pump_until_idle(60);

    let (cur_slot, row0_rect) = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&pane_id)
            .expect("wl");
        (
            harness.rect_of(wl.table_slot_node()),
            harness.rect_of(wl.row_node(0).expect("row 0")),
        )
    };
    let click_pt = LogicalPoint::new(
        px(cur_slot.origin.x.value() + 140.0),
        px(row0_rect.origin.y.value() + row0_rect.size.height.value() * 0.5),
    );
    harness.click(click_pt.x.value(), click_pt.y.value());
    harness.pump_until_idle(60);

    let nodes_before_click = harness.dom_nodes().len();
    let rebuilds_before_click = harness.headless.batch_rebuilds(harness.win);
    let mut click_redraw_violations = u64::from(harness.window().focused_node().is_some());
    let row_click_us = measure_median_us(3, 21, || {
        harness.headless.inject_input(
            harness.win,
            InputKind::PointerDown {
                position: click_pt,
                button: PointerButton::Primary,
                modifiers: Modifiers::empty(),
            },
        );
        harness.headless.inject_input(
            harness.win,
            InputKind::PointerUp {
                position: click_pt,
                button: PointerButton::Primary,
                modifiers: Modifiers::empty(),
            },
        );
        let out = harness.pump_frame(16.6);
        if out.did_layout || out.did_paint || !out.idle {
            click_redraw_violations += 1;
        }
        if harness.dom_nodes().len() != nodes_before_click {
            click_redraw_violations += 1;
        }
    });
    let click_rebuilds = harness
        .headless
        .batch_rebuilds(harness.win)
        .saturating_sub(rebuilds_before_click);
    click_redraw_violations += click_rebuilds;
    invariants.push(Invariant {
        name: "watch_list_row_click_zero_redraw",
        actual: click_redraw_violations,
        limit: 0,
        passed: click_redraw_violations == 0,
    });
    metrics.push(Metric {
        name: "watch_list_row_click_frame_us",
        median_us: row_click_us,
        max_us_redline: 500.0,
    });

    let mut selection_violations = 0u64;
    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&pane_id)
            .expect("wl");
        let expected_backdrop = 3 + wl.mounted_row_slots();
        if harness.window().children(wl.backdrop_layer_node()).len() != expected_backdrop {
            selection_violations += 1;
        }
    }
    for node in harness.dom_nodes() {
        if node.a11y_role == Some(accesskit::Role::Row) && node.a11y_selected.is_some() {
            selection_violations += 1;
        }
    }
    invariants.push(Invariant {
        name: "watch_list_no_selection_overlay_nodes",
        actual: selection_violations,
        limit: 0,
        passed: selection_violations == 0,
    });

    let mut drag_handle_violations = 0u64;
    let check_drag_icon = |h: &WidgetTestHarness, pid: &PaneId| -> u64 {
        let theme = h.host.current_theme(h.headless.reactive());
        let wl = h
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(pid)
            .expect("wl");
        let mut errs = 0u64;
        match h.window().image_content(wl.hover_drag_icon_node()) {
            Some(img) => {
                if img.resource_id != IconName::DotsSixVertical.resource_id() {
                    errs += 1;
                }
                if img.tint != theme.palette.text_primary {
                    errs += 1;
                }
            }
            None => errs += 1,
        }
        errs
    };
    {
        let drag_handle = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&pane_id)
            .expect("wl")
            .hover_drag_handle_node();
        if harness
            .window()
            .visual_style(drag_handle)
            .map_or(0.0, |v| v.opacity)
            < 0.99
        {
            drag_handle_violations += 1;
        }
    }
    drag_handle_violations += check_drag_icon(&harness, &pane_id);
    harness.set_market_scheme(MarketColorScheme::Asia);
    harness.set_density(Density::Compact);
    harness.set_language(Locale::ZhCn);
    harness.pump_frames(2, 16.6);
    drag_handle_violations += check_drag_icon(&harness, &pane_id);
    harness.set_market_scheme(MarketColorScheme::International);
    harness.set_density(Density::Balanced);
    harness.set_language(Locale::En);
    harness.hover(4.0, 4.0);
    harness.pump_until_idle(60);
    drag_handle_violations += check_drag_icon(&harness, &pane_id);
    {
        let drag_handle = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&pane_id)
            .expect("wl")
            .hover_drag_handle_node();
        if harness
            .window()
            .visual_style(drag_handle)
            .map_or(0.0, |v| v.opacity)
            > 0.01
        {
            drag_handle_violations += 1;
        }
    }
    invariants.push(Invariant {
        name: "watch_list_drag_handle_text_primary",
        actual: drag_handle_violations,
        limit: 0,
        passed: drag_handle_violations == 0,
    });

    let nodes_before_keys = harness.dom_nodes().len();
    let (count_before_keys, polarity_before_keys) = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&pane_id)
            .expect("wl");
        (wl.projected_keys().len(), wl.polarity())
    };
    let mut shortcut_violations = 0u64;
    for node in harness.dom_nodes() {
        if matches!(
            node.a11y_role,
            Some(accesskit::Role::ComboBox | accesskit::Role::TextInput)
        ) {
            shortcut_violations += 1;
        }
    }
    for (code, mods) in [
        (KeyCode::ArrowDown, Modifiers::empty()),
        (KeyCode::ArrowUp, Modifiers::empty()),
        (KeyCode::Delete, Modifiers::empty()),
        (KeyCode::Backspace, Modifiers::empty()),
        (KeyCode::KeyF, Modifiers::CTRL),
        (KeyCode::Slash, Modifiers::empty()),
        (KeyCode::Escape, Modifiers::empty()),
    ] {
        harness.key_tap(code, mods);
        let out = harness.pump_frame(16.6);
        if out.did_layout || out.did_paint || harness.dom_nodes().len() != nodes_before_keys {
            shortcut_violations += 1;
        }
        if harness.window().focused_node().is_some() {
            shortcut_violations += 1;
        }
    }
    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&pane_id)
            .expect("wl");
        if wl.projected_keys().len() != count_before_keys || wl.polarity() != polarity_before_keys {
            shortcut_violations += 1;
        }
    }
    invariants.push(Invariant {
        name: "watch_list_no_custom_keyboard_shortcuts",
        actual: shortcut_violations,
        limit: 0,
        passed: shortcut_violations == 0,
    });

    let nodes_before_rename = harness.window().live_node_count();
    let tab0_rect_now = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&pane_id)
            .expect("wl");
        harness.rect_of(wl.tab_node(0).expect("tab 0"))
    };
    let tab0_center = LogicalPoint::new(
        px(tab0_rect_now.origin.x.value() + tab0_rect_now.size.width.value() * 0.5),
        px(tab0_rect_now.origin.y.value() + tab0_rect_now.size.height.value() * 0.5),
    );
    harness.headless.inject_input(
        harness.win,
        InputKind::PointerDown {
            position: tab0_center,
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
        },
    );
    harness.headless.inject_input(
        harness.win,
        InputKind::PointerUp {
            position: tab0_center,
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
        },
    );
    harness.pump_frames(2, 16.6);
    harness.click_a11y(accesskit::Role::MenuItem, "Rename list");
    harness.pump_frames(2, 16.6);
    let mut rename_violations = 0u64;
    let cancel_btn_opt = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&pane_id)
            .expect("wl");
        if !wl.is_renaming() {
            rename_violations += 1;
        }
        wl.rename_cancel_btn_node()
    };
    if let Some(cancel_btn) = cancel_btn_opt {
        harness.click_node(cancel_btn);
        harness.pump_until_idle(60);
    } else {
        rename_violations += 1;
    }
    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&pane_id)
            .expect("wl");
        if wl.is_renaming() || wl.rename_cancel_btn_node().is_some() {
            rename_violations += 1;
        }
    }
    let rename_node_leak = harness
        .window()
        .live_node_count()
        .abs_diff(nodes_before_rename) as u64;
    rename_violations += rename_node_leak;
    invariants.push(Invariant {
        name: "watch_list_rename_cancel_zero_node_leak",
        actual: rename_violations,
        limit: 0,
        passed: rename_violations == 0,
    });

    harness.hover(4.0, 4.0);
    harness.pump_until_idle(60);
    let (all_rect, up_rect, down_rect) = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&pane_id)
            .expect("wl");
        (
            harness.rect_of(wl.polarity_btn_node(FilterPolarity::All)),
            harness.rect_of(wl.polarity_btn_node(FilterPolarity::UpOnly)),
            harness.rect_of(wl.polarity_btn_node(FilterPolarity::DownOnly)),
        )
    };
    let pol_rects = [all_rect, up_rect, down_rect];
    let nodes_before_pol = harness.dom_nodes().len();
    let mut pol_churn = 0u64;
    let mut pol_layouts = 0u64;
    let mut pol_idx = 0usize;
    let polarity_switch_us = measure_median_us(3, 18, || {
        pol_idx = (pol_idx + 1) % 3;
        let r = pol_rects[pol_idx];
        let pt = LogicalPoint::new(
            px(r.origin.x.value() + r.size.width.value() * 0.5),
            px(r.origin.y.value() + r.size.height.value() * 0.5),
        );
        harness.headless.inject_input(
            harness.win,
            InputKind::PointerDown {
                position: pt,
                button: PointerButton::Primary,
                modifiers: Modifiers::empty(),
            },
        );
        harness.headless.inject_input(
            harness.win,
            InputKind::PointerUp {
                position: pt,
                button: PointerButton::Primary,
                modifiers: Modifiers::empty(),
            },
        );
        let out = harness.pump_frame(16.6);
        if out.did_layout {
            pol_layouts += 1;
        }
        pol_churn = pol_churn.max(harness.dom_nodes().len().abs_diff(nodes_before_pol) as u64);
    });
    invariants.push(Invariant {
        name: "watch_list_polarity_switch_zero_node_churn",
        actual: pol_churn,
        limit: 0,
        passed: pol_churn == 0,
    });
    invariants.push(Invariant {
        name: "watch_list_polarity_switch_zero_layout",
        actual: pol_layouts,
        limit: 0,
        passed: pol_layouts == 0,
    });
    metrics.push(Metric {
        name: "watch_list_polarity_switch_frame_us",
        median_us: polarity_switch_us,
        max_us_redline: 2_500.0,
    });

    let noop_pt = LogicalPoint::new(
        px(all_rect.origin.x.value() + all_rect.size.width.value() * 0.5),
        px(all_rect.origin.y.value() + all_rect.size.height.value() * 0.5),
    );
    harness.click(noop_pt.x.value(), noop_pt.y.value());
    harness.pump_until_idle(60);
    let nodes_before_noop = harness.dom_nodes().len();
    let rebuilds_before_noop = harness.headless.batch_rebuilds(harness.win);
    let proj_before_noop = harness
        .manager
        .stage()
        .pane_widget_ref::<WatchListWidget>(&pane_id)
        .expect("wl")
        .projection_rebuilds();
    let mut noop_violations = 0u64;
    for _ in 0..5 {
        harness.headless.inject_input(
            harness.win,
            InputKind::PointerDown {
                position: noop_pt,
                button: PointerButton::Primary,
                modifiers: Modifiers::empty(),
            },
        );
        harness.headless.inject_input(
            harness.win,
            InputKind::PointerUp {
                position: noop_pt,
                button: PointerButton::Primary,
                modifiers: Modifiers::empty(),
            },
        );
        let out = harness.pump_frame(16.6);
        if out.did_layout || out.did_paint {
            noop_violations += 1;
        }
        if harness.dom_nodes().len() != nodes_before_noop {
            noop_violations += 1;
        }
    }
    let proj_after_noop = harness
        .manager
        .stage()
        .pane_widget_ref::<WatchListWidget>(&pane_id)
        .expect("wl")
        .projection_rebuilds();
    noop_violations += proj_after_noop.saturating_sub(proj_before_noop);
    noop_violations += harness
        .headless
        .batch_rebuilds(harness.win)
        .saturating_sub(rebuilds_before_noop);
    invariants.push(Invariant {
        name: "watch_list_polarity_noop_click_zero_reproject_and_paint",
        actual: noop_violations,
        limit: 0,
        passed: noop_violations == 0,
    });

    harness.hover(4.0, 4.0);
    harness.pump_until_idle(60);
    let nodes_before_toolbar_matrix = harness.window().live_node_count();
    let mut toolbar_violations = 0u64;
    for width in [320.0_f32, 640.0, 960.0] {
        harness.headless.resize_window(
            harness.win,
            LogicalSize::new(px(width), px(720.0)),
            ScaleFactor::ONE,
        );
        for density in [Density::Compact, Density::Balanced, Density::Comfortable] {
            harness.set_density(density);
            for locale in [Locale::En, Locale::ZhCn] {
                harness.set_language(locale);
                harness.pump_frames(3, 16.6);
                let (bar_node, seg_node, add_node, bar_r, seg_r, add_r) = {
                    let wl = harness
                        .manager
                        .stage()
                        .pane_widget_ref::<WatchListWidget>(&pane_id)
                        .expect("wl");
                    let bar_node = wl.toolbar_node();
                    let seg_node = wl.polarity_control_node();
                    let add_node = wl.add_instrument_btn_node();
                    (
                        bar_node,
                        seg_node,
                        add_node,
                        harness.rect_of(bar_node),
                        harness.rect_of(seg_node),
                        harness.rect_of(add_node),
                    )
                };
                let expected_toolbar_label = match locale {
                    Locale::En => "Toolbar",
                    Locale::ZhCn => "工具栏",
                };
                if harness.window().a11y_role(bar_node) != Some(accesskit::Role::Toolbar)
                    || harness.window().a11y_label(bar_node) != Some(expected_toolbar_label)
                {
                    toolbar_violations += 1;
                }
                if harness.window().children(bar_node) != vec![seg_node, add_node] {
                    toolbar_violations += 1;
                }
                if harness.window().a11y_role(seg_node) != Some(accesskit::Role::RadioGroup)
                    || harness.window().children(seg_node).len() != 3
                {
                    toolbar_violations += 1;
                }
                if harness.window().a11y_role(add_node) != Some(accesskit::Role::Button) {
                    toolbar_violations += 1;
                }
                for node in harness.dom_nodes() {
                    if matches!(
                        node.a11y_role,
                        Some(accesskit::Role::ComboBox | accesskit::Role::TextInput)
                    ) {
                        toolbar_violations += 1;
                    }
                }
                let bar_left = bar_r.origin.x.value();
                let bar_right = bar_left + bar_r.size.width.value();
                let seg_right = seg_r.origin.x.value() + seg_r.size.width.value();
                let add_right = add_r.origin.x.value() + add_r.size.width.value();
                if (seg_r.origin.x.value() - (bar_left + 6.0)).abs() > 1.0 {
                    toolbar_violations += 1;
                }
                if (bar_right - 6.0 - add_right).abs() > 1.0 {
                    toolbar_violations += 1;
                }
                if seg_right > add_r.origin.x.value() + 0.5 {
                    toolbar_violations += 1;
                }
                if seg_r.origin.y.value() < bar_r.origin.y.value() - 0.5
                    || seg_r.origin.y.value() + seg_r.size.height.value()
                        > bar_r.origin.y.value() + bar_r.size.height.value() + 0.5
                {
                    toolbar_violations += 1;
                }
                if add_r.origin.y.value() < bar_r.origin.y.value() - 0.5
                    || add_r.origin.y.value() + add_r.size.height.value()
                        > bar_r.origin.y.value() + bar_r.size.height.value() + 0.5
                {
                    toolbar_violations += 1;
                }
                if seg_r.size.width.value() <= 40.0
                    || seg_r.size.height.value() < 20.0
                    || add_r.size.width.value() < 18.0
                    || add_r.size.height.value() < 18.0
                {
                    toolbar_violations += 1;
                }
            }
        }
    }
    harness.headless.resize_window(
        harness.win,
        LogicalSize::new(px(1120.0), px(720.0)),
        ScaleFactor::ONE,
    );
    harness.set_density(Density::Balanced);
    harness.set_language(Locale::En);
    harness.pump_frames(3, 16.6);
    toolbar_violations += harness
        .window()
        .live_node_count()
        .abs_diff(nodes_before_toolbar_matrix) as u64;
    invariants.push(Invariant {
        name: "watch_list_toolbar_layout_aligned_zero_leak",
        actual: toolbar_violations,
        limit: 0,
        passed: toolbar_violations == 0,
    });

    harness.pump_until_idle(60);
    let nodes_before_wl_reorder = harness.window().live_node_count();
    let mut wl_reorder_churn = 0u64;
    for _ in 0..10 {
        let (r0, r1) = {
            let wl = harness
                .manager
                .stage()
                .pane_widget_ref::<WatchListWidget>(&pane_id)
                .expect("wl");
            (
                harness.rect_of(wl.tab_node(0).expect("t0")),
                harness.rect_of(wl.tab_node(1).expect("t1")),
            )
        };
        let drag_start = LogicalPoint::new(px(r0.origin.x.value() + 10.0), r0.center().y);
        let drag_end = LogicalPoint::new(
            px(r1.origin.x.value() + r1.size.width.value() - 2.0),
            r0.center().y,
        );
        harness.headless.inject_input(
            harness.win,
            InputKind::PointerDown {
                position: drag_start,
                button: PointerButton::Primary,
                modifiers: Modifiers::empty(),
            },
        );
        harness.headless.inject_input(
            harness.win,
            InputKind::PointerMove {
                position: drag_end,
                modifiers: Modifiers::empty(),
            },
        );
        harness.headless.inject_input(
            harness.win,
            InputKind::PointerUp {
                position: drag_end,
                button: PointerButton::Primary,
                modifiers: Modifiers::empty(),
            },
        );
        harness.pump_frames(2, 16.6);
        wl_reorder_churn = wl_reorder_churn.max(
            harness
                .window()
                .live_node_count()
                .abs_diff(nodes_before_wl_reorder) as u64,
        );
    }
    invariants.push(Invariant {
        name: "watch_list_tab_reorder_zero_node_churn",
        actual: wl_reorder_churn,
        limit: 0,
        passed: wl_reorder_churn == 0,
    });

    harness.pump_until_idle(60);
    let pane_b = {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("win");
        harness
            .manager
            .detach_and_split(
                &pane_id,
                "top",
                &pane_id,
                widget::pane::tree::DockZone::Right,
                &mut StageEnv::new(window, reactive, &harness.registry, &harness.host),
            )
            .expect("split top")
    };
    harness.pump_until_idle(60);
    let nodes_before_single_merge = harness.window().live_node_count();
    let pane_a_center = harness
        .rect_of(harness.manager.stage().pane_container(&pane_id).expect("a"))
        .center();
    let mut single_merge_leak = 0u64;
    let mut after_empty_nodes = 0usize;
    for round in 0..3 {
        let ok = {
            let (window, reactive) = harness
                .headless
                .window_and_reactive_mut(harness.win)
                .expect("win");
            harness.manager.detach_and_merge(
                &pane_b,
                "top",
                &pane_id,
                pane_a_center,
                &mut StageEnv::new(window, reactive, &harness.registry, &harness.host),
            )
        };
        harness.pump_until_idle(40);
        if !ok
            || harness
                .manager
                .stage()
                .pane_widget_ref::<WatchListWidget>(&pane_b)
                .is_some()
        {
            single_merge_leak += 1;
        }
        let cur_empty = harness.window().live_node_count();
        if round == 0 {
            after_empty_nodes = cur_empty;
        } else if cur_empty != after_empty_nodes {
            single_merge_leak += cur_empty.abs_diff(after_empty_nodes) as u64;
        }
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("win");
        let mut temp_warm = WorkspaceWarmCache::default();
        let top_cfg = WatchListConfig {
            lists: vec![WatchListGroupConfig {
                id: SmolStr::new_static("top"),
                name: SmolStr::new_static("Top 30"),
                entries: keys[..30].to_vec(),
                pinned: vec![keys[0].clone()],
                sort: Some(WatchListSort::new(
                    WatchListSortColumn::ChangePercent,
                    SortDirection::Desc,
                )),
            }],
            active_list_id: SmolStr::new_static("top"),
        };
        let main_only_cfg = WatchListConfig {
            lists: vec![WatchListGroupConfig {
                id: SmolStr::new_static("main"),
                name: SmolStr::new_static("All 100"),
                entries: keys.clone(),
                pinned: vec![keys[0].clone(), keys[1].clone()],
                sort: None,
            }],
            active_list_id: SmolStr::new_static("main"),
        };
        let _ = harness.manager.stage_mut().set_pane_content(
            &pane_id,
            PaneContentSpec::Widget {
                widget_id: SmolStr::new_static("kytrix.watch_list"),
                config: Some(VersionedWidgetConfig::encode(&main_only_cfg).expect("main")),
            },
            &mut StageEnv::new(window, reactive, &harness.registry, &harness.host),
            &mut temp_warm,
        );
        let _ = harness.manager.stage_mut().set_pane_content(
            &pane_b,
            PaneContentSpec::Widget {
                widget_id: SmolStr::new_static("kytrix.watch_list"),
                config: Some(VersionedWidgetConfig::encode(&top_cfg).expect("top")),
            },
            &mut StageEnv::new(window, reactive, &harness.registry, &harness.host),
            &mut temp_warm,
        );
        harness.pump_until_idle(40);
    }
    single_merge_leak += harness
        .window()
        .live_node_count()
        .abs_diff(nodes_before_single_merge) as u64;
    invariants.push(Invariant {
        name: "watch_list_single_tab_merge_to_empty_zero_leak",
        actual: single_merge_leak,
        limit: 0,
        passed: single_merge_leak == 0,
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
