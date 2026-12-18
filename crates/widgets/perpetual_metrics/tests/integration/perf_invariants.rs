use std::{sync::Arc, time::Duration};

use data_core::{
    decimal::{Decimal, parse_decimal},
    download::BoxFuture,
    stream::DataStream,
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
        BINANCE_USD_M_PERP, CapabilityId, CapabilitySet, ScopeDescriptor, VenueId, VenueRoute,
    },
};
use smol_str::SmolStr;
use ui::{
    event::{InputKind, Modifiers, PointerButton},
    headless::HeadlessBackend,
    math::{LogicalPoint, LogicalSize, px},
    theme::MarketColorScheme,
};
use widget::{
    contract::Widget,
    headless::{assertions::find_node_by_a11y, harness::WidgetHarness},
    instrument_tabs::InstrumentTabsConfig,
    persistence::{
        PaneContentSpec, PaneId, PaneSpec, VersionedWidgetConfig, WORKSPACES_SCHEMA_VERSION,
        WorkspaceEntry, WorkspaceId, WorkspaceLayout, WorkspacesDocument,
    },
    registry::WidgetRegistry,
};
use widget_perpetual_metrics::{
    config::{OpenInterestTabConfig, OpenInterestUnit, StatisticsViewMode},
    widget::OpenInterestWidget,
};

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

struct InvariantStatsHub {
    inner: InMemoryMarketHub,
}

impl InvariantStatsHub {
    fn new(oi: Vec<OpenInterestPoint>, candles: Vec<Candle>) -> (Arc<Self>, ListingKey) {
        let inner = InMemoryMarketHub::new();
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

impl CatalogReader for InvariantStatsHub {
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

impl MarketDataSource for InvariantStatsHub {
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
fn perpetual_metrics_structural_invariants() {
    let oi_500 = make_oi_500();
    let candles_500 = make_candles_500();
    let (hub, listing) = InvariantStatsHub::new(oi_500, candles_500);
    let sel = InstrumentSelection::new(listing);
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<OpenInterestWidget>()
        .expect("register oi");
    let pane_id = PaneId::generate();
    let tabs_cfg = InstrumentTabsConfig::single_with_config(
        Some(sel),
        OpenInterestTabConfig {
            timeframe: market_model::market::StatisticsTimeFrame::Minute5,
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
    let mut harness = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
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
    assert_eq!(non_idle, 0, "perpetual_metrics_idle_zero_redraw");

    let canvas = find_node_by_a11y(
        harness.window(),
        accesskit::Role::Canvas,
        "Perpetual metrics chart",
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
    for h_step in 1..=25usize {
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
    }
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
    assert_eq!(hover_churn, 0, "perpetual_metrics_hover_zero_node_churn");
    assert_eq!(
        hover_base_rebuilds, 0,
        "perpetual_metrics_hover_zero_base_rebuilds"
    );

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
    assert_eq!(
        cd_node_churn, 0,
        "perpetual_metrics_countdown_zero_node_churn"
    );
    assert_eq!(
        cd_base_rebuilds, 0,
        "perpetual_metrics_countdown_zero_base_rebuilds"
    );

    let zp_nodes_before = harness.dom_nodes().len();
    let mut zp_churn = 0u64;
    for zp_step in 1..=15usize {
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
    }
    harness.double_click(
        canvas.x + canvas.width * 0.5,
        canvas.y + canvas.height + 12.0,
    );
    harness.pump_until_idle(30);
    zp_churn = zp_churn.max(harness.dom_nodes().len().abs_diff(zp_nodes_before) as u64);
    assert_eq!(zp_churn, 0, "perpetual_metrics_zoom_pan_zero_node_churn");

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
    assert_eq!(
        toggle_churn, 0,
        "perpetual_metrics_mode_price_toggle_zero_node_churn"
    );

    let resize_nodes_before = harness.dom_nodes().len();
    let mut resize_churn = 0u64;
    for next_w in [1040.0f32, 820.0, 640.0, 340.0, 1280.0] {
        harness.resize(next_w, 800.0);
        harness.pump_frames(2, 16.6);
        resize_churn =
            resize_churn.max(harness.dom_nodes().len().abs_diff(resize_nodes_before) as u64);
    }
    assert_eq!(resize_churn, 0, "perpetual_metrics_resize_zero_node_churn");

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
    assert_eq!(
        toolbar_rebuilds, 0,
        "perpetual_metrics_toolbar_zero_runtime_rebuilds"
    );

    let _ = OpenInterestUnit::from_index(0);
}
