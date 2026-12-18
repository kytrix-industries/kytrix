use std::{hint::black_box, sync::Arc, time::Duration};

use ahash::AHashMap;
use data_core::{
    decimal::{Decimal, parse_decimal},
    download::BoxFuture,
    stream::DataStream,
    time::UnixMillis,
};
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
    venue::{
        BINANCE_SPOT, BINANCE_USD_M_PERP, CapabilityId, CapabilitySet, HYPERLIQUID_CORE_PERP,
        HYPERLIQUID_CORE_SPOT, OKX_SPOT, OKX_SWAP, ScopeDescriptor, VenueId, VenueRoute,
    },
};
use parking_lot::Mutex;
use smol_str::SmolStr;
use tokio::sync::watch;
use ui::{
    event::{InputKind, Modifiers},
    finance::treemap::{TREEMAP_GUTTER, TreemapItem, TreemapLayoutRect, fit_treemap_top_k},
    headless::HeadlessBackend,
    math::{LogicalPoint, LogicalRect, LogicalSize, px},
    perf::PerfSuite,
};
use widget::{
    headless::{assertions::find_node_by_a11y, harness::WidgetHarness},
    persistence::{
        PaneContentSpec, PaneId, PaneSpec, VersionedWidgetConfig, WORKSPACES_SCHEMA_VERSION,
        WorkspaceEntry, WorkspaceId, WorkspaceLayout, WorkspacesDocument,
    },
    registry::WidgetRegistry,
};
use widget_volume_heatmap::{
    config::VolumeHeatmapConfig,
    model::{
        HeatmapTiming, MAX_TILE_LIMIT, RouteTickerAnswer, combine_venue_snapshots,
        format_countdown, parse_venue_spot_snapshot,
    },
    widget::VolumeHeatmapWidget,
};

const ALL_TICKERS_CAPS: CapabilitySet = CapabilitySet::EMPTY
    .with(CapabilityId::Tickers)
    .with(CapabilityId::AllTickers);

fn spot_entry(route: &VenueRoute, base: &str, quote: &str, symbol: &str) -> ListingInfo {
    let instrument = Instrument::Spot {
        base: SmolStr::new(base),
        quote: SmolStr::new(quote),
        disambiguator: None,
    };
    ListingInfo {
        key: instrument.listing_key(route.clone()),
        instrument,
        status: ListingStatus::Trading,
        description: None,
        native_symbol: SmolStr::new(symbol),
        price_tick: parse_decimal("0.01").expect("price tick"),
        qty_step: parse_decimal("0.001").expect("qty step"),
        contract_size: None,
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: ALL_TICKERS_CAPS,
    }
}

fn perp_entry(route: &VenueRoute, base: &str, symbol: &str) -> ListingInfo {
    let instrument = Instrument::Perpetual {
        base: SmolStr::new(base),
        quote: SmolStr::new_static("USDT"),
        settle: SmolStr::new_static("USDT"),
    };
    ListingInfo {
        key: instrument.listing_key(route.clone()),
        instrument,
        status: ListingStatus::Trading,
        description: None,
        native_symbol: SmolStr::new(symbol),
        price_tick: parse_decimal("0.01").expect("price tick"),
        qty_step: parse_decimal("0.001").expect("qty step"),
        contract_size: None,
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: ALL_TICKERS_CAPS,
    }
}

fn make_ticker(key: ListingKey, open: Decimal, last: Decimal, quote_volume: Decimal) -> Ticker {
    Ticker {
        listing: key,
        timestamp: UnixMillis::ZERO,
        monotonic_id: Some(1),
        open,
        high: None,
        low: None,
        last,
        volume: Decimal::ZERO,
        quote_volume: Some(quote_volume),
        mark_price: None,
        index_price: None,
    }
}

fn make_route_answer(
    route: &VenueRoute,
    base_count: usize,
    scale: u64,
    include_usdc: bool,
) -> RouteTickerAnswer {
    let cap = if include_usdc {
        base_count * 2
    } else {
        base_count
    };
    let mut listings = Vec::with_capacity(cap);
    let mut tickers = Vec::with_capacity(cap);
    for i in 0..base_count {
        let base = format!("A{i:03}");
        let open = Decimal::from(100 + (i % 50) as u64);
        let last = if i % 2 == 0 {
            open + Decimal::from(5)
        } else {
            open - Decimal::from(3)
        };
        let vol = Decimal::from(((base_count - i) as u64) * scale);
        let e_usdt = spot_entry(route, &base, "USDT", &format!("{base}USDT"));
        tickers.push(make_ticker(e_usdt.key.clone(), open, last, vol));
        listings.push(e_usdt);
        if include_usdc {
            let e_usdc = spot_entry(route, &base, "USDC", &format!("{base}USDC"));
            tickers.push(make_ticker(
                e_usdc.key.clone(),
                open,
                last,
                vol / Decimal::from(2),
            ));
            listings.push(e_usdc);
        }
    }
    RouteTickerAnswer { listings, tickers }
}

