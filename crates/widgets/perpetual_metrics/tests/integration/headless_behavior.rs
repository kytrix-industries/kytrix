use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use data_core::{
    decimal::{Decimal, parse_decimal},
    download::BoxFuture,
    stream::DataStream,
    time::UnixMillis,
};
use market_model::{
    error::{MarketError, VenueLoadState},
    instrument::{
        CatalogSnapshot, Instrument, InstrumentSelection, ListingInfo, ListingKey, ListingStatus,
        QuantityKind,
    },
    market::{
        Adjustment, Candle, CandleQuery, ForceOrder, LongShortRatioPoint, MarketTrade,
        OpenInterestPoint, OrderBookSnapshot, OrderBookUpdate, StatisticsTimeFrame, StatsQuery,
        TakerVolumePoint, Ticker, TimeFrame,
    },
    memory::InMemoryMarketHub,
    ports::{CatalogReader, MarketDataSource, VenueDirectory},
    prediction::{
        PredictionEventDetail, PredictionEventRef, PredictionEventsPage, PredictionEventsQuery,
        PredictionLegRef, PredictionOrderBook, PredictionOrderBookUpdate, PredictionRange,
        PredictionSeries,
    },
    venue::{
        BINANCE_USD_M_PERP, CapabilityId, CapabilitySet, OKX_SWAP, ScopeDescriptor, VenueId,
        VenueMask, VenueRoute,
    },
};
use smol_str::SmolStr;
use time::UtcOffset;
use tokio::sync::{Notify, mpsc};
use tokio_util::sync::CancellationToken;
use ui::{
    event::{InputKind, Modifiers, PointerButton},
    headless::HeadlessBackend,
    math::{LogicalPoint, LogicalSize, px},
    runtime::types::Dispatcher,
    theme::MarketColorScheme,
    tree::NodeId,
};
use widget::{
    async_bridge::WidgetChannel,
    contract::Widget,
    descriptor::InstrumentKindFilter,
    headless::{
        assertions::{
            assert_contained_within, assert_no_visible_text_overlap, assert_non_zero_area,
            assert_region_changed, assert_region_non_uniform, find_node_by_a11y, find_node_by_text,
        },
        harness::WidgetHarness,
    },
    instrument_tabs::{InstrumentTabEntry, InstrumentTabsConfig},
    persistence::{
        PaneContentSpec, PaneId, PaneSpec, SplitOrientation, SplitRatio, TabId,
        VersionedWidgetConfig, WORKSPACES_SCHEMA_VERSION, WorkspaceEntry, WorkspaceId,
        WorkspaceLayout, WorkspacesDocument,
    },
    registry::WidgetRegistry,
    services::{InstrumentPickerPurpose, VenueHostRequest},
};
use widget_perpetual_metrics::{
    config::{
        LongShortRatioTabConfig, OpenInterestTabConfig, OpenInterestUnit, TakerVolumeTabConfig,
    },
    model::{FETCH_LIMIT, MetricKind},
    sync::{PollCommand, PollEvent, PollParams, run_statistics_poller},
    widget::{
        LongShortAccountRatioWidget, OpenInterestWidget, TakerVolumeWidget,
        TopTraderAccountRatioWidget, TopTraderPositionRatioWidget,
    },
};

fn dec(v: f64) -> Decimal {
    parse_decimal(&format!("{v:.4}")).expect("decimal")
}

fn ts(ms: i64) -> UnixMillis {
    UnixMillis::new(ms).expect("ts")
}

fn perp_route() -> VenueRoute {
    VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP)
}

fn btc_perp_instrument() -> Instrument {
    Instrument::Perpetual {
        base: SmolStr::new_static("BTC"),
        quote: SmolStr::new_static("USDT"),
        settle: SmolStr::new_static("USDT"),
    }
}

fn make_oi_points(count: usize, with_notional: bool) -> Vec<OpenInterestPoint> {
    let base = 1_700_000_000_000i64;
    (0..count)
        .map(|i| {
            let qty = 10_000.0 + ((i as f64) * 0.2).sin() * 1_500.0 + (i as f64) * 25.0;
            let notional = with_notional.then(|| dec(qty * 40_000.0));
            OpenInterestPoint {
                timestamp: ts(base + (i as i64) * 300_000),
                quantity: dec(qty),
                notional,
            }
        })
        .collect()
}

fn make_ratio_points(count: usize) -> Vec<LongShortRatioPoint> {
    let base = 1_700_000_000_000i64;
    (0..count)
        .map(|i| {
            let ratio = 1.0 + ((i as f64) * 0.28).sin() * 0.45;
            LongShortRatioPoint {
                timestamp: ts(base + (i as i64) * 300_000),
                ratio: dec(ratio.max(0.25)),
            }
        })
        .collect()
}

fn make_taker_points(count: usize) -> Vec<TakerVolumePoint> {
    let base = 1_700_000_000_000i64;
    (0..count)
        .map(|i| {
            let wave = ((i as f64) * 0.31).sin();
            let buy = 500.0 + wave * 280.0 + (i % 7) as f64 * 25.0;
            let sell = 480.0 - wave * 240.0 + (i % 5) as f64 * 20.0;
            TakerVolumePoint {
                timestamp: ts(base + (i as i64) * 300_000),
                buy_volume: dec(buy.max(50.0)),
                sell_volume: dec(sell.max(50.0)),
            }
        })
        .collect()
}

fn make_candles(count: usize) -> Vec<Candle> {
    let base = 1_700_000_000_000i64;
    let mut price = 40_000.0f64;
    (0..count)
        .map(|i| {
            let close = (price + ((i as f64) * 0.25).sin() * 350.0 + 40.0).max(1_000.0);
            let open = price;
            let high = open.max(close) + 120.0;
            let low = (open.min(close) - 100.0).max(500.0);
            price = close;
            Candle {
                open_time: ts(base + (i as i64) * 300_000),
                open: dec(open),
                high: dec(high),
                low: dec(low),
                close: dec(close),
                volume: dec(1200.0),
                quote_volume: dec(1200.0 * close),
                is_closed: true,
            }
        })
        .collect()
}

struct SpyMarketHub {
    inner: InMemoryMarketHub,
    stats_queries: Mutex<Vec<StatsQuery>>,
    candle_queries: Mutex<Vec<CandleQuery>>,
    candles_error: Mutex<Option<MarketError>>,
}

