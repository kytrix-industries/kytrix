use std::{
    hint::black_box,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use ahash::AHashMap;
use data_core::{
    BoxFuture, DataStream, Decimal, StreamProducer, UnixMillis, data_stream_channel, parse_decimal,
};
use market_model::{
    Adjustment, BINANCE_USD_M_PERP, Candle, CandleQuery, CapabilityId, CapabilitySet,
    CatalogReader, CatalogSnapshot, ForceOrder, Instrument, ListingInfo, ListingKey, ListingStatus,
    LongShortRatioPoint, MarketDataSource, MarketError, MarketTrade, OKX_SWAP, OpenInterestPoint,
    OrderBookSnapshot, OrderBookUpdate, PositionSide, PredictionEventDetail, PredictionEventRef,
    PredictionEventsPage, PredictionEventsQuery, PredictionLegRef, PredictionOrderBook,
    PredictionOrderBookUpdate, PredictionRange, PredictionSeries, QuantityKind, ScopeDescriptor,
    StatsQuery, TakerVolumePoint, Ticker, TimeFrame, VenueId, VenueRoute,
    test_support::FakeMarketHub,
};
use smol_str::{SmolStr, format_smolstr};
use ui::{
    event::{InputKind, KeyCode, Modifiers, PointerButton, ScrollDelta, ScrollPhase},
    headless::HeadlessBackend,
    math::{LogicalPoint, LogicalSize, px},
};
use widget::{prelude::*, test_support::WidgetTestHarness};
use widget_liquidations::{
    LiquidationsConfig, LiquidationsDisplayMode, LiquidationsEngine, LiquidationsWidget,
    MAX_RAW_ORDERS, MinNotionalFilter, StatsTimeWindow, StreamLane, SymbolPickerModel,
    SymbolPickerSide,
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

fn make_catalog_pair() -> (
    VenueRoute,
    VenueRoute,
    Vec<ListingInfo>,
    Vec<ListingKey>,
    Vec<ListingKey>,
) {
    let caps = CapabilitySet::EMPTY.with(CapabilityId::ForceOrder);
    let bin_route = VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP);
    let okx_route = VenueRoute::new_static(VenueId::Okx, OKX_SWAP);
    let coins = [
        "BTC", "ETH", "SOL", "DOGE", "XRP", "BNB", "ADA", "AVAX", "LINK", "SUI",
    ];
    let mut infos = Vec::with_capacity(coins.len() * 2);
    let mut bin_keys = Vec::with_capacity(coins.len());
    let mut okx_keys = Vec::with_capacity(coins.len());
    for coin in coins {
        let bin_sym = format_smolstr!("{coin}USDT");
        let bin_inst = Instrument::Perpetual {
            base: SmolStr::new(coin),
            quote: SmolStr::new_static("USDT"),
            settle: SmolStr::new_static("USDT"),
        };
        let bin_key = bin_inst.listing_key(bin_route.clone());
        infos.push(ListingInfo {
            key: bin_key.clone(),
            instrument: bin_inst,
            status: ListingStatus::Trading,
            description: None,
            native_symbol: bin_sym,
            price_tick: dec("0.01"),
            qty_step: dec("0.001"),
            contract_size: None,
            quantity_kind: QuantityKind::BaseUnits,
            capabilities: caps,
        });
        bin_keys.push(bin_key);

        let okx_sym = format_smolstr!("{coin}-USDT-SWAP");
        let okx_inst = Instrument::Perpetual {
            base: SmolStr::new(coin),
            quote: SmolStr::new_static("USDT"),
            settle: SmolStr::new_static("USDT"),
        };
        let okx_key = okx_inst.listing_key(okx_route.clone());
        infos.push(ListingInfo {
            key: okx_key.clone(),
            instrument: okx_inst,
            status: ListingStatus::Trading,
            description: None,
            native_symbol: okx_sym,
            price_tick: dec("0.01"),
            qty_step: dec("1"),
            contract_size: Some(dec("0.01")),
            quantity_kind: QuantityKind::Contracts,
            capabilities: caps,
        });
        okx_keys.push(okx_key);
    }
    (bin_route, okx_route, infos, bin_keys, okx_keys)
}

fn make_2k_catalog_pair() -> (
    VenueRoute,
    VenueRoute,
    Vec<ListingInfo>,
    Vec<ListingKey>,
    Vec<ListingKey>,
) {
    let caps = CapabilitySet::EMPTY.with(CapabilityId::ForceOrder);
    let bin_route = VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP);
    let okx_route = VenueRoute::new_static(VenueId::Okx, OKX_SWAP);
    let mut infos = Vec::with_capacity(2_100);
    let mut bin_keys = Vec::with_capacity(1_100);
    let mut okx_keys = Vec::with_capacity(1_000);
    for i in 0..1_100usize {
        let base = format_smolstr!("COIN{i:04}");
        let quote = if i % 4 == 0 { "USDC" } else { "USDT" };
        let bin_inst = Instrument::Perpetual {
            base: base.clone(),
            quote: SmolStr::new(quote),
            settle: SmolStr::new(quote),
        };
        let bin_key = bin_inst.listing_key(bin_route.clone());
        infos.push(ListingInfo {
            key: bin_key.clone(),
            instrument: bin_inst,
            status: ListingStatus::Trading,
            description: None,
            native_symbol: format_smolstr!("{base}{quote}"),
            price_tick: dec("0.01"),
            qty_step: dec("0.001"),
            contract_size: None,
            quantity_kind: QuantityKind::BaseUnits,
            capabilities: caps,
        });
        bin_keys.push(bin_key);
    }
    for i in 0..1_000usize {
        let base = format_smolstr!("OKX{i:04}");
        let okx_inst = Instrument::Perpetual {
            base: base.clone(),
            quote: SmolStr::new_static("USDT"),
            settle: SmolStr::new_static("USDT"),
        };
        let okx_key = okx_inst.listing_key(okx_route.clone());
        infos.push(ListingInfo {
            key: okx_key.clone(),
            instrument: okx_inst,
            status: ListingStatus::Trading,
            description: None,
            native_symbol: format_smolstr!("{base}-USDT-SWAP"),
            price_tick: dec("0.01"),
            qty_step: dec("1"),
            contract_size: Some(dec("0.01")),
            quantity_kind: QuantityKind::Contracts,
            capabilities: caps,
        });
        okx_keys.push(okx_key);
    }
    (bin_route, okx_route, infos, bin_keys, okx_keys)
}

