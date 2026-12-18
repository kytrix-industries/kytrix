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
use i18n::{locale::Locale, translate::Translate};
use market_model::{
    error::MarketError,
    instrument::{
        CatalogSnapshot, Instrument, ListingInfo, ListingKey, ListingStatus, QuantityKind,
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
use smol_str::{SmolStr, format_smolstr};
use ui::{
    event::{InputKind, Modifiers, PointerButton},
    headless::HeadlessBackend,
    math::{LogicalPoint, LogicalSize, px},
    perf::PerfSuite,
    reactive::ReactiveRuntime,
    runtime::types::Dispatcher,
    theme::{ThemeConfig, ThemeSignal},
};
use widget::{
    contract::Widget,
    headless::harness::WidgetHarness,
    persistence::{
        PaneContentSpec, PaneId, PaneSpec, VersionedWidgetConfig, WORKSPACES_SCHEMA_VERSION,
        WorkspaceEntry, WorkspaceId, WorkspaceLayout, WorkspacesDocument,
    },
    registry::WidgetRegistry,
    services::WidgetHost,
};
use widget_watchlist::{
    config::{
        MAX_WATCHLIST_ENTRIES, SortDirection, WatchlistConfig, WatchlistGroupConfig, WatchlistSort,
        WatchlistSortColumn,
    },
    engine::{FilterPolarity, WatchlistEngine},
    widget::WatchlistWidget,
};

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
    inner: InMemoryMarketHub,
    keys: Vec<ListingKey>,
    initial: AHashMap<ListingKey, Ticker>,
    producers: Mutex<AHashMap<ListingKey, StreamProducer<Ticker>>>,
}

impl PerfWatchHub {
    fn new(count: usize) -> Self {
        let inner = InMemoryMarketHub::new();
        let route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
        let caps = CapabilitySet::EMPTY.with(CapabilityId::Tickers);
        let mut keys = Vec::with_capacity(count);
        let mut infos = Vec::with_capacity(count);
        let mut initial = AHashMap::with_capacity(count);
        for i in 0..count {
            let native = format_smolstr!("SYM{i}USDT");
            let base = format_smolstr!("SYM{i}");
            let instrument = Instrument::Spot {
                base,
                quote: SmolStr::new_static("USDT"),
                disambiguator: None,
            };
            let key = instrument.listing_key(route.clone());
            infos.push(ListingInfo {
                key: key.clone(),
                instrument,
                status: ListingStatus::Trading,
                description: None,
                native_symbol: native,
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

fn main() {
    PerfSuite::spin_warmup_cpu();

    let hub = Arc::new(PerfWatchHub::new(MAX_WATCHLIST_ENTRIES));
    let keys = hub.keys.clone();

    let cfg = WatchlistConfig {
        lists: vec![
            WatchlistGroupConfig {
                id: SmolStr::new_static("main"),
                name: SmolStr::new_static("All 100"),
                entries: keys.clone(),
                pinned: vec![keys[0].clone(), keys[1].clone()],
                sort: None,
            },
            WatchlistGroupConfig {
                id: SmolStr::new_static("top"),
                name: SmolStr::new_static("Top 30"),
                entries: keys[..30].to_vec(),
                pinned: vec![keys[0].clone()],
                sort: Some(WatchlistSort::new(
                    WatchlistSortColumn::ChangePercent,
                    SortDirection::Desc,
                )),
            },
        ],
        active_list_id: SmolStr::new_static("main"),
    };

    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<WatchlistWidget>()
        .expect("register watchlist");
    let pane_id = PaneId::generate();
    let pane = PaneSpec {
        id: pane_id.clone(),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new(WatchlistWidget::DESCRIPTOR.id.as_str()),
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
            name: SmolStr::new_static("PerfWatchlist"),
            layout: WorkspaceLayout::Pane { pane },
        }],
        widget_defaults: Default::default(),
    };

    let hub_setup = Arc::clone(&hub);
    let mut harness = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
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
        h.visible_texts().iter().any(|t| t.contains("98.10"))
            && hub.producers.lock().unwrap().len() == MAX_WATCHLIST_ENTRIES
    });
    harness.pump_until_idle(80);
    let backend_name = harness.window().last_render_stats().backend_name;

    let mut suite = PerfSuite::new(backend_name);

    {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("rt");
        let mut reactive = ReactiveRuntime::new();
        let theme = ThemeSignal::new(&mut reactive, ThemeConfig::default());
        let store = i18n_locales::catalog::embedded();
        let host = WidgetHost::new(
            &mut reactive,
            rt.handle().clone(),
            Dispatcher::new(),
            theme,
            Translate::new(store, Locale::En),
        );
        let snapshot = hub.snapshot();
        let mut engine =
            WatchlistEngine::from_config(WatchlistConfig::from_entries(keys.clone()), None, &host);
        let _ = engine.reconcile_catalog(Some(&snapshot), &host, 0.0);
        let mut flashes = Vec::with_capacity(MAX_WATCHLIST_ENTRIES);
        for (idx, key) in keys.iter().enumerate() {
            let _ = engine.apply_ticker_update(key, 1, make_ticker(key, 1, idx), &[], &mut flashes);
        }
        let _ = engine.finish_live_batch(true, 0.0, false);

        let mut seq = 2_i64;
        let mut now_s = 1.0_f64;
        suite.measure_batched_us("watchlist_engine_100_live_batch_us", 10, 101, 60.0, || {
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

        let mut toggle = false;
        suite.measure_batched_us("watchlist_engine_100_sort_filter_us", 10, 101, 30.0, || {
            toggle = !toggle;
            engine.set_sort(
                Some(WatchlistSort::new(
                    WatchlistSortColumn::ChangePercent,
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

        engine.set_sort(None, 2.0);
        let _ = engine.set_polarity(FilterPolarity::All, 2.0);
        let mut pol_step = 0usize;
        suite.measure_batched_us(
            "watchlist_engine_100_polarity_filter_us",
            10,
            101,
            5.0,
            || {
                pol_step = (pol_step + 1) % 3;
                let next = match pol_step {
                    1 => FilterPolarity::UpOnly,
                    2 => FilterPolarity::DownOnly,
                    _ => FilterPolarity::All,
                };
                let _ = engine.set_polarity(next, black_box(3.0));
                black_box(engine.projected().len());
            },
        );
    }

    let mut live_seq = 10_i64;
    let live_iters = if cfg!(debug_assertions) { 3 } else { 21 };
    suite.measure_probe_us("watchlist_live_batch_frame_us", 4_000.0, || {
        for _ in 0..3 {
            live_seq += 1;
            for (i, key) in keys.iter().enumerate().take(16) {
                hub.push_ticker(key, make_ticker(key, live_seq, i));
            }
            std::thread::sleep(Duration::from_millis(1));
            let _ = harness.pump_frame(16.6);
        }
        let mut samples = Vec::with_capacity(live_iters);
        for _ in 0..live_iters {
            live_seq += 1;
            for (i, key) in keys.iter().enumerate().take(16) {
                hub.push_ticker(key, make_ticker(key, live_seq, i));
            }
            std::thread::sleep(Duration::from_millis(1));
            let t0 = Instant::now();
            let out = harness.pump_frame(16.6);
            samples.push(t0.elapsed().as_secs_f64() * 1_000_000.0);
            black_box(out.did_layout);
        }
        samples.sort_by(f64::total_cmp);
        samples[samples.len() / 2]
    });

    harness.pump_until_idle(80);
    let anim_iters = if cfg!(debug_assertions) { 3 } else { 7 };
    suite.measure_probe_us("watchlist_motion_only_anim_frame_us", 2_000.0, || {
        live_seq += 7;
        hub.push_ticker(&keys[0], make_ticker(&keys[0], live_seq, 0));
        std::thread::sleep(Duration::from_millis(1));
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

    harness.pump_until_idle(80);

    let slot_rect = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&pane_id)
            .expect("wl");
        harness.rect_of(wl.table_slot_node())
    };

    harness.hover(
        slot_rect.origin.x.value() + 100.0,
        slot_rect.origin.y.value() + 12.0,
    );
    harness.pump_frame(16.6);
    let mut step = 0usize;
    suite.measure_us("watchlist_hover_sweep_frame_us", 3, 21, 2_500.0, || {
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
        black_box(out.did_layout);
    });
    harness.hover(4.0, 4.0);
    harness.pump_until_idle(60);

    let (tab0_rect, tab1_rect) = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&pane_id)
            .expect("wl");
        (
            harness.rect_of(wl.tab_node(0).expect("tab 0")),
            harness.rect_of(wl.tab_node(1).expect("tab 1")),
        )
    };
    let mut tab_idx = 0usize;
    suite.measure_us("watchlist_tab_switch_frame_us", 2, 15, 3_000.0, || {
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
    });

    let active_tab_now = harness
        .manager
        .stage()
        .pane_widget_ref::<WatchlistWidget>(&pane_id)
        .expect("wl")
        .active_list_index();
    if active_tab_now != 0 {
        let t0 = {
            let wl = harness
                .manager
                .stage()
                .pane_widget_ref::<WatchlistWidget>(&pane_id)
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
            .pane_widget_ref::<WatchlistWidget>(&pane_id)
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

    suite.measure_us("watchlist_row_click_frame_us", 3, 21, 500.0, || {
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
        black_box(out.idle);
    });

    harness.hover(4.0, 4.0);
    harness.pump_until_idle(60);
    let (all_rect, up_rect, down_rect) = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&pane_id)
            .expect("wl");
        (
            harness.rect_of(wl.polarity_btn_node(FilterPolarity::All)),
            harness.rect_of(wl.polarity_btn_node(FilterPolarity::UpOnly)),
            harness.rect_of(wl.polarity_btn_node(FilterPolarity::DownOnly)),
        )
    };
    let pol_rects = [all_rect, up_rect, down_rect];
    let mut pol_idx = 0usize;
    suite.measure_us("watchlist_polarity_switch_frame_us", 3, 18, 2_500.0, || {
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
        black_box(out.did_layout);
    });

    suite.finish();
}