impl SpyMarketHub {
    fn new(with_notional: bool) -> (Arc<Self>, ListingKey) {
        let inner = InMemoryMarketHub::new();
        let route = perp_route();
        let inst = btc_perp_instrument();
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
            st.open_interest
                .insert(listing.clone(), Ok(make_oi_points(120, with_notional)));
            st.top_trader_account_ratio
                .insert(listing.clone(), Ok(make_ratio_points(120)));
            st.top_trader_position_ratio
                .insert(listing.clone(), Ok(make_ratio_points(120)));
            st.long_short_account_ratio
                .insert(listing.clone(), Ok(make_ratio_points(120)));
            st.taker_volume
                .insert(listing.clone(), Ok(make_taker_points(120)));
            st.candles.insert(listing.clone(), Ok(make_candles(120)));
        }
        (
            Arc::new(Self {
                inner,
                stats_queries: Mutex::new(Vec::new()),
                candle_queries: Mutex::new(Vec::new()),
                candles_error: Mutex::new(None),
            }),
            listing,
        )
    }

    fn stats_calls(&self) -> usize {
        self.stats_queries.lock().unwrap().len()
    }

    fn last_stats_query(&self) -> Option<StatsQuery> {
        self.stats_queries.lock().unwrap().last().cloned()
    }

    fn candle_calls(&self) -> usize {
        self.candle_queries.lock().unwrap().len()
    }

    fn last_candle_query(&self) -> Option<CandleQuery> {
        self.candle_queries.lock().unwrap().last().cloned()
    }

    fn set_candles_error(&self, err: Option<MarketError>) {
        *self.candles_error.lock().unwrap() = err;
    }
}

impl CatalogReader for SpyMarketHub {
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

impl MarketDataSource for SpyMarketHub {
    fn candles(&self, query: CandleQuery) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
        self.candle_queries.lock().unwrap().push(query.clone());
        if let Some(err) = self.candles_error.lock().unwrap().clone() {
            return Box::pin(async move { Err(err) });
        }
        self.inner.candles(query)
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
        self.stats_queries.lock().unwrap().push(q.clone());
        self.inner.open_interest(q)
    }
    fn top_trader_account_ratio(
        &self,
        q: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        self.stats_queries.lock().unwrap().push(q.clone());
        self.inner.top_trader_account_ratio(q)
    }
    fn top_trader_position_ratio(
        &self,
        q: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        self.stats_queries.lock().unwrap().push(q.clone());
        self.inner.top_trader_position_ratio(q)
    }
    fn long_short_account_ratio(
        &self,
        q: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        self.stats_queries.lock().unwrap().push(q.clone());
        self.inner.long_short_account_ratio(q)
    }
    fn taker_volume(
        &self,
        q: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<TakerVolumePoint>, MarketError>> {
        self.stats_queries.lock().unwrap().push(q.clone());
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

fn is_descendant_of(window: &ui::app::Window, mut node: NodeId, ancestor: NodeId) -> bool {
    loop {
        if node == ancestor {
            return true;
        }
        let Some(p) = window.parent(node) else {
            return false;
        };
        node = p;
    }
}

fn find_a11y_in_scope(
    window: &ui::app::Window,
    scope: NodeId,
    role: accesskit::Role,
    label_needle: &str,
) -> Option<ui::headless::DomDumpNode> {
    ui::headless::dump_dom_nodes(window).into_iter().find(|n| {
        n.visible
            && n.a11y_role == Some(role)
            && n.a11y_label
                .as_deref()
                .is_some_and(|l| l.contains(label_needle))
            && is_descendant_of(window, n.id, scope)
    })
}

fn is_node_visible(harness: &WidgetHarness, node: NodeId) -> bool {
    harness
        .dom_nodes()
        .into_iter()
        .find(|n| n.id == node)
        .is_some_and(|n| n.visible)
}

fn mount_single_widget<W: Widget>(config: W::Config, hub: Arc<SpyMarketHub>) -> WidgetHarness {
    let hub_setup = Arc::clone(&hub);
    let mut harness = WidgetHarness::for_widget::<W>(
        i18n_locales::catalog::embedded(),
        config,
        move |_, services, _| {
            services.insert::<dyn CatalogReader>(Arc::clone(&hub_setup) as Arc<dyn CatalogReader>);
            services
                .insert::<dyn MarketDataSource>(Arc::clone(&hub_setup) as Arc<dyn MarketDataSource>);
        },
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t == "01:00" || t == "00:59")
    });
    harness.pump_until_idle(60);
    harness
}

fn exercise_widget_end_to_end<W: Widget>(
    config: W::Config,
    hub: Arc<SpyMarketHub>,
    mode_btn_label: &str,
    expected_hud_needle: &str,
) {
    let mut harness = mount_single_widget::<W>(config, Arc::clone(&hub));
    harness.run_standard_ui_gates();
    let img_intl = harness.readback();

    let canvas = find_node_by_a11y(
        harness.window(),
        accesskit::Role::Canvas,
        "Perpetual metrics chart",
    )
    .expect("canvas");
    let canvas_rect = harness.rect_of(canvas.id);
    assert_region_non_uniform(&img_intl, canvas_rect);

    harness.hover(
        canvas.x + canvas.width * 0.45,
        canvas.y + canvas.height * 0.50,
    );
    harness.pump_until_idle(30);
    assert_no_visible_text_overlap(harness.window());
    assert!(
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains(expected_hud_needle)),
        "expected HUD needle {expected_hud_needle:?} in {:?}",
        harness.visible_texts()
    );

    harness.click_text(mode_btn_label);
    harness.pump_until_idle(30);
    assert_no_visible_text_overlap(harness.window());

    harness.click_a11y(accesskit::Role::Button, "Toggle price overlay");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "Price")
    });
    harness.pump_until_idle(30);
    assert_no_visible_text_overlap(harness.window());

    let x_axis_pt = LogicalPoint::new(
        px(canvas.x + canvas.width * 0.5),
        px(canvas.y + canvas.height + 12.0),
    );
    let _ = x_axis_pt;
    let x_axis_rect = {
        let base_chart = harness
            .window()
            .children(canvas.id)
            .into_iter()
            .next()
            .expect("base chart");
        let _ = base_chart;
        ui::math::LogicalRect::new(
            px(canvas.x),
            px(canvas.y + canvas.height + 1.0),
            px(canvas.width),
            px(24.0),
        )
    };
    let before_tz = harness.readback();
    harness.set_time_zone(UtcOffset::from_hms(8, 0, 0).unwrap());
    harness.pump_until_idle(30);
    let after_tz = harness.readback();
    assert_region_changed(&before_tz, &after_tz, x_axis_rect, 0.001);

    let before_scheme = harness.readback();
    harness.set_market_scheme(MarketColorScheme::Asia);
    harness.pump_until_idle(30);
    let after_scheme = harness.readback();
    assert_region_changed(
        &before_scheme,
        &after_scheme,
        harness.rect_of(canvas.id),
        0.002,
    );
}

