use std::{
    sync::{Arc, Mutex},
    time::Duration,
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
        Ticker, TimeFrame, TradeSide,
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
    event::{InputKind, Modifiers, ScrollDelta, ScrollPhase},
    headless::HeadlessBackend,
    math::{LogicalPoint, LogicalSize, px},
};
use widget::{
    contract::Widget,
    headless::harness::WidgetHarness,
    instrument_tabs::InstrumentTabsConfig,
    persistence::{PaneId, VersionedWidgetConfig},
    registry::WidgetRegistry,
};
use widget_market_trades::{
    config::{MarketTradesDisplayMode, MarketTradesTabConfig},
    engine::StreamLane,
    widget::MarketTradesWidget,
};

fn dec(s: &str) -> Decimal {
    parse_decimal(s).expect("decimal")
}

fn ts(ms: i64) -> UnixMillis {
    UnixMillis::new(ms).expect("ts")
}

fn make_history(count: usize) -> Vec<MarketTrade> {
    let mut out = Vec::with_capacity(count);
    for i in 1..=count as u64 {
        let bucket = i / 3;
        let price = Decimal::new(6_800_000 + (bucket % 40) as i64 * 10, 2);
        let qty = Decimal::new(50 + ((i * 37) % 850) as i64, 3);
        let side = if i.is_multiple_of(2) {
            TradeSide::Buy
        } else {
            TradeSide::Sell
        };
        out.push(MarketTrade {
            id: i,
            timestamp: ts(1_700_000_000_000 + (bucket as i64) * 120 + ((i % 3) as i64) * 15),
            side,
            price,
            quantity: qty,
        });
    }
    out
}

struct InvariantTradeHub {
    inner: InMemoryMarketHub,
    history: Vec<MarketTrade>,
    producer: Mutex<Option<StreamProducer<MarketTrade>>>,
}

impl InvariantTradeHub {
    fn new(listing: ListingKey, history: Vec<MarketTrade>) -> Self {
        let inner = InMemoryMarketHub::new();
        let route = listing.route.clone();
        let caps = CapabilitySet::EMPTY.with(CapabilityId::MarketTrade);
        let scope = ScopeDescriptor {
            route,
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
        Self {
            inner,
            history,
            producer: Mutex::new(None),
        }
    }

    fn push_trade(&self, trade: MarketTrade) {
        if let Some(prod) = self.producer.lock().unwrap().as_ref() {
            let _ = prod.try_push(trade);
        }
    }
}

impl CatalogReader for InvariantTradeHub {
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

impl MarketDataSource for InvariantTradeHub {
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
        _listing: ListingKey,
        _limit: usize,
    ) -> BoxFuture<'_, Result<Vec<MarketTrade>, MarketError>> {
        let hist = self.history.clone();
        Box::pin(async move { Ok(hist) })
    }
    fn subscribe_trades(
        &self,
        _listing: ListingKey,
    ) -> BoxFuture<'_, Result<DataStream<MarketTrade>, MarketError>> {
        let (prod, stream) = data_stream_channel(512);
        *self.producer.lock().unwrap() = Some(prod);
        Box::pin(async move { Ok(stream) })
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
fn market_trades_structural_perf_invariants() {
    let route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let listing = ListingKey::new(route, "BTC/USDT");
    let hub = Arc::new(InvariantTradeHub::new(listing, make_history(500)));
    let sel = InstrumentSelection::new(ListingKey::new(
        VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT),
        "BTC/USDT",
    ));
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<MarketTradesWidget>()
        .expect("register market_trade");
    let pane_id = PaneId::generate();
    let tabs_cfg =
        InstrumentTabsConfig::single_with_config(Some(sel), MarketTradesTabConfig::default());
    let pane = widget::persistence::PaneSpec {
        id: pane_id,
        content: widget::persistence::PaneContentSpec::Widget {
            widget_id: SmolStr::new(MarketTradesWidget::DESCRIPTOR.id.as_str()),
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
            name: SmolStr::new_static("PerfMarketTradesInvariants"),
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
        h.visible_texts().iter().any(|t| t.contains("6800"))
    });
    harness.pump_until_idle(80);

    let draw_calls = harness.window().last_render_stats().draw_calls as u64;
    assert!(
        draw_calls > 0 && draw_calls <= 32,
        "market_trades_draw_calls_bounded failed: actual={draw_calls} limit=32"
    );

    let mut non_idle = 0u64;
    for _ in 0..10 {
        let out = harness.pump_frame(16.6);
        if !out.idle {
            non_idle += 1;
        }
    }
    assert_eq!(non_idle, 0, "market_trades_idle_frames_zero_redraw failed");

