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
};
use widget::{
    contract::Widget,
    headless::harness::WidgetHarness,
    instrument_tabs::InstrumentTabsConfig,
    persistence::{PaneId, VersionedWidgetConfig},
    registry::WidgetRegistry,
};
use widget_order_book::{book::BookSide, config::OrderBookTabConfig, widget::OrderBookWidget};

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

struct InvariantOrderBookHub {
    inner: InMemoryMarketHub,
    snapshot: OrderBookSnapshot,
    producer: Mutex<Option<StreamProducer<OrderBookUpdate>>>,
}

impl InvariantOrderBookHub {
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

impl CatalogReader for InvariantOrderBookHub {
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

impl MarketDataSource for InvariantOrderBookHub {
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

fn spawn_harness(
    listing: &ListingKey,
    snapshot: OrderBookSnapshot,
) -> (Arc<InvariantOrderBookHub>, WidgetHarness) {
    let hub = Arc::new(InvariantOrderBookHub::new(listing.clone(), snapshot));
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
            name: SmolStr::new_static("PerfOrderBookInvariants"),
            layout: widget::persistence::WorkspaceLayout::Pane { pane },
        }],
        widget_defaults: Default::default(),
    };
    let hub_setup = Arc::clone(&hub);
    let harness = WidgetHarness::for_workspace(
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
    (hub, harness)
}

#[test]
fn order_book_structural_perf_invariants() {
    let route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let listing = ListingKey::new(route, "BTC/USDT");
    let snap_5k = make_depth_snapshot(listing.clone(), 5_000, 100);
    let (hub, mut harness) = spawn_harness(&listing, snap_5k);

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("50000.01"))
    });
    harness.pump_until_idle(80);

    let draw_calls = harness.window().last_render_stats().draw_calls as u64;
    assert!(
        draw_calls > 0 && draw_calls <= 35,
        "order_book_draw_calls_bounded failed: actual={draw_calls} limit=35"
    );

    let mut non_idle = 0u64;
    for _ in 0..10 {
        let out = harness.pump_frame(16.6);
        if !out.idle {
            non_idle += 1;
        }
    }
    assert_eq!(non_idle, 0, "order_book_idle_frames_zero_redraw failed");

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
    for _ in 0..24 {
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
    }
    let toolbar_rebuilds_delta = harness
        .manager
        .stage()
        .pane_widget_ref::<OrderBookWidget>(&harness.primary_pane)
        .expect("order book widget")
        .toolbar_rebuilds()
        .saturating_sub(toolbar_rebuilds_before);
    assert_eq!(
        toolbar_rebuilds_delta, 0,
        "order_book_live_jitter_zero_toolbar_rebuild failed"
    );
    assert_eq!(
        delta_max_churn, 0,
        "order_book_live_delta_zero_node_churn failed"
    );
    assert_eq!(delta_layouts, 0, "order_book_live_delta_zero_layout failed");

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
        "order_book_anim_motion_only_zero_paint failed"
    );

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
    for step in 1..=24usize {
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
        "order_book_hover_zero_node_churn failed"
    );
    assert_eq!(hover_layouts, 0, "order_book_hover_zero_layout failed");

    let thin_snap = make_depth_snapshot(listing.clone(), 100, 1);
    let (thin_hub, mut thin_harness) = spawn_harness(&listing, thin_snap);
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
    assert_eq!(
        thin_rebuilds_delta, 0,
        "order_book_thin_depth_hysteresis_zero_toolbar_rebuild failed"
    );
}