#[test]
fn all_five_widgets_end_to_end() {
    let (hub_oi, listing) = SpyMarketHub::new(true);
    let sel = InstrumentSelection::new(listing);

    exercise_widget_end_to_end::<OpenInterestWidget>(
        InstrumentTabsConfig::single_with_config(
            Some(sel.clone()),
            OpenInterestTabConfig::default(),
        ),
        hub_oi,
        "USD",
        "Delta",
    );

    let (hub_tta, _) = SpyMarketHub::new(true);
    exercise_widget_end_to_end::<TopTraderAccountRatioWidget>(
        InstrumentTabsConfig::single_with_config(
            Some(sel.clone()),
            LongShortRatioTabConfig::default(),
        ),
        hub_tta,
        "Share",
        "Account Ratio",
    );

    let (hub_ttp, _) = SpyMarketHub::new(true);
    exercise_widget_end_to_end::<TopTraderPositionRatioWidget>(
        InstrumentTabsConfig::single_with_config(
            Some(sel.clone()),
            LongShortRatioTabConfig::default(),
        ),
        hub_ttp,
        "Share",
        "Position Ratio",
    );

    let (hub_lsa, _) = SpyMarketHub::new(true);
    exercise_widget_end_to_end::<LongShortAccountRatioWidget>(
        InstrumentTabsConfig::single_with_config(
            Some(sel.clone()),
            LongShortRatioTabConfig::default(),
        ),
        hub_lsa,
        "Share",
        "Account Ratio",
    );

    let (hub_tv, _) = SpyMarketHub::new(true);
    exercise_widget_end_to_end::<TakerVolumeWidget>(
        InstrumentTabsConfig::single_with_config(Some(sel), TakerVolumeTabConfig::default()),
        hub_tv,
        "Delta & CVD",
        "Buy Volume",
    );
}

#[test]
fn d1_header_toolbar_and_duplicate_symbol_tabs_with_warm_restore() {
    let (hub, listing) = SpyMarketHub::new(true);
    let sel = InstrumentSelection::new(listing);

    let tab_5m = InstrumentTabEntry {
        id: TabId::generate(),
        selection: Some(sel.clone()),
        pinned: true,
        config: OpenInterestTabConfig {
            timeframe: StatisticsTimeFrame::Minute5,
            mode: OpenInterestUnit::Coin,
            show_price_overlay: false,
        },
    };
    let tab_1h = InstrumentTabEntry {
        id: TabId::generate(),
        selection: Some(sel),
        pinned: true,
        config: OpenInterestTabConfig {
            timeframe: StatisticsTimeFrame::Hour1,
            mode: OpenInterestUnit::Usd,
            show_price_overlay: true,
        },
    };
    let tab0_id = tab_5m.id.clone();
    let tab1_id = tab_1h.id.clone();
    let tabs_cfg = InstrumentTabsConfig::from_tabs(vec![tab_5m, tab_1h], 0);

    let mut harness = mount_single_widget::<OpenInterestWidget>(tabs_cfg, Arc::clone(&hub));

    let chrome = harness
        .manager
        .stage()
        .pane_chrome_nodes(&harness.primary_pane)
        .expect("pane chrome");
    let header_children = harness.window().children(chrome.header_slot);
    let tab_strip_root = harness
        .manager
        .stage()
        .pane_widget_ref::<OpenInterestWidget>(&harness.primary_pane)
        .expect("oi widget")
        .tab_strip()
        .root();
    assert_eq!(header_children, vec![tab_strip_root]);

    let header_texts: Vec<String> = harness
        .dom_nodes()
        .into_iter()
        .filter(|n| n.visible && is_descendant_of(harness.window(), n.id, chrome.header_slot))
        .filter_map(|n| n.text)
        .collect();
    assert!(header_texts.iter().any(|t| t == "BTC/USDT:USDT · 5m"));
    assert!(header_texts.iter().any(|t| t == "BTC/USDT:USDT · 1h"));
    assert!(!header_texts.iter().any(|t| t == "01:00" || t == "Coin"));

    let toolbar_node = harness
        .manager
        .stage()
        .pane_widget_ref::<OpenInterestWidget>(&harness.primary_pane)
        .expect("oi widget")
        .top_toolbar_node();
    let toolbar_rect = harness.rect_of(toolbar_node);
    assert!((toolbar_rect.size.height.value() - 32.0).abs() < 0.5);

    let canvas = find_node_by_a11y(
        harness.window(),
        accesskit::Role::Canvas,
        "Perpetual metrics chart",
    )
    .expect("canvas");
    harness.wheel_px(
        canvas.x + canvas.width * 0.5,
        canvas.y + canvas.height * 0.5,
        0.0,
        -120.0,
        Modifiers::empty(),
    );
    harness.drag(
        (
            canvas.x + canvas.width * 0.3,
            canvas.y + canvas.height * 0.5,
        ),
        (
            canvas.x + canvas.width * 0.7,
            canvas.y + canvas.height * 0.5,
        ),
        4,
    );
    harness.pump_until_idle(30);
    let tab0_vp_after_pan = harness
        .manager
        .stage()
        .pane_widget_ref::<OpenInterestWidget>(&harness.primary_pane)
        .expect("oi widget")
        .viewport();
    assert!(tab0_vp_after_pan.custom_zoom);
    assert!(tab0_vp_after_pan.right_offset > 1.0);

    harness.click_text("BTC/USDT:USDT · 1h");
    harness.pump_until(Duration::from_secs(3), |h| {
        let w = h
            .manager
            .stage()
            .pane_widget_ref::<OpenInterestWidget>(&h.primary_pane)
            .expect("oi widget");
        w.tabs().active_tab().is_some_and(|t| t.id == tab1_id) && w.has_price_overlay_data()
    });
    harness.pump_until_idle(30);
    {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<OpenInterestWidget>(&harness.primary_pane)
            .expect("oi widget");
        assert_eq!(w.effective_mode(), OpenInterestUnit::Usd);
        assert_eq!(w.viewport().visible_bars, 60.0);
        assert_eq!(w.viewport().right_offset, 0.0);
        assert!(is_node_visible(&harness, w.left_axis_col_node()));
    }

    harness.click_text("BTC/USDT:USDT · 5m");
    harness.pump_frame(16.6);
    {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<OpenInterestWidget>(&harness.primary_pane)
            .expect("oi widget");
        assert_eq!(w.tabs().active_tab().map(|t| &t.id), Some(&tab0_id));
        assert_eq!(w.effective_mode(), OpenInterestUnit::Coin);
        assert!(!is_node_visible(&harness, w.left_axis_col_node()));
        assert!((w.viewport().visible_bars - tab0_vp_after_pan.visible_bars).abs() < 1e-4);
        assert!((w.viewport().right_offset - tab0_vp_after_pan.right_offset).abs() <= 0.51);
    }

    harness.click_a11y(accesskit::Role::ComboBox, "Statistics interval");
    harness.pump_frames(2, 16.6);
    harness.click_a11y(accesskit::Role::ListBoxOption, "15m");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "BTC/USDT:USDT · 15m")
    });
}