struct PerfLiquidationsHub {
    inner: FakeMarketHub,
    bin_route: VenueRoute,
    okx_route: VenueRoute,
    bin_keys: Vec<ListingKey>,
    okx_keys: Vec<ListingKey>,
    producers: Mutex<AHashMap<VenueRoute, StreamProducer<ForceOrder>>>,
}

impl PerfLiquidationsHub {
    fn from_pair(
        pair: (
            VenueRoute,
            VenueRoute,
            Vec<ListingInfo>,
            Vec<ListingKey>,
            Vec<ListingKey>,
        ),
    ) -> Self {
        let inner = FakeMarketHub::new();
        let (bin_route, okx_route, infos, bin_keys, okx_keys) = pair;
        let caps = CapabilitySet::EMPTY.with(CapabilityId::ForceOrder);
        inner.set_catalog(
            vec![
                ScopeDescriptor {
                    route: bin_route.clone(),
                    capabilities: caps,
                    has_catalog: true,
                },
                ScopeDescriptor {
                    route: okx_route.clone(),
                    capabilities: caps,
                    has_catalog: true,
                },
            ],
            infos,
        );
        Self {
            inner,
            bin_route,
            okx_route,
            bin_keys,
            okx_keys,
            producers: Mutex::new(AHashMap::with_capacity(2)),
        }
    }

    fn new() -> Self {
        Self::from_pair(make_catalog_pair())
    }

    fn new_2k() -> Self {
        Self::from_pair(make_2k_catalog_pair())
    }

    fn ready(&self) -> bool {
        let g = self.producers.lock().unwrap();
        g.contains_key(&self.bin_route) && g.contains_key(&self.okx_route)
    }

    fn push(&self, is_okx: bool, order: ForceOrder) {
        let route = if is_okx {
            &self.okx_route
        } else {
            &self.bin_route
        };
        if let Some(prod) = self.producers.lock().unwrap().get(route) {
            let _ = prod.try_push(order);
        }
    }
}

impl CatalogReader for PerfLiquidationsHub {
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

impl MarketDataSource for PerfLiquidationsHub {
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
        route: VenueRoute,
    ) -> BoxFuture<'_, Result<DataStream<ForceOrder>, MarketError>> {
        let (prod, stream) = data_stream_channel(1_024);
        self.producers.lock().unwrap().insert(route, prod);
        Box::pin(async move { Ok(stream) })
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

fn make_order(key: &ListingKey, seq: u64, ts_ms: i64, is_okx: bool) -> ForceOrder {
    let side = if seq.is_multiple_of(2) {
        PositionSide::Short
    } else {
        PositionSide::Long
    };
    let price = Decimal::new(6_500_000 + ((seq % 200) as i64) * 10, 2);
    let quantity = if is_okx {
        Decimal::from(10 + (seq % 400))
    } else {
        Decimal::new(100 + ((seq * 17) % 3_500) as i64, 3)
    };
    ForceOrder {
        listing: key.clone(),
        position_side: side,
        price,
        quantity,
        timestamp: ts(ts_ms),
    }
}

fn build_2k_sorted_symbols() -> Vec<SmolStr> {
    let mut syms = Vec::with_capacity(2_000);
    for i in 0..2_000usize {
        let quote = if i % 4 == 0 { "USDC" } else { "USDT" };
        syms.push(format_smolstr!("COIN{i:04}/{quote}:{quote}"));
    }
    syms.sort_unstable();
    syms
}

fn make_harness(
    hub: Arc<PerfLiquidationsHub>,
    config: LiquidationsConfig,
    size: (f32, f32),
) -> (WidgetTestHarness, PaneId) {
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<LiquidationsWidget>()
        .expect("register force_order");
    let pane_id = PaneId::generate();
    let pane = PaneSpec {
        id: pane_id.clone(),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new(LiquidationsWidget::DESCRIPTOR.id.as_str()),
            config: Some(VersionedWidgetConfig::encode(&config).unwrap()),
        },
        follow_group: None,
    };
    let ws_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("PerfLiquidations"),
            layout: WorkspaceLayout::Pane { pane },
        }],
        widget_defaults: Default::default(),
    };
    let hub_setup = Arc::clone(&hub);
    let harness = WidgetTestHarness::for_workspace(
        registry,
        doc,
        LogicalSize::new(px(size.0), px(size.1)),
        HeadlessBackend::Auto,
        move |_, services, _| {
            services.insert::<dyn CatalogReader>(Arc::clone(&hub_setup) as Arc<dyn CatalogReader>);
            services.insert::<dyn MarketDataSource>(
                Arc::clone(&hub_setup) as Arc<dyn MarketDataSource>,
            );
        },
    );
    (harness, pane_id)
}