struct PerfRig {
    hub: InMemoryMarketHub,
    answers: Mutex<AHashMap<VenueRoute, Vec<Ticker>>>,
}

impl PerfRig {
    fn new(base_count: usize) -> Arc<Self> {
        let hub = InMemoryMarketHub::new();
        let binance_spot = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
        let binance_perp = VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP);
        let okx_spot = VenueRoute::new_static(VenueId::Okx, OKX_SPOT);
        let okx_swap = VenueRoute::new_static(VenueId::Okx, OKX_SWAP);
        let hl_spot = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT);
        let hl_perp = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);

        let mut listings = Vec::new();
        let mut b_tickers = Vec::new();
        let mut o_tickers = Vec::new();
        let mut h_tickers = Vec::new();

        for i in 0..base_count {
            let base = match i {
                0 => SmolStr::new_static("BTC"),
                1 => SmolStr::new_static("ETH"),
                _ => SmolStr::from(format!("C{i:02}")),
            };
            let open = Decimal::from(100u64);
            let last = if i % 2 == 0 {
                Decimal::from(108u64)
            } else {
                Decimal::from(94u64)
            };
            let vol = Decimal::from((500_000_000.0 / ((i as f64) + 1.0).powf(0.6)) as u64);

            let be_u = spot_entry(&binance_spot, &base, "USDT", &format!("{base}USDT"));
            b_tickers.push(make_ticker(be_u.key.clone(), open, last, vol));
            listings.push(be_u);

            if i != 1 {
                let be_c = spot_entry(&binance_spot, &base, "USDC", &format!("{base}USDC"));
                b_tickers.push(make_ticker(
                    be_c.key.clone(),
                    open,
                    last,
                    vol / Decimal::from(2),
                ));
                listings.push(be_c);

                let oe_u = spot_entry(&okx_spot, &base, "USDT", &format!("{base}-USDT"));
                o_tickers.push(make_ticker(
                    oe_u.key.clone(),
                    open,
                    last,
                    vol / Decimal::from(3),
                ));
                listings.push(oe_u);
            }

            if i % 3 == 0 {
                let he_c = spot_entry(&hl_spot, &base, "USDC", &format!("{base}USDC"));
                h_tickers.push(make_ticker(
                    he_c.key.clone(),
                    open,
                    last,
                    vol / Decimal::from(4),
                ));
                listings.push(he_c);
            }
        }

        let bp = perp_entry(&binance_perp, "BTC", "BTCUSDT");
        let os = perp_entry(&okx_swap, "ETH", "ETH-USDT-SWAP");
        let hp = perp_entry(&hl_perp, "SOL", "SOL-PERP");
        listings.extend([bp, os, hp]);

        let scopes = vec![
            ScopeDescriptor {
                route: binance_spot.clone(),
                capabilities: ALL_TICKERS_CAPS,
                has_catalog: true,
            },
            ScopeDescriptor {
                route: binance_perp,
                capabilities: ALL_TICKERS_CAPS,
                has_catalog: true,
            },
            ScopeDescriptor {
                route: okx_spot.clone(),
                capabilities: ALL_TICKERS_CAPS,
                has_catalog: true,
            },
            ScopeDescriptor {
                route: okx_swap,
                capabilities: ALL_TICKERS_CAPS,
                has_catalog: true,
            },
            ScopeDescriptor {
                route: hl_spot.clone(),
                capabilities: ALL_TICKERS_CAPS,
                has_catalog: true,
            },
            ScopeDescriptor {
                route: hl_perp,
                capabilities: ALL_TICKERS_CAPS,
                has_catalog: true,
            },
        ];
        hub.set_catalog(scopes, listings);

        let mut answers = AHashMap::new();
        answers.insert(binance_spot, b_tickers);
        answers.insert(okx_spot, o_tickers);
        answers.insert(hl_spot, h_tickers);

        Arc::new(Self {
            hub,
            answers: Mutex::new(answers),
        })
    }
}