#[test]
fn d2_fetch_limit_zoom_pan_jump_latest_and_xaxis_reset() {
    let (hub, listing) = SpyMarketHub::new(true);
    let sel = InstrumentSelection::new(listing);
    let mut harness = mount_single_widget::<OpenInterestWidget>(
        InstrumentTabsConfig::single_with_config(Some(sel), OpenInterestTabConfig::default()),
        Arc::clone(&hub),
    );

    let last_q = hub.last_stats_query().expect("stats query");
    assert_eq!(last_q.limit, FETCH_LIMIT);
    assert_eq!(last_q.limit, 500);

    let canvas = find_node_by_a11y(
        harness.window(),
        accesskit::Role::Canvas,
        "Perpetual metrics chart",
    )
    .expect("canvas");
    let canvas_rect = harness.rect_of(canvas.id);

    let jump_node = harness
        .manager
        .stage()
        .pane_widget_ref::<OpenInterestWidget>(&harness.primary_pane)
        .expect("oi widget")
        .jump_latest_node();
    assert!(!is_node_visible(&harness, jump_node));

    let img_before_zoom = harness.readback();
    harness.wheel_px(
        canvas.x + canvas.width * 0.5,
        canvas.y + canvas.height * 0.5,
        0.0,
        -120.0,
        Modifiers::empty(),
    );
    harness.pump_until_idle(30);
    let img_after_zoom = harness.readback();
    assert_region_changed(&img_before_zoom, &img_after_zoom, canvas_rect, 0.002);
    let vp_zoomed = harness
        .manager
        .stage()
        .pane_widget_ref::<OpenInterestWidget>(&harness.primary_pane)
        .expect("oi widget")
        .viewport();
    assert!(vp_zoomed.visible_bars < 60.0);
    assert!(vp_zoomed.custom_zoom);

    harness.drag(
        (
            canvas.x + canvas.width * 0.25,
            canvas.y + canvas.height * 0.5,
        ),
        (
            canvas.x + canvas.width * 0.75,
            canvas.y + canvas.height * 0.5,
        ),
        4,
    );
    harness.pump_until_idle(30);
    let vp_panned = harness
        .manager
        .stage()
        .pane_widget_ref::<OpenInterestWidget>(&harness.primary_pane)
        .expect("oi widget")
        .viewport();
    assert!(vp_panned.right_offset > 1.0);
    assert!(is_node_visible(&harness, jump_node));
    assert_contained_within(harness.window(), jump_node, canvas.id, 1.0);
    let jump_rect = harness.rect_of(jump_node);
    assert!(
        jump_rect.origin.x.value()
            > canvas_rect.origin.x.value() + canvas_rect.size.width.value() * 0.5
    );
    assert!(
        jump_rect.origin.y.value()
            > canvas_rect.origin.y.value() + canvas_rect.size.height.value() * 0.5
    );

    harness.click_node(jump_node);
    harness.pump_until_idle(30);
    let vp_snapped = harness
        .manager
        .stage()
        .pane_widget_ref::<OpenInterestWidget>(&harness.primary_pane)
        .expect("oi widget")
        .viewport();
    assert!(vp_snapped.is_following_latest());
    assert_eq!(vp_snapped.right_offset, 0.0);
    assert!(!is_node_visible(&harness, jump_node));

    harness.drag(
        (
            canvas.x + canvas.width * 0.25,
            canvas.y + canvas.height * 0.5,
        ),
        (
            canvas.x + canvas.width * 0.65,
            canvas.y + canvas.height * 0.5,
        ),
        4,
    );
    harness.pump_until_idle(30);
    let x_axis_pt_x = canvas.x + canvas.width * 0.5;
    let x_axis_pt_y = canvas.y + canvas.height + 12.0;
    harness.double_click(x_axis_pt_x, x_axis_pt_y);
    harness.pump_until_idle(30);
    let vp_reset = harness
        .manager
        .stage()
        .pane_widget_ref::<OpenInterestWidget>(&harness.primary_pane)
        .expect("oi widget")
        .viewport();
    assert_eq!(vp_reset.visible_bars, 60.0);
    assert_eq!(vp_reset.right_offset, 0.0);
    assert!(!vp_reset.custom_zoom);
}

#[test]
fn d3_price_overlay_lazy_rpc_error_resilience_and_toggle_off() {
    let (hub, listing) = SpyMarketHub::new(true);
    let sel = InstrumentSelection::new(listing);
    let mut harness = mount_single_widget::<OpenInterestWidget>(
        InstrumentTabsConfig::single_with_config(Some(sel), OpenInterestTabConfig::default()),
        Arc::clone(&hub),
    );

    assert_eq!(hub.candle_calls(), 0);
    let left_col = harness
        .manager
        .stage()
        .pane_widget_ref::<OpenInterestWidget>(&harness.primary_pane)
        .expect("oi widget")
        .left_axis_col_node();
    assert!(!is_node_visible(&harness, left_col));

    harness.click_a11y(accesskit::Role::Button, "Toggle price overlay");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "Price")
    });
    harness.pump_until_idle(30);
    assert_eq!(hub.candle_calls(), 1);
    let cq = hub.last_candle_query().expect("candle query");
    assert_eq!(cq.timeframe, TimeFrame::Minute5);
    assert!(cq.start.is_some() && cq.end.is_some());
    assert!(is_node_visible(&harness, left_col));
    assert!(harness.dom_nodes().into_iter().any(|n| n.visible
        && is_descendant_of(harness.window(), n.id, left_col)
        && n.text.as_deref().is_some_and(|t| !t.is_empty())));

    harness.click_a11y(accesskit::Role::Button, "Toggle price overlay");
    harness.pump_until_idle(30);
    assert!(!is_node_visible(&harness, left_col));
    assert!(!harness.visible_texts().iter().any(|t| t == "Price"));

    hub.set_candles_error(Some(MarketError::Timeout));
    harness.click_a11y(accesskit::Role::Button, "Toggle price overlay");
    harness.pump_until(Duration::from_secs(3), |_| hub.candle_calls() == 2);
    harness.pump_until_idle(30);
    assert!(!is_node_visible(&harness, left_col));
    assert!(!harness.visible_texts().iter().any(|t| t == "Retry"));
    assert!(harness.visible_texts().iter().any(|t| t == "Delta"));
}