    let baseline_nodes = harness.dom_nodes().len();
    let mut live_id = 10_000_u64;
    let mut live_ts = 1_700_010_000_000_i64;
    let mut live_max_churn = 0u64;
    let mut live_layouts = 0u64;
    for _ in 0..24 {
        for _ in 0..4 {
            live_id += 1;
            live_ts += 20;
            hub.push_trade(MarketTrade {
                id: live_id,
                timestamp: ts(live_ts),
                side: if live_id.is_multiple_of(2) {
                    TradeSide::Buy
                } else {
                    TradeSide::Sell
                },
                price: Decimal::new(6_810_000 + (live_id % 20) as i64, 2),
                quantity: Decimal::new(150 + (live_id % 700) as i64, 3),
            });
        }
        let out = harness.pump_frame(16.6);
        if out.did_layout {
            live_layouts += 1;
        }
        let cur = harness.dom_nodes().len();
        live_max_churn = live_max_churn.max(cur.abs_diff(baseline_nodes) as u64);
    }
    assert_eq!(
        live_max_churn, 0,
        "market_trades_live_batch_zero_node_churn failed"
    );
    assert_eq!(
        live_layouts, 0,
        "market_trades_live_batch_zero_layout failed"
    );

    live_id += 1;
    live_ts += 50;
    hub.push_trade(MarketTrade {
        id: live_id,
        timestamp: ts(live_ts),
        side: TradeSide::Buy,
        price: dec("68250.50"),
        quantity: dec("4.500"),
    });
    let _ = harness.pump_frame(16.6);
    let _ = harness.pump_frame(16.6);

    let rebuilds_before_anim = harness.headless.batch_rebuilds(harness.win);
    let mut anim_paint_or_layout = 0u64;
    for _ in 0..8 {
        let out = harness.pump_frame(16.6);
        if !out.idle && (out.did_paint || out.did_layout || !out.motion_only_update) {
            anim_paint_or_layout += 1;
        }
    }
    let anim_rebuilds = harness
        .headless
        .batch_rebuilds(harness.win)
        .saturating_sub(rebuilds_before_anim);
    assert_eq!(
        anim_paint_or_layout + anim_rebuilds,
        0,
        "market_trades_anim_motion_only_zero_paint failed"
    );

    harness.pump_until_idle(80);

    let slot_rect = {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<MarketTradesWidget>(&harness.primary_pane)
            .expect("market_trade widget");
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
        let cur = harness.dom_nodes().len();
        scroll_max_churn = scroll_max_churn.max(cur.abs_diff(nodes_before_scroll) as u64);
    }
    assert_eq!(
        scroll_max_churn, 0,
        "market_trades_scroll_zero_node_churn failed"
    );
    assert_eq!(scroll_layouts, 0, "market_trades_scroll_zero_layout failed");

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
    for step in 1..=24usize {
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
        let cur = harness.dom_nodes().len();
        hover_max_churn = hover_max_churn.max(cur.abs_diff(nodes_before_hover) as u64);
    }
    harness.hover(4.0, 4.0);
    harness.pump_until_idle(60);
    hover_max_churn += harness.dom_nodes().len().abs_diff(nodes_idle_before_hover) as u64;
    assert_eq!(
        hover_max_churn, 0,
        "market_trades_hover_zero_node_churn failed"
    );
    assert_eq!(hover_layouts, 0, "market_trades_hover_zero_layout failed");

    let split_btn_rect = {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<MarketTradesWidget>(&harness.primary_pane)
            .expect("market_trade widget");
        harness.rect_of(w.mode_button_node(MarketTradesDisplayMode::Split))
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
        live_id += 1;
        live_ts += 20;
        hub.push_trade(MarketTrade {
            id: live_id,
            timestamp: ts(live_ts),
            side: TradeSide::Buy,
            price: dec("68300.10"),
            quantity: dec("1.200"),
        });
        live_id += 1;
        live_ts += 5;
        hub.push_trade(MarketTrade {
            id: live_id,
            timestamp: ts(live_ts),
            side: TradeSide::Sell,
            price: dec("68299.90"),
            quantity: dec("0.850"),
        });
        let out = harness.pump_frame(16.6);
        if out.did_layout {
            split_live_layouts += 1;
        }
        let cur = harness.dom_nodes().len();
        split_live_churn = split_live_churn.max(cur.abs_diff(split_baseline_nodes) as u64);
    }
    assert_eq!(
        split_live_layouts + split_live_churn,
        0,
        "market_trades_split_live_zero_layout failed"
    );
}