impl CatalogReader for PerfRig {
    fn snapshot(&self) -> Arc<CatalogSnapshot> {
        self.hub.snapshot()
    }
    fn subscribe_generation(&self) -> watch::Receiver<u64> {
        self.hub.subscribe_generation()
    }
    fn supported_timeframes(&self, route: &VenueRoute) -> Result<Vec<TimeFrame>, MarketError> {
        self.hub.supported_timeframes(route)
    }
    fn supported_adjustments(&self, route: &VenueRoute) -> Result<Vec<Adjustment>, MarketError> {
        self.hub.supported_adjustments(route)
    }
    fn order_book_depth(&self, route: &VenueRoute) -> Result<u16, MarketError> {
        self.hub.order_book_depth(route)
    }
}

impl MarketDataSource for PerfRig {
    fn candles(&self, q: CandleQuery) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
        self.hub.candles(q)
    }
    fn subscribe_candles(
        &self,
        l: ListingKey,
        tf: TimeFrame,
        adj: Adjustment,
    ) -> BoxFuture<'_, Result<DataStream<Candle>, MarketError>> {
        self.hub.subscribe_candles(l, tf, adj)
    }
    fn order_book(
        &self,
        l: ListingKey,
        d: u16,
    ) -> BoxFuture<'_, Result<OrderBookSnapshot, MarketError>> {
        self.hub.order_book(l, d)
    }
    fn subscribe_order_book(
        &self,
        l: ListingKey,
        d: u16,
    ) -> BoxFuture<'_, Result<DataStream<OrderBookUpdate>, MarketError>> {
        self.hub.subscribe_order_book(l, d)
    }
    fn trades(
        &self,
        l: ListingKey,
        lim: usize,
    ) -> BoxFuture<'_, Result<Vec<MarketTrade>, MarketError>> {
        self.hub.trades(l, lim)
    }
    fn subscribe_trades(
        &self,
        l: ListingKey,
    ) -> BoxFuture<'_, Result<DataStream<MarketTrade>, MarketError>> {
        self.hub.subscribe_trades(l)
    }
    fn subscribe_force_orders(
        &self,
        r: VenueRoute,
    ) -> BoxFuture<'_, Result<DataStream<ForceOrder>, MarketError>> {
        self.hub.subscribe_force_orders(r)
    }
    fn ticker(&self, l: ListingKey) -> BoxFuture<'_, Result<Ticker, MarketError>> {
        self.hub.ticker(l)
    }
    fn all_tickers(&self, route: VenueRoute) -> BoxFuture<'_, Result<Vec<Ticker>, MarketError>> {
        let data = self.answers.lock().get(&route).cloned().unwrap_or_default();
        Box::pin(async move { Ok(data) })
    }
    fn subscribe_ticker(
        &self,
        l: ListingKey,
    ) -> BoxFuture<'_, Result<DataStream<Ticker>, MarketError>> {
        self.hub.subscribe_ticker(l)
    }
    fn open_interest(
        &self,
        q: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<OpenInterestPoint>, MarketError>> {
        self.hub.open_interest(q)
    }
    fn top_trader_account_ratio(
        &self,
        q: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        self.hub.top_trader_account_ratio(q)
    }
    fn top_trader_position_ratio(
        &self,
        q: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        self.hub.top_trader_position_ratio(q)
    }
    fn long_short_account_ratio(
        &self,
        q: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        self.hub.long_short_account_ratio(q)
    }
    fn taker_volume(
        &self,
        q: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<TakerVolumePoint>, MarketError>> {
        self.hub.taker_volume(q)
    }
    fn prediction_events(
        &self,
        q: PredictionEventsQuery,
    ) -> BoxFuture<'_, Result<PredictionEventsPage, MarketError>> {
        self.hub.prediction_events(q)
    }
    fn prediction_event(
        &self,
        e: PredictionEventRef,
    ) -> BoxFuture<'_, Result<PredictionEventDetail, MarketError>> {
        self.hub.prediction_event(e)
    }
    fn prediction_series(
        &self,
        e: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        r: PredictionRange,
    ) -> BoxFuture<'_, Result<Vec<PredictionSeries>, MarketError>> {
        self.hub.prediction_series(e, legs, r)
    }
    fn subscribe_prediction_series(
        &self,
        e: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionSeries>>, MarketError>> {
        self.hub.subscribe_prediction_series(e, legs)
    }
    fn prediction_order_book(
        &self,
        e: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<PredictionOrderBook, MarketError>> {
        self.hub.prediction_order_book(e, legs, leg)
    }
    fn subscribe_prediction_order_book(
        &self,
        e: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionOrderBookUpdate>>, MarketError>> {
        self.hub.subscribe_prediction_order_book(e, legs, leg)
    }
}

fn treemap_tiles(harness: &WidgetHarness) -> Vec<ui::headless::DomDumpNode> {
    let group = find_node_by_a11y(harness.window(), accesskit::Role::Group, "treemap")
        .expect("treemap group");
    harness
        .dom_nodes()
        .into_iter()
        .filter(|n| {
            n.visible && n.parent == Some(group.id) && n.a11y_role == Some(accesskit::Role::Button)
        })
        .collect()
}

fn main() {
    PerfSuite::spin_warmup_cpu();

    let rig = PerfRig::new(60);
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<VolumeHeatmapWidget>()
        .expect("register volume_heatmap");
    let pane_id = PaneId::generate();
    let cfg = VolumeHeatmapConfig {
        venues: vec![VenueId::Binance, VenueId::Okx],
    };
    let pane = PaneSpec {
        id: pane_id,
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new_static("kytrix.volume_heatmap"),
            config: Some(VersionedWidgetConfig::encode(&cfg).expect("encode")),
        },
        follow_group: None,
    };
    let ws_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("PerfVhm"),
            layout: WorkspaceLayout::Pane { pane },
        }],
        widget_defaults: Default::default(),
    };

    let rig_setup = Arc::clone(&rig);
    let mut harness = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        LogicalSize::new(px(1280.0), px(800.0)),
        HeadlessBackend::Auto,
        move |_, services, _| {
            services.insert::<dyn CatalogReader>(Arc::clone(&rig_setup) as Arc<dyn CatalogReader>);
            services.insert::<dyn MarketDataSource>(
                Arc::clone(&rig_setup) as Arc<dyn MarketDataSource>,
            );
            services.insert(Arc::new(HeatmapTiming {
                refresh_interval: Duration::from_secs(10),
                attempt_timeout: Duration::from_secs(5),
            }));
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "BTC") && h.visible_texts().iter().any(|t| t == "ETH")
    });
    let _ = harness.readback();
    harness.pump_until_idle(60);
    let backend_name = harness.window().last_render_stats().backend_name;

    let mut suite = PerfSuite::new(backend_name);

    let parse_route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let parse_answer = make_route_answer(&parse_route, 1000, 1000, true);
    let parse_answers = vec![parse_answer];
    suite.measure_batched_us("vhm_parse_venue_2000_tickers_us", 5, 31, 1500.0, || {
        let snap =
            parse_venue_spot_snapshot(VenueId::Binance, parse_answers.clone()).expect("parse");
        black_box(snap.entries.len());
    });

    let snap_b = Arc::new(
        parse_venue_spot_snapshot(
            VenueId::Binance,
            vec![make_route_answer(
                &VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT),
                1500,
                1000,
                true,
            )],
        )
        .expect("b"),
    );
    let snap_o = Arc::new(
        parse_venue_spot_snapshot(
            VenueId::Okx,
            vec![make_route_answer(
                &VenueRoute::new_static(VenueId::Okx, OKX_SPOT),
                1500,
                700,
                true,
            )],
        )
        .expect("o"),
    );
    let snap_h = Arc::new(
        parse_venue_spot_snapshot(
            VenueId::Hyperliquid,
            vec![make_route_answer(
                &VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT),
                1500,
                500,
                false,
            )],
        )
        .expect("h"),
    );
    let selected = [VenueId::Binance, VenueId::Okx, VenueId::Hyperliquid];
    let snaps = [
        Arc::clone(&snap_b),
        Arc::clone(&snap_o),
        Arc::clone(&snap_h),
    ];
    suite.measure_batched_us("vhm_combine_3venues_1500_bases_us", 5, 31, 500.0, || {
        let tiles = combine_venue_snapshots(&selected, &snaps).expect("combine");
        black_box(tiles.len());
    });

    let combined_tiles = combine_venue_snapshots(&selected, &snaps).expect("combined");
    let treemap_items: Vec<TreemapItem> = combined_tiles
        .iter()
        .map(|tile| TreemapItem {
            id: tile.base_label.clone(),
            title: tile.base_label.clone(),
            subtitle: tile.notional_label.clone(),
            weight: tile.notional_weight,
            tone: tile.direction.to_treemap_tone(),
        })
        .collect();
    let fit_bounds = LogicalRect::new(px(0.0), px(0.0), px(960.0), px(640.0));
    let mut fit_scratch: Vec<TreemapLayoutRect> = Vec::with_capacity(30);
    let mut fitted_out = Vec::with_capacity(30);
    fit_treemap_top_k(
        &treemap_items,
        fit_bounds,
        TREEMAP_GUTTER,
        MAX_TILE_LIMIT,
        &mut fit_scratch,
        &mut fitted_out,
    );
    suite.measure_batched_us("vhm_squarified_top30_fit_us", 5, 31, 100.0, || {
        fit_treemap_top_k(
            &treemap_items,
            fit_bounds,
            TREEMAP_GUTTER,
            MAX_TILE_LIMIT,
            &mut fit_scratch,
            &mut fitted_out,
        );
        black_box(fitted_out.len());
    });

    let mut toggle_resize = false;
    suite.measure_us("vhm_resize_recompute_and_sync_us", 3, 15, 12_000.0, || {
        toggle_resize = !toggle_resize;
        let (w, h) = if toggle_resize {
            (960.0, 620.0)
        } else {
            (1280.0, 800.0)
        };
        harness.resize(w, h);
        let _ = harness.pump_frame(16.6);
        let _ = harness.pump_frame(16.6);
    });
    harness.resize(1280.0, 800.0);
    harness.pump_frames(3, 16.6);
    harness.pump_until_idle(60);

    let tiles = treemap_tiles(&harness);
    let btc_tile = tiles
        .iter()
        .find(|n| {
            n.a11y_label
                .as_deref()
                .is_some_and(|l| l.starts_with("BTC "))
        })
        .expect("btc tile")
        .clone();
    let eth_tile = tiles
        .iter()
        .find(|n| {
            n.a11y_label
                .as_deref()
                .is_some_and(|l| l.starts_with("ETH "))
        })
        .expect("eth tile")
        .clone();

    let btc_cx = btc_tile.x + btc_tile.width * 0.5;
    let btc_cy = btc_tile.y + btc_tile.height * 0.5;
    let eth_cx = eth_tile.x + eth_tile.width * 0.5;
    let eth_cy = eth_tile.y + eth_tile.height * 0.5;

    harness.hover(btc_cx, btc_cy);
    harness.pump_until_idle(40);

    let mut move_step = 0usize;
    suite.measure_us("vhm_hover_move_step_us", 5, 25, 5_000.0, || {
        move_step += 1;
        let dx = if move_step.is_multiple_of(2) {
            12.0
        } else {
            -12.0
        };
        let dy = if move_step.is_multiple_of(3) {
            8.0
        } else {
            -8.0
        };
        harness.headless.inject_input(
            harness.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(btc_cx + dx), px(btc_cy + dy)),
                modifiers: Modifiers::empty(),
            },
        );
        let out = harness.pump_frame(16.6);
        black_box(out.did_layout);
    });

    let mut switch_step = 0usize;
    suite.measure_us("vhm_hover_tile_switch_step_us", 5, 25, 6_000.0, || {
        switch_step += 1;
        let (tx, ty) = if switch_step.is_multiple_of(2) {
            (btc_cx, btc_cy)
        } else {
            (eth_cx, eth_cy)
        };
        harness.headless.inject_input(
            harness.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(tx), px(ty)),
                modifiers: Modifiers::empty(),
            },
        );
        let out = harness.pump_frame(16.6);
        black_box(out.did_layout);
    });

    harness
        .headless
        .inject_input(harness.win, InputKind::PointerLeave);
    harness.pump_until_idle(40);

    let cd_box =
        find_node_by_a11y(harness.window(), accesskit::Role::Status, "").expect("countdown box");
    let cd_text = harness.window().children(cd_box.id)[0];
    let mut cd_seq = 0u64;
    suite.measure_us("vhm_countdown_tick_step_us", 3, 21, 3_000.0, || {
        cd_seq += 1;
        let ms = ((59 - (cd_seq % 50)) * 1_000) as i64;
        let label = format_countdown(ms);
        {
            let win = harness.headless.window_mut(harness.win).expect("window");
            win.set_text_paint_only(cd_text, label.clone());
            win.set_a11y_label(cd_box.id, label.clone());
            win.set_a11y_value(cd_box.id, Some(label));
        }
        let out = harness.pump_frame(16.6);
        black_box(out.did_layout);
    });

    suite.finish();
}