#[test]
fn d4_d5_d6_metric_modes_missing_notional_and_anchored_cvd() {
    let (hub_no_notional, listing_no_notional) = SpyMarketHub::new(false);
    let sel_no = InstrumentSelection::new(listing_no_notional);
    let mut harness_no = mount_single_widget::<OpenInterestWidget>(
        InstrumentTabsConfig::single_with_config(
            Some(sel_no),
            OpenInterestTabConfig {
                timeframe: StatisticsTimeFrame::Minute5,
                mode: OpenInterestUnit::Usd,
                show_price_overlay: false,
            },
        ),
        hub_no_notional,
    );
    {
        let w = harness_no
            .manager
            .stage()
            .pane_widget_ref::<OpenInterestWidget>(&harness_no.primary_pane)
            .expect("oi widget");
        assert_eq!(w.effective_mode(), OpenInterestUnit::Coin);
    }
    harness_no.click_text("USD");
    harness_no.pump_until_idle(20);
    {
        let w = harness_no
            .manager
            .stage()
            .pane_widget_ref::<OpenInterestWidget>(&harness_no.primary_pane)
            .expect("oi widget");
        assert_eq!(w.effective_mode(), OpenInterestUnit::Coin);
    }

    let (hub_ls, listing_ls) = SpyMarketHub::new(true);
    let sel_ls = InstrumentSelection::new(listing_ls);
    let mut harness_ls = mount_single_widget::<TopTraderAccountRatioWidget>(
        InstrumentTabsConfig::single_with_config(Some(sel_ls), LongShortRatioTabConfig::default()),
        hub_ls,
    );
    let ls_texts = harness_ls.visible_texts();
    assert!(ls_texts.iter().any(|t| t == "Account Ratio"));
    assert!(ls_texts.iter().any(|t| t == "Long Accounts"));
    assert!(ls_texts.iter().any(|t| t == "Short Accounts"));
    assert!(ls_texts.iter().any(|t| t == "Mean"));
    assert!(ls_texts.iter().any(|t| t == "H/L"));
    harness_ls.click_text("Share");
    harness_ls.pump_until_idle(30);
    assert!(harness_ls.visible_texts().iter().any(|t| t == "50%"));

    let (hub_tv, listing_tv) = SpyMarketHub::new(true);
    let sel_tv = InstrumentSelection::new(listing_tv);
    let mut harness_tv = mount_single_widget::<TakerVolumeWidget>(
        InstrumentTabsConfig::single_with_config(Some(sel_tv), TakerVolumeTabConfig::default()),
        hub_tv,
    );
    let tv_left = harness_tv
        .manager
        .stage()
        .pane_widget_ref::<TakerVolumeWidget>(&harness_tv.primary_pane)
        .expect("tv widget")
        .left_axis_col_node();
    assert!(!is_node_visible(&harness_tv, tv_left));

    harness_tv.click_text("Delta & CVD");
    harness_tv.pump_until_idle(30);
    assert!(is_node_visible(&harness_tv, tv_left));

    let cvd_value_at_rest = |h: &WidgetHarness| -> String {
        let dom = h.dom_nodes();
        let cvd_idx = dom
            .iter()
            .position(|n| n.visible && n.text.as_deref() == Some("CVD"))
            .expect("CVD label");
        dom[cvd_idx + 1].text.clone().expect("CVD value text")
    };
    let cvd_latest = cvd_value_at_rest(&harness_tv);

    let canvas = find_node_by_a11y(
        harness_tv.window(),
        accesskit::Role::Canvas,
        "Perpetual metrics chart",
    )
    .expect("canvas");
    harness_tv.drag(
        (
            canvas.x + canvas.width * 0.2,
            canvas.y + canvas.height * 0.5,
        ),
        (
            canvas.x + canvas.width * 0.85,
            canvas.y + canvas.height * 0.5,
        ),
        5,
    );
    harness_tv.pump_until_idle(30);
    let cvd_panned = cvd_value_at_rest(&harness_tv);
    assert_ne!(cvd_latest, cvd_panned);

    harness_tv.click_a11y(accesskit::Role::Button, "Toggle price overlay");
    harness_tv.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "Price")
    });
    harness_tv.pump_until_idle(30);
    assert!(is_node_visible(&harness_tv, tv_left));
}

#[test]
fn d7_d8_d9_d10_hover_split_narrow_countdown_and_manual_refresh() {
    let (hub, listing) = SpyMarketHub::new(true);
    let sel = InstrumentSelection::new(listing);

    let narrow_pane_id = PaneId::generate();
    let wide_pane_id = PaneId::generate();
    let cfg = InstrumentTabsConfig::single_with_config(Some(sel), OpenInterestTabConfig::default());
    let encoded = VersionedWidgetConfig::encode(&cfg).expect("encode");
    let widget_id = SmolStr::new(OpenInterestWidget::DESCRIPTOR.id.as_str());

    let narrow_pane = PaneSpec {
        id: narrow_pane_id.clone(),
        content: PaneContentSpec::Widget {
            widget_id: widget_id.clone(),
            config: Some(encoded.clone()),
        },
        follow_group: None,
    };
    let wide_pane = PaneSpec {
        id: wide_pane_id.clone(),
        content: PaneContentSpec::Widget {
            widget_id,
            config: Some(encoded),
        },
        follow_group: None,
    };
    let ws_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("SplitTest"),
            layout: WorkspaceLayout::Split {
                orientation: SplitOrientation::Horizontal,
                ratio: SplitRatio::new(0.25).expect("ratio"),
                head: Box::new(WorkspaceLayout::Pane { pane: narrow_pane }),
                tail: Box::new(WorkspaceLayout::Pane { pane: wide_pane }),
            },
        }],
        widget_defaults: Default::default(),
    };

    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<OpenInterestWidget>()
        .expect("register oi");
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
    harness.pump_until_idle(60);
    assert_no_visible_text_overlap(harness.window());

    let narrow_container = harness
        .manager
        .stage()
        .pane_container(&narrow_pane_id)
        .expect("narrow container");
    let wide_container = harness
        .manager
        .stage()
        .pane_container(&wide_pane_id)
        .expect("wide container");
    let narrow_rect = harness.rect_of(narrow_container);
    assert!(narrow_rect.size.width.value() < 380.0);

    let narrow_cd = harness
        .manager
        .stage()
        .pane_widget_ref::<OpenInterestWidget>(&narrow_pane_id)
        .expect("narrow widget")
        .countdown_box_node();
    let wide_cd = harness
        .manager
        .stage()
        .pane_widget_ref::<OpenInterestWidget>(&wide_pane_id)
        .expect("wide widget")
        .countdown_box_node();
    assert!(!is_node_visible(&harness, narrow_cd));
    assert!(is_node_visible(&harness, wide_cd));

    let narrow_toolbar = harness
        .manager
        .stage()
        .pane_widget_ref::<OpenInterestWidget>(&narrow_pane_id)
        .expect("narrow widget")
        .top_toolbar_node();
    let usd_btn = find_a11y_in_scope(
        harness.window(),
        narrow_toolbar,
        accesskit::Role::RadioButton,
        "USD",
    )
    .expect("narrow USD radio");
    let tf_btn = find_a11y_in_scope(
        harness.window(),
        narrow_toolbar,
        accesskit::Role::ComboBox,
        "Statistics interval",
    )
    .expect("narrow timeframe select");
    let price_btn = find_a11y_in_scope(
        harness.window(),
        narrow_toolbar,
        accesskit::Role::Button,
        "Toggle price overlay",
    )
    .expect("narrow price button");
    let refresh_btn = find_a11y_in_scope(
        harness.window(),
        narrow_toolbar,
        accesskit::Role::Button,
        "Refresh metrics now",
    )
    .expect("narrow refresh button");

    for id in [usd_btn.id, tf_btn.id, price_btn.id, refresh_btn.id] {
        assert_non_zero_area(harness.window(), id);
        assert_contained_within(harness.window(), id, narrow_container, 1.0);
    }

    harness.click_node(usd_btn.id);
    harness.pump_until_idle(30);
    assert_eq!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<OpenInterestWidget>(&narrow_pane_id)
            .expect("narrow widget")
            .effective_mode(),
        OpenInterestUnit::Usd
    );

    harness.click_node(price_btn.id);
    harness.pump_until_idle(30);

    let wide_canvas = find_a11y_in_scope(
        harness.window(),
        wide_container,
        accesskit::Role::Canvas,
        "Perpetual metrics chart",
    )
    .expect("wide canvas");
    let (base_before_hover, hover_before) = {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<OpenInterestWidget>(&wide_pane_id)
            .expect("wide widget");
        (w.base_scene_builds(), w.hover_updates())
    };
    harness.hover(
        wide_canvas.x + wide_canvas.width * 0.4,
        wide_canvas.y + wide_canvas.height * 0.45,
    );
    harness.pump_until_idle(30);
    let (base_after_hover, hover_after) = {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<OpenInterestWidget>(&wide_pane_id)
            .expect("wide widget");
        (w.base_scene_builds(), w.hover_updates())
    };
    assert_eq!(base_before_hover, base_after_hover);
    assert!(hover_after > hover_before);
    assert_no_visible_text_overlap(harness.window());

    let (base_before_cd, toolbar_before_cd) = {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<OpenInterestWidget>(&wide_pane_id)
            .expect("wide widget");
        (w.base_scene_builds(), w.toolbar_rebuilds())
    };
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t == "00:59" || t == "00:58")
    });
    let (base_after_cd, toolbar_after_cd) = {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<OpenInterestWidget>(&wide_pane_id)
            .expect("wide widget");
        (w.base_scene_builds(), w.toolbar_rebuilds())
    };
    assert_eq!(base_before_cd, base_after_cd);
    assert_eq!(toolbar_before_cd, toolbar_after_cd);

    let calls_before_refresh = hub.stats_calls();
    harness.click_node(refresh_btn.id);
    harness.pump_until(Duration::from_secs(3), |_| {
        hub.stats_calls() > calls_before_refresh
    });
    harness.pump_until_idle(30);
    assert_no_visible_text_overlap(harness.window());
}

