use std::{
    hint::black_box,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use ahash::AHashMap;
use data_core::{
    decimal::{Decimal, parse_decimal},
    download::BoxFuture,
    stream::{DataStream, StreamProducer, data_stream_channel},
    time::UnixMillis,
};
use market_model::{
    error::MarketError,
    instrument::{
        CatalogSnapshot, Instrument, ListingInfo, ListingKey, ListingStatus, QuantityKind,
    },
    market::{
        Adjustment, Candle, CandleQuery, ForceOrder, LongShortRatioPoint, MarketTrade,
        OpenInterestPoint, OrderBookSnapshot, OrderBookUpdate, PositionSide, StatsQuery,
        TakerVolumePoint, Ticker, TimeFrame,
    },
    memory::InMemoryMarketHub,
    ports::{CatalogReader, MarketDataSource},
    prediction::{
        PredictionEventDetail, PredictionEventRef, PredictionEventsPage, PredictionEventsQuery,
        PredictionLegRef, PredictionOrderBook, PredictionOrderBookUpdate, PredictionRange,
        PredictionSeries,
    },
    venue::{
        BINANCE_USD_M_PERP, CapabilityId, CapabilitySet, OKX_SWAP, ScopeDescriptor, VenueId,
        VenueRoute,
    },
};
use smol_str::{SmolStr, format_smolstr};
use ui::{
    event::{InputKind, Modifiers, PointerButton, ScrollDelta, ScrollPhase},
    headless::HeadlessBackend,
    math::{LogicalPoint, LogicalSize, px},
    perf::PerfSuite,
};
use widget::{
    contract::Widget,
    headless::harness::WidgetHarness,
    persistence::{
        PaneContentSpec, PaneId, PaneSpec, VersionedWidgetConfig, WORKSPACES_SCHEMA_VERSION,
        WorkspaceEntry, WorkspaceId, WorkspaceLayout, WorkspacesDocument,
    },
    registry::WidgetRegistry,
};
use widget_liquidations::{
    config::{LiquidationsConfig, LiquidationsDisplayMode, MinNotionalFilter, StatsTimeWindow},
    engine::{LiquidationsEngine, MAX_RAW_ORDERS, StreamLane},
    symbol_picker::{SymbolPickerModel, SymbolPickerSide},
    widget::LiquidationsWidget,
};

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
    inner: InMemoryMarketHub,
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
        let inner = InMemoryMarketHub::new();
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
) -> (WidgetHarness, PaneId) {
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
    let harness = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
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

fn main() {
    PerfSuite::spin_warmup_cpu();

    let hub = Arc::new(PerfLiquidationsHub::new());
    let snap = hub.snapshot();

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

    let backend_name = harness.window().last_render_stats().backend_name;
    let mut suite = PerfSuite::new(backend_name);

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
        suite.measure_batched_us(
            "liquidations_engine_2k_live_single_us",
            20,
            201,
            15.0,
            || {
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
            },
        );

        let filter_syms = [
            SmolStr::new_static("BTC/USDT:USDT"),
            SmolStr::new_static("ETH/USDT:USDT"),
            SmolStr::new_static("SOL/USDT:USDT"),
        ];
        let mut toggle = false;
        suite.measure_batched_us(
            "liquidations_engine_2k_filter_rebuild_us",
            10,
            101,
            150.0,
            || {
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
            },
        );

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
        suite.measure_batched_us(
            "liquidations_engine_stats_window_recalc_10k_us",
            5,
            51,
            200.0,
            || {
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
            },
        );

        let syms_2k = build_2k_sorted_symbols();
        let mut picker_model = SymbolPickerModel::new(syms_2k, &[]);
        let queries = ["coin12", "coin 04 usdc", "99", ""];
        let mut q_idx = 0usize;
        suite.measure_batched_us(
            "liquidations_picker_model_2k_nucleo_filter_us",
            10,
            101,
            1_500.0,
            || {
                let q = queries[q_idx % queries.len()];
                q_idx += 1;
                let changed = picker_model.set_query(SymbolPickerSide::Available, black_box(q));
                black_box((
                    changed,
                    picker_model.visible_ids(SymbolPickerSide::Available).len(),
                ));
            },
        );
    }

    let mut live_seq = 10_000_u64;
    let mut live_ts = 1_700_001_000_000_i64;
    suite.measure_us("liquidations_live_batch_frame_us", 3, 21, 4_000.0, || {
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
        black_box(out.did_layout);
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

    suite.measure_us(
        "liquidations_motion_only_anim_frame_us",
        1,
        7,
        2_000.0,
        || {
            let out = harness.pump_frame(16.6);
            black_box(out.motion_only_update);
        },
    );

    harness.pump_until_idle(80);

    let slot_rect = {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<LiquidationsWidget>(&pane_id)
            .expect("force_order");
        harness.rect_of(w.lane_slot_node(StreamLane::Primary))
    };

    harness.hover(
        slot_rect.origin.x.value() + slot_rect.size.width.value() * 0.5,
        slot_rect.origin.y.value() + 10.0,
    );
    harness.pump_frame(16.6);
    let mut step = 0usize;
    suite.measure_us("liquidations_hover_sweep_frame_us", 3, 21, 2_500.0, || {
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
        black_box(out.did_layout);
    });
    harness.hover(4.0, 4.0);
    harness.pump_until_idle(60);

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
    let mut seg_step = 0usize;
    suite.measure_us(
        "liquidations_mode_segmented_switch_frame_us",
        2,
        15,
        2_500.0,
        || {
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
            black_box(out.did_layout);
        },
    );
    harness.click(mode_pts[2].x.value(), mode_pts[2].y.value());
    harness.pump_until_idle(60);

    let hub_2k = Arc::new(PerfLiquidationsHub::new_2k());
    let (mut harness_2k, pane_2k) = make_harness(
        Arc::clone(&hub_2k),
        LiquidationsConfig::default(),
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

    suite.measure_probe_us("liquidations_picker_2k_open_frame_us", 25_000.0, || {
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
        open_samples[open_samples.len() / 2].as_secs_f64() * 1_000_000.0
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

    let (right_search_node, left_vp, right_vp, cancel_btn) = {
        let w = harness_2k
            .manager
            .stage()
            .pane_widget_ref::<LiquidationsWidget>(&pane_2k)
            .expect("liquidations_2k");
        let p = w.symbol_picker().expect("picker open");
        (
            p.right_search_node(),
            p.left_viewport(),
            p.right_viewport(),
            p.cancel_btn_node(),
        )
    };

    let filter_queries = ["coin01", "coin 02 usdc", "99", "zzz_none", ""];
    let mut q_step = 0usize;
    suite.measure_us(
        "liquidations_picker_2k_filter_frame_us",
        2,
        10,
        15_000.0,
        || {
            let q = filter_queries[q_step % filter_queries.len()];
            q_step += 1;
            {
                let (win, _) = harness_2k
                    .headless
                    .window_and_reactive_mut(harness_2k.win)
                    .expect("window");
                let _ = win.set_editor_text_undoable(right_search_node, q, true);
            }
            let out = harness_2k.pump_frame(16.6);
            black_box(out.did_layout);
        },
    );
    {
        let (win, _) = harness_2k
            .headless
            .window_and_reactive_mut(harness_2k.win)
            .expect("window");
        let _ = win.set_editor_text_undoable(right_search_node, "", true);
    }
    harness_2k.pump_until_idle(40);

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

    suite.measure_probe_us(
        "liquidations_picker_2k_add_remove_frame_us",
        10_000.0,
        || {
            let mut add_remove_samples = Vec::with_capacity(40);
            for _ in 0..20 {
                let t0 = Instant::now();
                harness_2k.click(right_row0_pt.0, right_row0_pt.1);
                add_remove_samples.push(t0.elapsed());
            }
            for _ in 0..20 {
                let t0 = Instant::now();
                harness_2k.click(left_row0_pt.0, left_row0_pt.1);
                add_remove_samples.push(t0.elapsed());
            }
            add_remove_samples.sort();
            add_remove_samples[add_remove_samples.len() / 2].as_secs_f64() * 1_000_000.0
        },
    );

    harness_2k.pump_until_idle(40);
    let right_scroll_pos = LogicalPoint::new(
        px(right_vp_rect.origin.x.value() + right_vp_rect.size.width.value() * 0.5),
        px(right_vp_rect.origin.y.value() + right_vp_rect.size.height.value() * 0.5),
    );
    let mut scroll_step = 0usize;
    suite.measure_us(
        "liquidations_picker_2k_scroll_frame_us",
        2,
        16,
        10_000.0,
        || {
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
            let out = harness_2k.pump_frame(16.6);
            black_box(out.did_layout);
        },
    );

    harness_2k.click_node(cancel_btn);
    harness_2k.pump_until_idle(60);

    suite.finish();
}