#[test]
fn perf_gate_suite() {
    let mut invariants = Vec::new();
    let mut metrics = Vec::new();

    let hub = Arc::new(PerfLiquidationsHub::new());
    let snap = hub.snapshot();

    {
        let mut engine = LiquidationsEngine::new();
        let _ = engine.reconcile_catalog(&snap);
        let mut flash = Vec::with_capacity(64);
        let mut audio = Vec::with_capacity(64);
        let mut seed = Vec::with_capacity(MAX_RAW_ORDERS);
        for i in 0..MAX_RAW_ORDERS as u64 {
            let is_okx = i.is_multiple_of(2);
            let key = if is_okx {
                &hub.okx_keys[(i as usize) % hub.okx_keys.len()]
            } else {
                &hub.bin_keys[(i as usize) % hub.bin_keys.len()]
            };
            seed.push(make_order(
                key,
                i,
                1_700_000_000_000 + (i as i64) * 50,
                is_okx,
            ));
        }
        engine.ingest_live_batch(&seed, 0.0, &mut flash, &mut audio);

        let mut seq = MAX_RAW_ORDERS as u64 + 1;
        let mut cur_ts = 1_700_000_500_000_i64;
        let live_single_us = measure_median_batched_us(20, 201, || {
            seq += 1;
            cur_ts += 25;
            let is_okx = seq.is_multiple_of(2);
            let key = if is_okx {
                &hub.okx_keys[(seq as usize) % hub.okx_keys.len()]
            } else {
                &hub.bin_keys[(seq as usize) % hub.bin_keys.len()]
            };
            let order = make_order(key, seq, cur_ts, is_okx);
            let out = engine.ingest_live_batch(
                black_box(std::slice::from_ref(&order)),
                1.0,
                &mut flash,
                &mut audio,
            );
            black_box(out.changed);
        });
        metrics.push(Metric {
            name: "liquidations_engine_2k_live_single_us",
            median_us: live_single_us,
            max_us_redline: 15.0,
        });

        let filter_syms = [
            SmolStr::new_static("BTC/USDT:USDT"),
            SmolStr::new_static("ETH/USDT:USDT"),
            SmolStr::new_static("SOL/USDT:USDT"),
        ];
        let mut toggle = false;
        let filter_rebuild_us = measure_median_batched_us(10, 101, || {
            toggle = !toggle;
            if toggle {
                engine.apply_filters(
                    black_box(&[VenueId::Binance]),
                    black_box(&filter_syms),
                    black_box(MinNotionalFilter::N10K),
                );
            } else {
                engine.apply_filters(
                    black_box(&[]),
                    black_box(&[]),
                    black_box(MinNotionalFilter::All),
                );
            }
            black_box(engine.unified_rows().len());
        });
        metrics.push(Metric {
            name: "liquidations_engine_2k_filter_rebuild_us",
            median_us: filter_rebuild_us,
            max_us_redline: 150.0,
        });

        let mut stats_engine = LiquidationsEngine::new();
        let _ = stats_engine.reconcile_catalog(&snap);
        let mut bulk = Vec::with_capacity(10_000);
        for i in 0..10_000_u64 {
            let is_okx = i.is_multiple_of(2);
            let key = if is_okx {
                &hub.okx_keys[(i as usize) % hub.okx_keys.len()]
            } else {
                &hub.bin_keys[(i as usize) % hub.bin_keys.len()]
            };
            bulk.push(make_order(
                key,
                i,
                1_700_000_000_000 + (i as i64) * 300,
                is_okx,
            ));
        }
        stats_engine.ingest_live_batch(&bulk, 0.0, &mut flash, &mut audio);
        let stats_syms = [
            SmolStr::new_static("BTC/USDT:USDT"),
            SmolStr::new_static("SOL/USDT:USDT"),
        ];
        let mut st_toggle = false;
        let stats_recalc_us = measure_median_batched_us(5, 51, || {
            st_toggle = !st_toggle;
            if st_toggle {
                stats_engine.apply_filters(
                    black_box(&[VenueId::Okx]),
                    black_box(&stats_syms),
                    black_box(MinNotionalFilter::N1K),
                );
            } else {
                stats_engine.apply_filters(
                    black_box(&[]),
                    black_box(&[]),
                    black_box(MinNotionalFilter::All),
                );
            }
            black_box(
                stats_engine
                    .window_summary(StatsTimeWindow::Hour1)
                    .total_usd,
            );
        });
        metrics.push(Metric {
            name: "liquidations_engine_stats_window_recalc_10k_us",
            median_us: stats_recalc_us,
            max_us_redline: 200.0,
        });

        let syms_2k = build_2k_sorted_symbols();
        let mut picker_model = SymbolPickerModel::new(syms_2k, &[]);
        let queries = ["coin12", "coin 04 usdc", "99", ""];
        let mut q_idx = 0usize;
        let model_filter_us = measure_median_batched_us(10, 101, || {
            let q = queries[q_idx % queries.len()];
            q_idx += 1;
            let changed = picker_model.set_query(SymbolPickerSide::Available, black_box(q));
            black_box((
                changed,
                picker_model.visible_ids(SymbolPickerSide::Available).len(),
            ));
        });
        metrics.push(Metric {
            name: "liquidations_picker_model_2k_nucleo_filter_us",
            median_us: model_filter_us,
            max_us_redline: 1_500.0,
        });
    }

    let (mut harness, pane_id) = make_harness(
        Arc::clone(&hub),
        LiquidationsConfig::default(),
        (720.0, 760.0),
    );

    harness.pump_until(Duration::from_secs(3), |_| hub.ready());
    for i in 0..80_u64 {
        let is_okx = i.is_multiple_of(2);
        let key = if is_okx {
            &hub.okx_keys[(i as usize) % hub.okx_keys.len()]
        } else {
            &hub.bin_keys[(i as usize) % hub.bin_keys.len()]
        };
        hub.push(
            is_okx,
            make_order(key, i, 1_700_000_000_000 + (i as i64) * 50, is_okx),
        );
    }
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("BTC/USDT:USDT"))
    });
    harness.pump_until_idle(80);

    let last_stats = harness.window().last_render_stats();
    let backend_name = last_stats.backend_name;
    let draw_calls = last_stats.draw_calls as u64;
    invariants.push(Invariant {
        name: "liquidations_draw_calls_bounded",
        actual: draw_calls,
        limit: 33,
        passed: draw_calls > 0 && draw_calls <= 33,
    });

    let alignment_drift = {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<LiquidationsWidget>(&pane_id)
            .expect("force_order");
        let (_, hp, hq, hn, ht) = w.single_header_nodes();
        let (_, cp, cq, cn, ct) = w.lane_row_cells(StreamLane::Primary, 0).expect("row 0");
        let mut max_drift = 0.0_f32;
        for (hdr, cell) in [(hp, cp), (hq, cq), (hn, cn), (ht, ct)] {
            let hr = harness.rect_of(hdr);
            let cr = harness.rect_of(cell);
            let diff = ((hr.origin.x.value() + hr.size.width.value())
                - (cr.origin.x.value() + cr.size.width.value()))
            .abs();
            max_drift = max_drift.max(diff);
        }
        max_drift.ceil() as u64
    };
    invariants.push(Invariant {
        name: "liquidations_header_row_column_alignment_drift",
        actual: alignment_drift,
        limit: 1,
        passed: alignment_drift <= 1,
    });

    let mut non_idle = 0u64;
    for _ in 0..10 {
        let out = harness.pump_frame(16.6);
        if !out.idle {
            non_idle += 1;
        }
    }
    invariants.push(Invariant {
        name: "liquidations_idle_frames_zero_redraw",
        actual: non_idle,
        limit: 0,
        passed: non_idle == 0,
    });

    let baseline_nodes = harness.dom_nodes().len();
    let mut live_seq = 10_000_u64;
    let mut live_ts = 1_700_001_000_000_i64;
    let mut live_max_churn = 0u64;
    let mut live_layouts = 0u64;
    let live_batch_us = measure_median_us(3, 21, || {
        for _ in 0..4 {
            live_seq += 1;
            live_ts += 20;
            let is_okx = live_seq.is_multiple_of(2);
            let key = if is_okx {
                &hub.okx_keys[(live_seq as usize) % hub.okx_keys.len()]
            } else {
                &hub.bin_keys[(live_seq as usize) % hub.bin_keys.len()]
            };
            hub.push(is_okx, make_order(key, live_seq, live_ts, is_okx));
        }
        let out = harness.pump_frame(16.6);
        if out.did_layout {
            live_layouts += 1;
        }
        live_max_churn =
            live_max_churn.max(harness.dom_nodes().len().abs_diff(baseline_nodes) as u64);
    });
    invariants.push(Invariant {
        name: "liquidations_live_batch_zero_node_churn",
        actual: live_max_churn,
        limit: 0,
        passed: live_max_churn == 0,
    });
    invariants.push(Invariant {
        name: "liquidations_live_batch_zero_layout",
        actual: live_layouts,
        limit: 0,
        passed: live_layouts == 0,
    });
    metrics.push(Metric {
        name: "liquidations_live_batch_frame_us",
        median_us: live_batch_us,
        max_us_redline: 4_000.0,
    });

    live_ts += 50;
    hub.push(
        false,
        ForceOrder {
            listing: hub.bin_keys[0].clone(),
            position_side: PositionSide::Short,
            price: dec("68500.00"),
            quantity: dec("10.000"),
            timestamp: ts(live_ts),
        },
    );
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
        name: "liquidations_anim_motion_only_zero_paint",
        actual: anim_paint_or_layout + anim_rebuilds,
        limit: 0,
        passed: anim_paint_or_layout == 0 && anim_rebuilds == 0,
    });
    metrics.push(Metric {
        name: "liquidations_motion_only_anim_frame_us",
        median_us: anim_motion_us,
        max_us_redline: 2_000.0,
    });

    harness.pump_until_idle(80);

    let slot_rect = {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<LiquidationsWidget>(&pane_id)
            .expect("force_order");
        harness.rect_of(w.lane_slot_node(StreamLane::Primary))
    };

    let nodes_before_scroll = harness.dom_nodes().len();
    let mut scroll_max_churn = 0u64;
    let mut scroll_layouts = 0u64;
    for i in 0..8 {
        let dy = if i < 4 { 120.0 } else { -120.0 };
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
        scroll_max_churn =
            scroll_max_churn.max(harness.dom_nodes().len().abs_diff(nodes_before_scroll) as u64);
    }
    invariants.push(Invariant {
        name: "liquidations_scroll_zero_node_churn",
        actual: scroll_max_churn,
        limit: 0,
        passed: scroll_max_churn == 0,
    });
    invariants.push(Invariant {
        name: "liquidations_scroll_zero_layout",
        actual: scroll_layouts,
        limit: 0,
        passed: scroll_layouts == 0,
    });

    harness.pump_until_idle(60);

    let nodes_idle_before_hover = harness.dom_nodes().len();
    harness.hover(
        slot_rect.origin.x.value() + slot_rect.size.width.value() * 0.5,
        slot_rect.origin.y.value() + 10.0,
    );
    harness.pump_frame(16.6);
    let nodes_before_hover = harness.dom_nodes().len();
    let mut hover_max_churn = 0u64;
    let mut hover_layouts = 0u64;
    let mut step = 0usize;
    let hover_us = measure_median_us(3, 21, || {
        step += 1;
        let row_y = slot_rect.origin.y.value()
            + 8.0
            + ((step % 8) as f32 * 26.0).min((slot_rect.size.height.value() - 16.0).max(8.0));
        harness.headless.inject_input(
            harness.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(
                    px(slot_rect.origin.x.value() + slot_rect.size.width.value() * 0.5),
                    px(row_y),
                ),
                modifiers: Modifiers::empty(),
            },
        );
        let out = harness.pump_frame(16.6);
        if out.did_layout {
            hover_layouts += 1;
        }
        hover_max_churn =
            hover_max_churn.max(harness.dom_nodes().len().abs_diff(nodes_before_hover) as u64);
    });
    harness.hover(4.0, 4.0);
    harness.pump_until_idle(60);
    hover_max_churn += harness.dom_nodes().len().abs_diff(nodes_idle_before_hover) as u64;

    invariants.push(Invariant {
        name: "liquidations_hover_zero_node_churn",
        actual: hover_max_churn,
        limit: 0,
        passed: hover_max_churn == 0,
    });
    invariants.push(Invariant {
        name: "liquidations_hover_zero_layout",
        actual: hover_layouts,
        limit: 0,
        passed: hover_layouts == 0,
    });
    metrics.push(Metric {
        name: "liquidations_hover_sweep_frame_us",
        median_us: hover_us,
        max_us_redline: 2_500.0,
    });

    let filter_btn_rect = {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<LiquidationsWidget>(&pane_id)
            .expect("force_order");
        harness.rect_of(w.filter_btn_node())
    };
    harness.click(
        filter_btn_rect.origin.x.value() + filter_btn_rect.size.width.value() * 0.5,
        filter_btn_rect.origin.y.value() + filter_btn_rect.size.height.value() * 0.5,
    );
    harness.pump_until_idle(40);
    let venue_sel_rect = {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<LiquidationsWidget>(&pane_id)
            .expect("force_order");
        harness.rect_of(
            w.filter_popover_venue_select()
                .expect("venue select")
                .root(),
        )
    };
    harness.click(
        venue_sel_rect.origin.x.value() + venue_sel_rect.size.width.value() * 0.5,
        venue_sel_rect.origin.y.value() + venue_sel_rect.size.height.value() * 0.5,
    );
    harness.pump_until_idle(40);
    let okx_node = widget::test_support::find_node_by_a11y(
        harness.window(),
        accesskit::Role::ListBoxOption,
        "OKX",
    )
    .expect("OKX option");
    let okx_pt = LogicalPoint::new(
        px(okx_node.x + okx_node.width * 0.5),
        px(okx_node.y + okx_node.height * 0.5),
    );
    let nodes_with_popup = harness.dom_nodes().len();
    let mut filter_churn = 0u64;
    for _ in 0..6 {
        harness.headless.inject_input(
            harness.win,
            InputKind::PointerDown {
                position: okx_pt,
                button: PointerButton::Primary,
                modifiers: Modifiers::empty(),
            },
        );
        harness.headless.inject_input(
            harness.win,
            InputKind::PointerUp {
                position: okx_pt,
                button: PointerButton::Primary,
                modifiers: Modifiers::empty(),
            },
        );
        let _ = harness.pump_frame(16.6);
        filter_churn =
            filter_churn.max(harness.dom_nodes().len().abs_diff(nodes_with_popup) as u64);
    }
    harness.key_tap(KeyCode::Escape, Modifiers::empty());
    harness.pump_until_idle(80);
    harness.key_tap(KeyCode::Escape, Modifiers::empty());
    harness.pump_until_idle(80);
    invariants.push(Invariant {
        name: "liquidations_filter_switch_zero_node_churn",
        actual: filter_churn,
        limit: 0,
        passed: filter_churn == 0,
    });

    let split_btn_rect = {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<LiquidationsWidget>(&pane_id)
            .expect("force_order");
        harness.rect_of(w.mode_button_node(LiquidationsDisplayMode::Split))
    };
    harness.click(
        split_btn_rect.origin.x.value() + split_btn_rect.size.width.value() * 0.5,
        split_btn_rect.origin.y.value() + split_btn_rect.size.height.value() * 0.5,
    );
    harness.pump_until_idle(60);

    let split_baseline_nodes = harness.dom_nodes().len();
    let mut split_live_layouts = 0u64;
    let mut split_live_churn = 0u64;
    for _ in 0..12 {
        live_ts += 20;
        hub.push(
            false,
            ForceOrder {
                listing: hub.bin_keys[0].clone(),
                position_side: PositionSide::Short,
                price: dec("68300.10"),
                quantity: dec("1.200"),
                timestamp: ts(live_ts),
            },
        );
        live_ts += 5;
        hub.push(
            true,
            ForceOrder {
                listing: hub.okx_keys[1].clone(),
                position_side: PositionSide::Long,
                price: dec("3200.50"),
                quantity: dec("120"),
                timestamp: ts(live_ts),
            },
        );
        let out = harness.pump_frame(16.6);
        if out.did_layout {
            split_live_layouts += 1;
        }
        split_live_churn =
            split_live_churn.max(harness.dom_nodes().len().abs_diff(split_baseline_nodes) as u64);
    }
    invariants.push(Invariant {
        name: "liquidations_split_live_zero_layout",
        actual: split_live_layouts + split_live_churn,
        limit: 0,
        passed: split_live_layouts == 0 && split_live_churn == 0,
    });

    let unified_btn_rect = {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<LiquidationsWidget>(&pane_id)
            .expect("force_order");
        harness.rect_of(w.mode_button_node(LiquidationsDisplayMode::Unified))
    };
    harness.click(
        unified_btn_rect.origin.x.value() + unified_btn_rect.size.width.value() * 0.5,
        unified_btn_rect.origin.y.value() + unified_btn_rect.size.height.value() * 0.5,
    );
    harness.pump_until_idle(60);

    let click_slot_rect = {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<LiquidationsWidget>(&pane_id)
            .expect("force_order");
        harness.rect_of(w.lane_slot_node(StreamLane::Primary))
    };
    let click_pt = LogicalPoint::new(
        px(click_slot_rect.origin.x.value() + click_slot_rect.size.width.value() * 0.5),
        px(click_slot_rect.origin.y.value() + 14.0),
    );
    let _ = harness
        .headless
        .window_mut(harness.win)
        .unwrap()
        .blur_focus();
    harness.hover(click_pt.x.value(), click_pt.y.value());
    harness.pump_until_idle(40);
    let nodes_before_left_click = harness.dom_nodes().len();
    let mut left_click_layouts = 0u64;
    let mut left_click_churn = 0u64;
    let mut left_click_paints = 0u64;
    let mut left_click_non_idle = 0u64;
    for _ in 0..6 {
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
        if out.did_layout {
            left_click_layouts += 1;
        }
        if out.did_paint {
            left_click_paints += 1;
        }
        if !out.idle {
            left_click_non_idle += 1;
        }
        left_click_churn = left_click_churn
            .max(harness.dom_nodes().len().abs_diff(nodes_before_left_click) as u64);
    }
    harness.hover(4.0, 4.0);
    harness.pump_until_idle(40);
    invariants.push(Invariant {
        name: "liquidations_left_click_noop_zero_layout_zero_churn",
        actual: left_click_layouts + left_click_paints + left_click_churn + left_click_non_idle,
        limit: 0,
        passed: left_click_layouts == 0
            && left_click_paints == 0
            && left_click_churn == 0
            && left_click_non_idle == 0,
    });

    let mode_pts = {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<LiquidationsWidget>(&pane_id)
            .expect("force_order");
        [
            LiquidationsDisplayMode::ShortsOnly,
            LiquidationsDisplayMode::LongsOnly,
            LiquidationsDisplayMode::Unified,
        ]
        .map(|m| {
            let r = harness.rect_of(w.mode_button_node(m));
            LogicalPoint::new(
                px(r.origin.x.value() + r.size.width.value() * 0.5),
                px(r.origin.y.value() + r.size.height.value() * 0.5),
            )
        })
    };
    let nodes_before_seg = harness.dom_nodes().len();
    let mut seg_layouts = 0u64;
    let mut seg_churn = 0u64;
    let mut seg_step = 0usize;
    let mode_switch_us = measure_median_us(2, 15, || {
        let pt = mode_pts[seg_step % mode_pts.len()];
        seg_step += 1;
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
            seg_layouts += 1;
        }
        seg_churn = seg_churn.max(harness.dom_nodes().len().abs_diff(nodes_before_seg) as u64);
    });
    harness.click(mode_pts[2].x.value(), mode_pts[2].y.value());
    harness.pump_until_idle(60);
    invariants.push(Invariant {
        name: "liquidations_mode_segmented_single_lane_switch_zero_layout",
        actual: seg_layouts + seg_churn,
        limit: 0,
        passed: seg_layouts == 0 && seg_churn == 0,
    });
    metrics.push(Metric {
        name: "liquidations_mode_segmented_switch_frame_us",
        median_us: mode_switch_us,
        max_us_redline: 2_500.0,
    });

    let audio_btn_rect = {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<LiquidationsWidget>(&pane_id)
            .expect("force_order");
        harness.rect_of(w.audio_btn_node())
    };
    harness.click(
        audio_btn_rect.origin.x.value() + audio_btn_rect.size.width.value() * 0.5,
        audio_btn_rect.origin.y.value() + audio_btn_rect.size.height.value() * 0.5,
    );
    harness.pump_until_idle(40);
    let sound_row = widget::test_support::find_node_by_text(harness.window(), "Sound off")
        .expect("sound toggle row");
    let sound_pt = LogicalPoint::new(
        px(sound_row.x + sound_row.width * 0.5),
        px(sound_row.y + sound_row.height * 0.5),
    );
    let nodes_with_audio_popup = harness.dom_nodes().len();
    let mut audio_layouts = 0u64;
    let mut audio_churn = 0u64;
    for _ in 0..6 {
        harness.headless.inject_input(
            harness.win,
            InputKind::PointerDown {
                position: sound_pt,
                button: PointerButton::Primary,
                modifiers: Modifiers::empty(),
            },
        );
        harness.headless.inject_input(
            harness.win,
            InputKind::PointerUp {
                position: sound_pt,
                button: PointerButton::Primary,
                modifiers: Modifiers::empty(),
            },
        );
        let out = harness.pump_frame(16.6);
        if out.did_layout {
            audio_layouts += 1;
        }
        audio_churn =
            audio_churn.max(harness.dom_nodes().len().abs_diff(nodes_with_audio_popup) as u64);
    }
    harness.key_tap(KeyCode::Escape, Modifiers::empty());
    harness.pump_until_idle(40);
    invariants.push(Invariant {
        name: "liquidations_audio_toggle_zero_layout_zero_churn",
        actual: audio_layouts + audio_churn,
        limit: 0,
        passed: audio_layouts == 0 && audio_churn == 0,
    });

    let nodes_before_win_select = harness.dom_nodes().len();
    let win_btn_rect = {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<LiquidationsWidget>(&pane_id)
            .expect("force_order");
        harness.rect_of(w.window_btn_node())
    };
    harness.click(
        win_btn_rect.origin.x.value() + win_btn_rect.size.width.value() * 0.5,
        win_btn_rect.origin.y.value() + win_btn_rect.size.height.value() * 0.5,
    );
    harness.pump_until_idle(60);
    harness.click_text("1h");
    harness.pump_until_idle(80);
    let win_select_leak = harness.dom_nodes().len().abs_diff(nodes_before_win_select) as u64;
    let mut win_select_idle_redraw = 0u64;
    for _ in 0..10 {
        if !harness.pump_frame(16.6).idle {
            win_select_idle_redraw += 1;
        }
    }
    invariants.push(Invariant {
        name: "liquidations_window_select_zero_leak_zero_idle_redraw",
        actual: win_select_leak + win_select_idle_redraw,
        limit: 0,
        passed: win_select_leak == 0 && win_select_idle_redraw == 0,
    });

    let nodes_before_narrow = harness.dom_nodes().len();
    harness.resize(320.0, 760.0);
    harness.pump_until_idle(60);
    let narrow_baseline = harness.dom_nodes().len();
    let mut narrow_layouts = 0u64;
    let mut narrow_churn = 0u64;
    for _ in 0..12 {
        live_ts += 20;
        hub.push(
            false,
            ForceOrder {
                listing: hub.bin_keys[0].clone(),
                position_side: PositionSide::Short,
                price: dec("68400.00"),
                quantity: dec("1.500"),
                timestamp: ts(live_ts),
            },
        );
        let out = harness.pump_frame(16.6);
        if out.did_layout {
            narrow_layouts += 1;
        }
        narrow_churn = narrow_churn.max(harness.dom_nodes().len().abs_diff(narrow_baseline) as u64);
    }
    harness.resize(720.0, 760.0);
    harness.pump_until_idle(60);
    let narrow_restore_leak = harness.dom_nodes().len().abs_diff(nodes_before_narrow) as u64;
    invariants.push(Invariant {
        name: "liquidations_narrow_320_live_zero_layout_zero_churn",
        actual: narrow_layouts + narrow_churn + narrow_restore_leak,
        limit: 0,
        passed: narrow_layouts == 0 && narrow_churn == 0 && narrow_restore_leak == 0,
    });

    let ctx_slot_rect = {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<LiquidationsWidget>(&pane_id)
            .expect("force_order");
        harness.rect_of(w.lane_slot_node(StreamLane::Primary))
    };
    let ctx_pt = LogicalPoint::new(
        px(ctx_slot_rect.origin.x.value() + ctx_slot_rect.size.width.value() * 0.5),
        px(ctx_slot_rect.origin.y.value() + 14.0),
    );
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
    harness.pump_until_idle(40);
    let ctx_nodes = harness.dom_nodes().len();
    let mut ctx_live_layouts = 0u64;
    let mut ctx_live_churn = 0u64;
    for _ in 0..8 {
        live_ts += 20;
        hub.push(
            true,
            ForceOrder {
                listing: hub.okx_keys[0].clone(),
                position_side: PositionSide::Long,
                price: dec("68350.00"),
                quantity: dec("100"),
                timestamp: ts(live_ts),
            },
        );
        let out = harness.pump_frame(16.6);
        if out.did_layout {
            ctx_live_layouts += 1;
        }
        ctx_live_churn = ctx_live_churn.max(harness.dom_nodes().len().abs_diff(ctx_nodes) as u64);
    }
    harness.key_tap(KeyCode::Escape, Modifiers::empty());
    harness.pump_until_idle(40);
    invariants.push(Invariant {
        name: "liquidations_context_menu_live_shift_zero_layout_zero_churn",
        actual: ctx_live_layouts + ctx_live_churn,
        limit: 0,
        passed: ctx_live_layouts == 0 && ctx_live_churn == 0,
    });

    let hub_2k = Arc::new(PerfLiquidationsHub::new_2k());
    let (mut harness_2k, pane_2k) = make_harness(
        Arc::clone(&hub_2k),
        LiquidationsConfig {
            selected_symbols: vec![
                SmolStr::new_static("COIN0001/USDT:USDT"),
                SmolStr::new_static("COIN0002/USDT:USDT"),
                SmolStr::new_static("COIN0003/USDT:USDT"),
            ],
            ..LiquidationsConfig::default()
        },
        (960.0, 680.0),
    );
    harness_2k.pump_until(Duration::from_secs(3), |_| hub_2k.ready());
    harness_2k.pump_until_idle(60);

    let filter_btn_2k = {
        let w = harness_2k
            .manager
            .stage()
            .pane_widget_ref::<LiquidationsWidget>(&pane_2k)
            .expect("liquidations_2k");
        w.filter_btn_node()
    };
    harness_2k.click_node(filter_btn_2k);
    harness_2k.pump_until_idle(40);
    let nodes_with_popover_2k = harness_2k.dom_nodes().len();
    let mut popover_ops_churn = 0u64;

    let venue_sel_2k = harness_2k
        .manager
        .stage()
        .pane_widget_ref::<LiquidationsWidget>(&pane_2k)
        .expect("liquidations_2k")
        .filter_popover_venue_select()
        .expect("venue select")
        .root();
    harness_2k.click_node(venue_sel_2k);
    harness_2k.pump_until_idle(40);
    harness_2k.click_a11y(accesskit::Role::ListBoxOption, "Binance");
    harness_2k.pump_until_idle(80);
    harness_2k.key_tap(KeyCode::Escape, Modifiers::empty());
    harness_2k.pump_until_idle(80);
    popover_ops_churn =
        popover_ops_churn.max(harness_2k.dom_nodes().len().abs_diff(nodes_with_popover_2k) as u64);

    let notional_sel_2k = harness_2k
        .manager
        .stage()
        .pane_widget_ref::<LiquidationsWidget>(&pane_2k)
        .expect("liquidations_2k")
        .filter_popover_notional_select()
        .expect("notional select")
        .root();
    harness_2k.click_node(notional_sel_2k);
    harness_2k.pump_until_idle(60);
    harness_2k.click_a11y(accesskit::Role::ListBoxOption, "≥$10K");
    harness_2k.pump_until_idle(80);
    popover_ops_churn =
        popover_ops_churn.max(harness_2k.dom_nodes().len().abs_diff(nodes_with_popover_2k) as u64);

    let chip_rm_0 = harness_2k
        .manager
        .stage()
        .pane_widget_ref::<LiquidationsWidget>(&pane_2k)
        .expect("liquidations_2k")
        .filter_popover_chip_remove_nodes()
        .expect("chip remove")[0];
    harness_2k.click_node(chip_rm_0);
    harness_2k.pump_until_idle(80);
    popover_ops_churn =
        popover_ops_churn.max(harness_2k.dom_nodes().len().abs_diff(nodes_with_popover_2k) as u64);

    let reset_btn_2k = harness_2k
        .manager
        .stage()
        .pane_widget_ref::<LiquidationsWidget>(&pane_2k)
        .expect("liquidations_2k")
        .filter_popover_reset_btn()
        .expect("reset btn");
    harness_2k.click_node(reset_btn_2k);
    harness_2k.pump_until_idle(80);
    popover_ops_churn =
        popover_ops_churn.max(harness_2k.dom_nodes().len().abs_diff(nodes_with_popover_2k) as u64);

    harness_2k.key_tap(KeyCode::Escape, Modifiers::empty());
    harness_2k.pump_until_idle(60);

    invariants.push(Invariant {
        name: "liquidations_filter_popover_ops_zero_node_churn",
        actual: popover_ops_churn,
        limit: 0,
        passed: popover_ops_churn == 0,
    });

    let baseline_before_picker = harness_2k.dom_nodes().len();
    let (open_warmup, open_iters) = if cfg!(debug_assertions) {
        (1, 3)
    } else {
        (2, 7)
    };
    let mut open_samples = Vec::with_capacity(open_iters);
    for round in 0..(open_warmup + open_iters) {
        harness_2k.click_node(filter_btn_2k);
        harness_2k.pump_until_idle(40);
        let sel_btn = harness_2k
            .manager
            .stage()
            .pane_widget_ref::<LiquidationsWidget>(&pane_2k)
            .expect("liquidations_2k")
            .filter_popover_select_symbols_btn()
            .expect("select symbols btn");
        let sel_rect = harness_2k.rect_of(sel_btn);
        let t0 = Instant::now();
        harness_2k.click(
            sel_rect.origin.x.value() + sel_rect.size.width.value() * 0.5,
            sel_rect.origin.y.value() + sel_rect.size.height.value() * 0.5,
        );
        let elapsed = t0.elapsed();
        if round >= open_warmup {
            open_samples.push(elapsed);
        }
        harness_2k.pump_until_idle(40);
        let cancel_btn = harness_2k
            .manager
            .stage()
            .pane_widget_ref::<LiquidationsWidget>(&pane_2k)
            .expect("liquidations_2k")
            .symbol_picker()
            .expect("picker open")
            .cancel_btn_node();
        harness_2k.click_node(cancel_btn);
        harness_2k.pump_until_idle(60);
    }
    open_samples.sort();
    let open_frame_us = open_samples[open_samples.len() / 2].as_secs_f64() * 1_000_000.0;
    metrics.push(Metric {
        name: "liquidations_picker_2k_open_frame_us",
        median_us: open_frame_us,
        max_us_redline: 25_000.0,
    });

    harness_2k.click_node(filter_btn_2k);
    harness_2k.pump_until_idle(40);
    let sel_btn = harness_2k
        .manager
        .stage()
        .pane_widget_ref::<LiquidationsWidget>(&pane_2k)
        .expect("liquidations_2k")
        .filter_popover_select_symbols_btn()
        .expect("select symbols btn");
    harness_2k.click_node(sel_btn);
    harness_2k.pump_until_idle(60);

    let (left_slots, right_slots, right_search_node, left_vp, right_vp, cancel_btn) = {
        let w = harness_2k
            .manager
            .stage()
            .pane_widget_ref::<LiquidationsWidget>(&pane_2k)
            .expect("liquidations_2k");
        let p = w.symbol_picker().expect("picker open");
        (
            harness_2k.window().children(p.left_items_col()).len(),
            harness_2k.window().children(p.right_items_col()).len(),
            p.right_search_node(),
            p.left_viewport(),
            p.right_viewport(),
            p.cancel_btn_node(),
        )
    };
    let mounted_rows_max = left_slots.max(right_slots) as u64;
    invariants.push(Invariant {
        name: "liquidations_picker_2k_mounted_rows_per_column",
        actual: mounted_rows_max,
        limit: 24,
        passed: mounted_rows_max > 0 && mounted_rows_max <= 24,
    });

    let nodes_with_picker = harness_2k.dom_nodes().len();
    let filter_queries = ["coin01", "coin 02 usdc", "99", "zzz_none", ""];
    let mut picker_filter_churn = 0u64;
    let mut q_step = 0usize;
    let picker_filter_frame_us = measure_median_us(2, 10, || {
        let q = filter_queries[q_step % filter_queries.len()];
        q_step += 1;
        {
            let (win, _) = harness_2k
                .headless
                .window_and_reactive_mut(harness_2k.win)
                .expect("window");
            let _ = win.set_editor_text_undoable(right_search_node, q, true);
        }
        let _ = harness_2k.pump_frame(16.6);
        picker_filter_churn = picker_filter_churn
            .max(harness_2k.dom_nodes().len().abs_diff(nodes_with_picker) as u64);
    });
    {
        let (win, _) = harness_2k
            .headless
            .window_and_reactive_mut(harness_2k.win)
            .expect("window");
        let _ = win.set_editor_text_undoable(right_search_node, "", true);
    }
    harness_2k.pump_until_idle(40);
    invariants.push(Invariant {
        name: "liquidations_picker_2k_filter_zero_node_churn",
        actual: picker_filter_churn,
        limit: 0,
        passed: picker_filter_churn == 0,
    });
    metrics.push(Metric {
        name: "liquidations_picker_2k_filter_frame_us",
        median_us: picker_filter_frame_us,
        max_us_redline: 15_000.0,
    });

    let left_vp_rect = harness_2k.rect_of(left_vp);
    let right_vp_rect = harness_2k.rect_of(right_vp);
    let right_row0_pt = (
        right_vp_rect.origin.x.value() + right_vp_rect.size.width.value() * 0.5,
        right_vp_rect.origin.y.value() + 14.0,
    );
    let left_row0_pt = (
        left_vp_rect.origin.x.value() + left_vp_rect.size.width.value() * 0.5,
        left_vp_rect.origin.y.value() + 14.0,
    );

    let mut add_remove_churn = 0u64;
    let mut add_remove_samples = Vec::with_capacity(40);
    for _ in 0..20 {
        let t0 = Instant::now();
        harness_2k.click(right_row0_pt.0, right_row0_pt.1);
        add_remove_samples.push(t0.elapsed());
        add_remove_churn =
            add_remove_churn.max(harness_2k.dom_nodes().len().abs_diff(nodes_with_picker) as u64);
    }
    for _ in 0..20 {
        let t0 = Instant::now();
        harness_2k.click(left_row0_pt.0, left_row0_pt.1);
        add_remove_samples.push(t0.elapsed());
        add_remove_churn =
            add_remove_churn.max(harness_2k.dom_nodes().len().abs_diff(nodes_with_picker) as u64);
    }
    add_remove_samples.sort();
    let add_remove_frame_us =
        add_remove_samples[add_remove_samples.len() / 2].as_secs_f64() * 1_000_000.0;
    invariants.push(Invariant {
        name: "liquidations_picker_2k_add_remove_zero_node_churn",
        actual: add_remove_churn,
        limit: 0,
        passed: add_remove_churn == 0,
    });
    metrics.push(Metric {
        name: "liquidations_picker_2k_add_remove_frame_us",
        median_us: add_remove_frame_us,
        max_us_redline: 10_000.0,
    });

    harness_2k.pump_until_idle(40);
    let right_scroll_pos = LogicalPoint::new(
        px(right_vp_rect.origin.x.value() + right_vp_rect.size.width.value() * 0.5),
        px(right_vp_rect.origin.y.value() + right_vp_rect.size.height.value() * 0.5),
    );
    let mut picker_scroll_churn = 0u64;
    let mut scroll_step = 0usize;
    let picker_scroll_frame_us = measure_median_us(2, 16, || {
        let dy = if (scroll_step / 8).is_multiple_of(2) {
            420.0
        } else {
            -420.0
        };
        scroll_step += 1;
        harness_2k.headless.inject_input(
            harness_2k.win,
            InputKind::Scroll {
                position: right_scroll_pos,
                delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(dy))),
                phase: ScrollPhase::Update,
                modifiers: Modifiers::empty(),
            },
        );
        let _ = harness_2k.pump_frame(16.6);
        picker_scroll_churn = picker_scroll_churn
            .max(harness_2k.dom_nodes().len().abs_diff(nodes_with_picker) as u64);
    });
    invariants.push(Invariant {
        name: "liquidations_picker_2k_scroll_zero_node_churn",
        actual: picker_scroll_churn,
        limit: 0,
        passed: picker_scroll_churn == 0,
    });
    metrics.push(Metric {
        name: "liquidations_picker_2k_scroll_frame_us",
        median_us: picker_scroll_frame_us,
        max_us_redline: 10_000.0,
    });

    harness_2k.click_node(cancel_btn);
    harness_2k.pump_until_idle(60);
    let picker_node_leak = harness_2k
        .dom_nodes()
        .len()
        .abs_diff(baseline_before_picker) as u64;
    let mut picker_idle_redraw = 0u64;
    for _ in 0..10 {
        if !harness_2k.pump_frame(16.6).idle {
            picker_idle_redraw += 1;
        }
    }
    invariants.push(Invariant {
        name: "liquidations_picker_open_close_zero_node_leak",
        actual: picker_node_leak + picker_idle_redraw,
        limit: 0,
        passed: picker_node_leak == 0 && picker_idle_redraw == 0,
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