#[test]
fn wide_canvas_click_and_select_placeholder_renders_cleanly() {
    let (hub, _) = SpyMarketHub::new(true);
    let hub_setup = Arc::clone(&hub);
    let mut harness = WidgetHarness::for_widget::<OpenInterestWidget>(
        i18n_locales::catalog::embedded(),
        InstrumentTabsConfig::empty(),
        move |_, services, _| {
            services.insert::<dyn CatalogReader>(Arc::clone(&hub_setup) as Arc<dyn CatalogReader>);
            services.insert::<dyn MarketDataSource>(
                Arc::clone(&hub_setup) as Arc<dyn MarketDataSource>,
            );
        },
    );
    harness.pump_until_idle(30);
    assert!(
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("Select instrument"))
    );
    assert_no_visible_text_overlap(harness.window());
    let img = harness.readback();
    let _ = find_node_by_text(harness.window(), "Select instrument");
    assert_region_non_uniform(
        &img,
        harness.rect_of(
            harness
                .manager
                .stage()
                .pane_container(&harness.primary_pane)
                .unwrap(),
        ),
    );
    let _ = LogicalPoint::new(px(0.0), px(0.0));
}

struct GatedMarketHub {
    inner: Arc<SpyMarketHub>,
    stats_gate: Arc<Notify>,
    delay_stats: AtomicBool,
    candles_gate: Arc<Notify>,
    delay_candles: AtomicBool,
    candles_calls: AtomicUsize,
}

impl GatedMarketHub {
    fn new() -> (Arc<Self>, ListingKey) {
        let (inner, listing) = SpyMarketHub::new(true);
        (
            Arc::new(Self {
                inner,
                stats_gate: Arc::new(Notify::new()),
                delay_stats: AtomicBool::new(false),
                candles_gate: Arc::new(Notify::new()),
                delay_candles: AtomicBool::new(false),
                candles_calls: AtomicUsize::new(0),
            }),
            listing,
        )
    }
}

