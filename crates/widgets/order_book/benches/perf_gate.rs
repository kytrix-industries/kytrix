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
        OpenInterestPoint, OrderBookLevel, OrderBookSnapshot, OrderBookUpdate, StatsQuery,
        TakerVolumePoint, Ticker, TimeFrame,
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
use ui::{
    event::{InputKind, Modifiers},
    headless::HeadlessBackend,
    math::{LogicalPoint, LogicalSize, px},
    perf::PerfSuite,
};
use widget::{
    contract::Widget,
    headless::harness::WidgetHarness,
    instrument_tabs::InstrumentTabsConfig,
    persistence::{PaneId, VersionedWidgetConfig},
    registry::WidgetRegistry,
};
use widget_order_book::{
    book::{BookSide, GroupedBookSnapshot, ListingPrecision, OrderBookEngine},
    config::OrderBookTabConfig,
    depth::{AdaptiveDepthState, build_depth_ladder},
    grouping::{AdaptiveGroupingState, build_adaptive_ladder, effective_min_step},
    widget::OrderBookWidget,
};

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

struct PerfOrderBookHub {
    inner: InMemoryMarketHub,
    snapshot: OrderBookSnapshot,
    producer: Mutex<Option<StreamProducer<OrderBookUpdate>>>,
}

impl PerfOrderBookHub {
    fn new(listing: ListingKey, snapshot: OrderBookSnapshot) -> Self {
        let inner = InMemoryMarketHub::new();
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

fn main() {
    PerfSuite::spin_warmup_cpu();

    let route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let listing = ListingKey::new(route, "BTC/USDT");
    let precision = ListingPrecision {
        price_tick: dec("0.01"),
        quantity_tick: dec("0.001"),
    };
    let snap_5k = make_depth_snapshot(listing.clone(), 5_000, 100);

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
    let mut harness = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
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

    let backend_name = harness.window().last_render_stats().backend_name;
    let mut suite = PerfSuite::new(backend_name);

    suite.measure_batched_us("order_book_5k_early_exit_group_us", 10, 101, 150.0, || {
        engine.group_into(
            black_box(precision),
            black_box(precision.price_tick),
            black_box(precision.price_tick),
            25,
            &mut grouped,
        );
        black_box(grouped.asks.len());
    });

    suite.measure_batched_us("order_book_5k_group_150_rows_us", 10, 101, 250.0, || {
        engine.group_into(
            black_box(precision),
            black_box(precision.price_tick),
            black_box(precision.price_tick),
            150,
            &mut grouped,
        );
        black_box(grouped.asks.len());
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
    suite.measure_batched_us(
        "order_book_adaptive_depth_ladder_build_us",
        20,
        201,
        2.0,
        || {
            let mut acc = 0usize;
            for &(route_depth, raw_depth, pref) in &depth_cases {
                let ladder = build_depth_ladder(black_box(route_depth), black_box(raw_depth));
                acc = acc
                    .wrapping_add(ladder.len())
                    .wrapping_add(ladder.default_option())
                    .wrapping_add(ladder.resolve_preference(black_box(pref)));
            }
            black_box(acc);
        },
    );

    let mut depth_hysteresis_state = AdaptiveDepthState::new(5_000);
    depth_hysteresis_state.on_initial_sync(engine.raw_depth(), None);
    suite.measure_batched_us(
        "order_book_live_depth_hysteresis_check_us",
        20,
        201,
        1.0,
        || {
            let raw = engine.raw_depth();
            black_box(depth_hysteresis_state.on_live_book(black_box(raw), None));
        },
    );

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
    suite.measure_batched_us("order_book_adaptive_ladder_build_us", 20, 201, 10.0, || {
        let mut total = 0usize;
        for &(venue, tick, mid, span) in &ladder_cases {
            let eff = effective_min_step(black_box(venue), black_box(tick), Some(black_box(mid)));
            let ladder = build_adaptive_ladder(eff, Some(mid), black_box(span));
            total += ladder.len();
        }
        black_box(total);
    });

    let mut hysteresis_state = AdaptiveGroupingState::new(VenueId::Binance, precision.price_tick);
    let mut hysteresis_cfg = None;
    hysteresis_state.on_initial_sync(
        engine.mid_price(),
        engine.raw_book_span(),
        &mut hysteresis_cfg,
    );
    suite.measure_batched_us("order_book_live_hysteresis_check_us", 20, 201, 5.0, || {
        let mid = engine.mid_price();
        let span = engine.raw_book_span();
        black_box(hysteresis_state.on_live_book(
            black_box(mid),
            black_box(span),
            &mut hysteresis_cfg,
        ));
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
    suite.measure_batched_us("order_book_deep_noise_skip_us", 20, 201, 20.0, || {
        black_box(engine.update_affects_window(
            black_box(&deep_noise),
            black_box(ask_cutoff),
            black_box(bid_cutoff),
        ));
    });

    let mut seq = 100u64;
    let live_iters = if cfg!(debug_assertions) {
        7usize
    } else {
        21usize
    };
    suite.measure_probe_us("order_book_live_delta_frame_us", 4_000.0, || {
        for _ in 0..3 {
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
            std::thread::sleep(Duration::from_millis(1));
            let _ = harness.pump_frame(16.6);
        }
        let mut samples = Vec::with_capacity(live_iters);
        for _ in 0..live_iters {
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
            std::thread::sleep(Duration::from_millis(1));
            let t0 = Instant::now();
            let out = harness.pump_frame(16.6);
            samples.push(t0.elapsed().as_secs_f64() * 1_000_000.0);
            black_box(out.render_stats.draw_calls);
        }
        samples.sort_by(f64::total_cmp);
        samples[samples.len() / 2]
    });

    let mut anim_flip = false;
    let anim_iters = if cfg!(debug_assertions) {
        3usize
    } else {
        7usize
    };
    suite.measure_probe_us("order_book_motion_only_anim_frame_us", 2_000.0, || {
        anim_flip = !anim_flip;
        seq += 1;
        let (ask_q, bid_q) = if anim_flip {
            (dec("18.500"), dec("42.000"))
        } else {
            (dec("42.000"), dec("18.500"))
        };
        hub.push_delta(OrderBookUpdate {
            listing: listing.clone(),
            is_snapshot: false,
            first_sequence: seq,
            last_sequence: seq,
            previous_sequence: Some(seq - 1),
            timestamp: ts(1_700_000_010_000 + seq as i64 * 100),
            asks: vec![OrderBookLevel {
                price: Decimal::new(5_000_001, 2),
                quantity: ask_q,
            }],
            bids: vec![OrderBookLevel {
                price: Decimal::new(4_999_999, 2),
                quantity: bid_q,
            }],
        });
        let _ = harness.pump_frame(16.6);
        let _ = harness.pump_frame(16.6);

        let _ = harness.pump_frame(16.6);
        let mut samples = Vec::with_capacity(anim_iters);
        for _ in 0..anim_iters {
            let t0 = Instant::now();
            let out = harness.pump_frame(16.6);
            samples.push(t0.elapsed().as_secs_f64() * 1_000_000.0);
            black_box(out.motion_only_update);
        }
        harness.pump_until_idle(80);
        samples.sort_by(f64::total_cmp);
        samples[samples.len() / 2]
    });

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
    harness.hover(
        bids_slot_rect.origin.x.value() + bids_slot_rect.size.width.value() * 0.5,
        bids_slot_rect.origin.y.value() + 10.0,
    );
    harness.pump_frame(16.6);
    let mut step = 0usize;
    suite.measure_us("order_book_hover_sweep_frame_us", 3, 21, 2_500.0, || {
        step += 1;
        let row_y = bids_slot_rect.origin.y.value()
            + 8.0
            + ((step % 8) as f32 * 26.0).min((bids_slot_rect.size.height.value() - 16.0).max(8.0));
        harness.headless.inject_input(
            harness.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(
                    px(bids_slot_rect.origin.x.value() + bids_slot_rect.size.width.value() * 0.5),
                    px(row_y),
                ),
                modifiers: Modifiers::empty(),
            },
        );
        let out = harness.pump_frame(16.6);
        black_box(out.render_stats.draw_calls);
    });
    harness.hover(4.0, 4.0);
    harness.pump_until_idle(60);

    suite.finish();
}