impl CatalogReader for GatedMarketHub {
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

impl MarketDataSource for GatedMarketHub {
    fn candles(&self, query: CandleQuery) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
        self.candles_calls.fetch_add(1, Ordering::SeqCst);
        let delay = self.delay_candles.load(Ordering::SeqCst);
        let gate = Arc::clone(&self.candles_gate);
        Box::pin(async move {
            if delay {
                gate.notified().await;
            }
            self.inner.candles(query).await
        })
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
        let delay = self.delay_stats.load(Ordering::SeqCst);
        let gate = Arc::clone(&self.stats_gate);
        Box::pin(async move {
            if delay {
                gate.notified().await;
            }
            self.inner.open_interest(q).await
        })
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

fn inject_primary_click(harness: &mut WidgetHarness, x: f32, y: f32) {
    let pos = LogicalPoint::new(px(x), px(y));
    harness.headless.inject_input(
        harness.win,
        InputKind::PointerMove {
            position: pos,
            modifiers: Modifiers::empty(),
        },
    );
    harness.headless.inject_input(
        harness.win,
        InputKind::PointerDown {
            position: pos,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    harness.headless.inject_input(
        harness.win,
        InputKind::PointerUp {
            position: pos,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
}

#[test]
fn regression_same_frame_refresh_and_price_toggle_preserves_actions_and_scene() {
    let (hub, listing) = GatedMarketHub::new();
    let sel = InstrumentSelection::new(listing);
    let hub_setup = Arc::clone(&hub);
    let mut harness = WidgetHarness::for_widget::<OpenInterestWidget>(
        i18n_locales::catalog::embedded(),
        InstrumentTabsConfig::single_with_config(
            Some(sel),
            OpenInterestTabConfig {
                timeframe: StatisticsTimeFrame::Minute5,
                mode: OpenInterestUnit::Coin,
                show_price_overlay: false,
            },
        ),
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
    harness.pump_until_idle(40);

    let refresh_btn = find_node_by_a11y(
        harness.window(),
        accesskit::Role::Button,
        "Refresh metrics now",
    )
    .expect("refresh btn");
    let price_btn = find_node_by_a11y(
        harness.window(),
        accesskit::Role::Button,
        "Toggle price overlay",
    )
    .expect("price btn");

    hub.delay_stats.store(true, Ordering::SeqCst);
    inject_primary_click(
        &mut harness,
        refresh_btn.x + refresh_btn.width * 0.5,
        refresh_btn.y + refresh_btn.height * 0.5,
    );
    inject_primary_click(
        &mut harness,
        price_btn.x + price_btn.width * 0.5,
        price_btn.y + price_btn.height * 0.5,
    );
    harness.pump_frames(3, 16.6);

    let toggled_on = harness
        .manager
        .stage()
        .pane_widget_ref::<OpenInterestWidget>(&harness.primary_pane)
        .expect("oi widget")
        .tabs()
        .active_tab()
        .expect("active tab")
        .config
        .show_price_overlay;

    hub.delay_stats.store(false, Ordering::SeqCst);
    hub.stats_gate.notify_waiters();
    harness.pump_until_idle(40);

    assert!(toggled_on);

    inject_primary_click(
        &mut harness,
        price_btn.x + price_btn.width * 0.5,
        price_btn.y + price_btn.height * 0.5,
    );
    hub.delay_stats.store(true, Ordering::SeqCst);
    inject_primary_click(
        &mut harness,
        refresh_btn.x + refresh_btn.width * 0.5,
        refresh_btn.y + refresh_btn.height * 0.5,
    );
    harness.pump_frames(3, 16.6);

    let left_col = harness
        .manager
        .stage()
        .pane_widget_ref::<OpenInterestWidget>(&harness.primary_pane)
        .expect("oi widget")
        .left_axis_col_node();
    let left_visible = is_node_visible(&harness, left_col);
    let hud_has_price = harness.visible_texts().iter().any(|t| t == "Price");

    hub.delay_stats.store(false, Ordering::SeqCst);
    hub.stats_gate.notify_waiters();
    harness.pump_until_idle(30);

    assert!(!left_visible);
    assert!(!hud_has_price);
}

#[tokio::test]
async fn regression_poller_set_price_overlay_false_beats_concurrent_candle_completion() {
    let (hub, listing) = GatedMarketHub::new();
    hub.delay_candles.store(true, Ordering::SeqCst);

    let (cmd_tx, cmd_rx) = mpsc::channel(8);
    let cancel = CancellationToken::new();
    let dispatcher = Dispatcher::new();
    let mut channel: WidgetChannel<PollEvent> = WidgetChannel::new(64, dispatcher);
    let sender = channel.sender();

    let handle = tokio::spawn(run_statistics_poller(
        Arc::clone(&hub) as Arc<dyn MarketDataSource>,
        Arc::clone(&hub) as Arc<dyn CatalogReader>,
        PollParams {
            metric: MetricKind::OpenInterest,
            listing,
            timeframe: StatisticsTimeFrame::Minute5,
            initial_meta: None,
            show_price_overlay: true,
        },
        cmd_rx,
        cancel.clone(),
        sender,
    ));

    while hub.candles_calls.load(Ordering::SeqCst) == 0 {
        tokio::task::yield_now().await;
    }
    cmd_tx
        .send(PollCommand::SetPriceOverlay(false))
        .await
        .expect("send SetPriceOverlay(false)");
    hub.candles_gate.notify_waiters();

    tokio::time::sleep(Duration::from_millis(50)).await;
    let events = channel.drain_events();
    cancel.cancel();
    tokio::time::timeout(Duration::from_secs(2), handle)
        .await
        .expect("poller cancels promptly")
        .expect("poller join");

    let mut saw_snapshot = false;
    for ev in events {
        match ev {
            PollEvent::Snapshot { prices, .. } => {
                saw_snapshot = true;
                assert!(prices.is_none());
            }
            PollEvent::PriceOverlay(Some(_)) => {
                panic!("unexpected stale PriceOverlay(Some) after SetPriceOverlay(false)");
            }
            _ => {}
        }
    }
    assert!(saw_snapshot);
}

#[test]
fn empty_picker_cta_disconnect_retains_config_and_reconnect_recovers() {
    let (hub, listing) = SpyMarketHub::new(true);
    let saved_snapshot = hub.inner.snapshot();
    let scopes = saved_snapshot.scopes().to_vec();
    let listings = saved_snapshot.listings().to_vec();
    hub.inner.set_catalog(Vec::new(), Vec::new());

    let hub_setup = Arc::clone(&hub);
    let mut harness = WidgetHarness::for_widget::<OpenInterestWidget>(
        i18n_locales::catalog::embedded(),
        InstrumentTabsConfig::empty(),
        move |_, services, _| {
            services.insert::<dyn CatalogReader>(Arc::clone(&hub_setup) as Arc<dyn CatalogReader>);
            services.insert::<dyn MarketDataSource>(
                Arc::clone(&hub_setup) as Arc<dyn MarketDataSource>,
            );
        },
    );

    harness.pump_until_idle(30);
    assert_eq!(harness.manager.active_referenced_venues(), VenueMask::EMPTY);
    assert!(
        harness
            .visible_texts()
            .iter()
            .any(|t| t == "Select instrument")
    );

    let sel = InstrumentSelection::new(listing);
    harness.spy.queue_picker_selection(sel.clone());
    harness.click_a11y(accesskit::Role::Button, "Select instrument");
    harness.pump_until_idle(30);

    let reqs = harness.spy.picker_requests();
    assert_eq!(reqs.len(), 1);
    assert_eq!(
        reqs[0].capability.required_capability,
        CapabilityId::OpenInterest
    );
    assert_eq!(
        reqs[0].capability.kind_filter,
        InstrumentKindFilter::PerpetualOnly
    );
    assert_eq!(reqs[0].purpose, InstrumentPickerPurpose::ReplaceTab);

    assert_eq!(
        harness.manager.active_referenced_venues(),
        VenueMask::single(VenueId::Binance)
    );
    assert!(
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("Binance Disconnected"))
    );
    assert!(
        harness
            .visible_texts()
            .iter()
            .any(|t| t == "Connect Binance")
    );
    assert!(
        harness
            .visible_texts()
            .iter()
            .any(|t| t == "Switch Instrument")
    );

    harness.click_a11y(accesskit::Role::Button, "Connect Binance");
    harness.pump_until_idle(30);
    assert_eq!(
        harness.spy.venue_requests(),
        vec![VenueHostRequest::Connect(VenueId::Binance)]
    );

    harness.set_venue_state(VenueId::Binance, VenueLoadState::Loading);
    assert!(
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("Connecting Binance"))
    );

    harness.set_venue_state(
        VenueId::Binance,
        VenueLoadState::Failed(MarketError::Timeout),
    );
    assert!(harness.visible_texts().iter().any(|t| t == "Retry"));

    hub.inner.set_catalog(scopes, listings);
    harness.set_venue_state(VenueId::Binance, VenueLoadState::Loaded);
    harness.bump_catalog();
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t == "01:00" || t == "00:59")
    });
    harness.pump_until_idle(60);

    hub.inner.set_venue_load_fixture(
        VenueId::Binance,
        hub.inner.snapshot().scopes().to_vec(),
        hub.inner.snapshot().listings().to_vec(),
    );
    harness
        .runtime
        .block_on(hub.inner.disconnect(VenueId::Binance));
    harness.sync_venue_directory(&hub.inner);
    harness.bump_catalog();
    harness.pump_until_idle(30);

    let retained_sel = harness
        .manager
        .stage()
        .pane_widget_ref::<OpenInterestWidget>(&harness.primary_pane)
        .expect("oi widget")
        .tabs()
        .active_selection();
    assert_eq!(retained_sel, Some(sel));
    assert!(
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("Binance Disconnected"))
    );

    harness
        .runtime
        .block_on(hub.inner.load(VenueId::Binance))
        .expect("reload binance");
    harness.sync_venue_directory(&hub.inner);
    harness.bump_catalog();
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t == "01:00" || t == "00:59")
    });
    harness.pump_until_idle(60);
}

#[test]
fn rapid_inmemory_connect_disconnect_credentials_reconnect_preserves_multitab_config() {
    let (hub, bin_listing) = SpyMarketHub::new(true);
    let okx_route = VenueRoute::new_static(VenueId::Okx, OKX_SWAP);
    let okx_inst = Instrument::Perpetual {
        base: SmolStr::new_static("ETH"),
        quote: SmolStr::new_static("USDT"),
        settle: SmolStr::new_static("USDT"),
    };
    let okx_eth = okx_inst.listing_key(okx_route.clone());
    let okx_info = ListingInfo {
        key: okx_eth.clone(),
        instrument: okx_inst,
        status: ListingStatus::Trading,
        description: None,
        native_symbol: SmolStr::new_static("ETH-USDT-SWAP"),
        price_tick: dec(0.01),
        qty_step: dec(0.01),
        contract_size: None,
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: CapabilitySet::EMPTY
            .with(CapabilityId::OpenInterest)
            .with(CapabilityId::Candlesticks),
    };

    let saved_snapshot = hub.inner.snapshot();
    let bin_scopes = saved_snapshot.scopes().to_vec();
    let bin_listings = saved_snapshot.listings().to_vec();
    hub.inner.set_catalog(Vec::new(), Vec::new());
    hub.inner
        .set_venue_load_fixture(VenueId::Binance, bin_scopes, bin_listings);
    hub.inner.set_venue_load_fixture(
        VenueId::Okx,
        vec![ScopeDescriptor {
            route: okx_route,
            capabilities: okx_info.capabilities,
            has_catalog: true,
        }],
        vec![okx_info],
    );
    hub.inner
        .state
        .write()
        .open_interest
        .insert(okx_eth.clone(), Ok(make_oi_points(30, true)));
    hub.inner
        .state
        .write()
        .candles
        .insert(okx_eth.clone(), Ok(make_candles(30)));

    let bin_sel = InstrumentSelection::new(bin_listing);
    let okx_sel = InstrumentSelection::new(okx_eth);
    let tab1_cfg = OpenInterestTabConfig {
        timeframe: StatisticsTimeFrame::Minute5,
        mode: OpenInterestUnit::Coin,
        show_price_overlay: false,
    };
    let tab2_cfg = OpenInterestTabConfig {
        timeframe: StatisticsTimeFrame::Minute15,
        mode: OpenInterestUnit::Usd,
        show_price_overlay: true,
    };

    let mut t1 = InstrumentTabEntry::with_selection(bin_sel.clone(), true);
    t1.config = tab1_cfg;
    let mut t2 = InstrumentTabEntry::with_selection(okx_sel.clone(), false);
    t2.config = tab2_cfg;
    let hub_setup = Arc::clone(&hub);
    let mut harness = WidgetHarness::for_widget::<OpenInterestWidget>(
        i18n_locales::catalog::embedded(),
        InstrumentTabsConfig::from_tabs(vec![t1, t2], 0),
        move |_, services, _| {
            services.insert::<dyn CatalogReader>(Arc::clone(&hub_setup) as Arc<dyn CatalogReader>);
            services.insert::<dyn MarketDataSource>(
                Arc::clone(&hub_setup) as Arc<dyn MarketDataSource>,
            );
        },
    );
    assert!(harness.spy.venue_requests().is_empty());

    for _ in 0..2 {
        harness
            .runtime
            .block_on(hub.inner.load(VenueId::Binance))
            .expect("load binance");
        harness
            .runtime
            .block_on(hub.inner.load(VenueId::Okx))
            .expect("load okx");
        harness.sync_venue_directory(&hub.inner);
        harness.bump_catalog();
        harness.pump_until(Duration::from_secs(3), |h| {
            h.visible_texts()
                .iter()
                .any(|t| t == "01:00" || t == "00:59")
        });

        harness
            .runtime
            .block_on(hub.inner.disconnect(VenueId::Binance));
        harness.sync_venue_directory(&hub.inner);
        harness.bump_catalog();
        harness.pump_frames(3, 16.6);
        assert!(
            harness
                .visible_texts()
                .iter()
                .any(|t| t.contains("Binance Disconnected"))
        );

        harness.set_venue_needs_credentials(VenueId::Binance, true);
        harness.pump_frames(2, 16.6);
        assert!(
            harness
                .visible_texts()
                .iter()
                .any(|t| t == "Configure Credentials")
        );
        harness.set_venue_needs_credentials(VenueId::Binance, false);
        harness.pump_frames(2, 16.6);
        assert!(
            harness
                .visible_texts()
                .iter()
                .any(|t| t == "Connect Binance")
        );

        let tabs_cfg = harness
            .manager
            .stage()
            .pane_widget_ref::<OpenInterestWidget>(&harness.primary_pane)
            .expect("oi")
            .tabs()
            .config();
        assert_eq!(tabs_cfg.tabs.len(), 2);
        assert_eq!(tabs_cfg.tabs[0].selection, Some(bin_sel.clone()));
        assert!(tabs_cfg.tabs[0].pinned);
        assert_eq!(
            tabs_cfg.tabs[0].config.timeframe,
            StatisticsTimeFrame::Minute5
        );
        assert_eq!(tabs_cfg.tabs[0].config.mode, OpenInterestUnit::Coin);
        assert!(!tabs_cfg.tabs[0].config.show_price_overlay);
        assert_eq!(tabs_cfg.tabs[1].selection, Some(okx_sel.clone()));
        assert_eq!(
            tabs_cfg.tabs[1].config.timeframe,
            StatisticsTimeFrame::Minute15
        );
        assert_eq!(tabs_cfg.tabs[1].config.mode, OpenInterestUnit::Usd);
        assert!(tabs_cfg.tabs[1].config.show_price_overlay);
    }

    harness
        .runtime
        .block_on(hub.inner.load(VenueId::Binance))
        .expect("reload binance");
    harness.sync_venue_directory(&hub.inner);
    harness.bump_catalog();
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t == "01:00" || t == "00:59")
    });
}
