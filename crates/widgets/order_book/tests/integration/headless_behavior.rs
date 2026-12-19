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
    stream::{DataStream, StreamCloseReason, StreamProducer, data_stream_channel},
    time::UnixMillis,
};
use i18n::locale::Locale;
use market_model::{
    error::{MarketError, VenueLoadState},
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
    ports::{CatalogReader, MarketDataSource, VenueDirectory},
    prediction::{
        PredictionEventDetail, PredictionEventRef, PredictionEventsPage, PredictionEventsQuery,
        PredictionLegRef, PredictionOrderBook, PredictionOrderBookUpdate, PredictionRange,
        PredictionSeries,
    },
    venue::{
        BINANCE_SPOT, CapabilityId, CapabilitySet, HYPERLIQUID_CORE_PERP, LONGBRIDGE_US, OKX_SWAP,
        ScopeDescriptor, VenueId, VenueMask, VenueRoute,
    },
};
use smol_str::SmolStr;
use time::UtcOffset;
use ui::{
    chart::ChartLayer,
    event::Modifiers,
    headless::HeadlessBackend,
    math::{LogicalRect, LogicalSize, ScaleFactor, px},
    theme::MarketColorScheme,
};
use widget::{
    contract::Widget,
    headless::{
        assertions::{
            assert_contains_text, assert_has_a11y_role, assert_no_visible_text_overlap,
            assert_not_blank, assert_not_contains_text, assert_region_changed,
            assert_region_non_uniform, find_node_by_a11y,
        },
        harness::WidgetHarness,
    },
    identity::WidgetId,
    instrument_tabs::{InstrumentTabEntry, InstrumentTabsConfig},
    pane::{tree::SplitPlacement, workspace::StageEnv},
    persistence::{
        FollowGroup, PaneContentSpec, PaneId, PaneSpec, SplitOrientation, TabId,
        VersionedWidgetConfig, WORKSPACES_SCHEMA_VERSION, WorkspaceEntry, WorkspaceId,
        WorkspaceLayout, WorkspacesDocument,
    },
    registry::WidgetRegistry,
    services::{ServiceMap, VenueHostRequest},
    status::ACTION_SELECT_INSTRUMENT,
};
use widget_order_book::{
    book::BookSide,
    config::{OrderBookDisplayMode, OrderBookTabConfig},
    flash::DEPTH_BAR_REST_OPACITY,
    widget::OrderBookWidget,
};

type FetchBookFn =
    Box<dyn Fn(ListingKey, u16) -> Result<OrderBookSnapshot, MarketError> + Send + Sync>;
type SubscribeBookFn =
    Box<dyn Fn(ListingKey, u16) -> Result<DataStream<OrderBookUpdate>, MarketError> + Send + Sync>;

struct MockOrderBookHub {
    inner: InMemoryMarketHub,
    on_order_book: Mutex<Option<FetchBookFn>>,
    on_subscribe_order_book: Mutex<Option<SubscribeBookFn>>,
}

impl MockOrderBookHub {
    fn new() -> Self {
        Self {
            inner: InMemoryMarketHub::new(),
            on_order_book: Mutex::new(None),
            on_subscribe_order_book: Mutex::new(None),
        }
    }

    fn set_catalog(&self, scopes: Vec<ScopeDescriptor>, listings: Vec<ListingInfo>) -> u64 {
        self.inner.set_catalog(scopes, listings)
    }

    fn set_order_book_depth(&self, route: VenueRoute, depth: u16) {
        self.inner
            .state
            .write()
            .order_book_depths
            .insert(route, depth);
    }

    fn set_on_order_book<F>(&self, f: F)
    where
        F: Fn(ListingKey, u16) -> Result<OrderBookSnapshot, MarketError> + Send + Sync + 'static,
    {
        *self.on_order_book.lock().unwrap() = Some(Box::new(f));
    }

    fn set_on_subscribe_order_book<F>(&self, f: F)
    where
        F: Fn(ListingKey, u16) -> Result<DataStream<OrderBookUpdate>, MarketError>
            + Send
            + Sync
            + 'static,
    {
        *self.on_subscribe_order_book.lock().unwrap() = Some(Box::new(f));
    }
}

impl CatalogReader for MockOrderBookHub {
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

impl MarketDataSource for MockOrderBookHub {
    fn candles(&self, query: CandleQuery) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
        self.inner.candles(query)
    }

    fn subscribe_candles(
        &self,
        listing: ListingKey,
        timeframe: TimeFrame,
        adjustment: Adjustment,
    ) -> BoxFuture<'_, Result<DataStream<Candle>, MarketError>> {
        self.inner.subscribe_candles(listing, timeframe, adjustment)
    }

    fn order_book(
        &self,
        listing: ListingKey,
        depth: u16,
    ) -> BoxFuture<'_, Result<OrderBookSnapshot, MarketError>> {
        let guard = self.on_order_book.lock().unwrap();
        if let Some(f) = guard.as_ref() {
            let res = f(listing, depth);
            return Box::pin(async move { res });
        }
        drop(guard);
        self.inner.order_book(listing, depth)
    }

    fn subscribe_order_book(
        &self,
        listing: ListingKey,
        depth: u16,
    ) -> BoxFuture<'_, Result<DataStream<OrderBookUpdate>, MarketError>> {
        let guard = self.on_subscribe_order_book.lock().unwrap();
        if let Some(f) = guard.as_ref() {
            let res = f(listing, depth);
            return Box::pin(async move { res });
        }
        drop(guard);
        self.inner.subscribe_order_book(listing, depth)
    }

    fn trades(
        &self,
        listing: ListingKey,
        limit: usize,
    ) -> BoxFuture<'_, Result<Vec<MarketTrade>, MarketError>> {
        self.inner.trades(listing, limit)
    }

    fn subscribe_trades(
        &self,
        listing: ListingKey,
    ) -> BoxFuture<'_, Result<DataStream<MarketTrade>, MarketError>> {
        self.inner.subscribe_trades(listing)
    }

    fn subscribe_force_orders(
        &self,
        route: VenueRoute,
    ) -> BoxFuture<'_, Result<DataStream<ForceOrder>, MarketError>> {
        self.inner.subscribe_force_orders(route)
    }

    fn ticker(&self, listing: ListingKey) -> BoxFuture<'_, Result<Ticker, MarketError>> {
        self.inner.ticker(listing)
    }

    fn all_tickers(&self, route: VenueRoute) -> BoxFuture<'_, Result<Vec<Ticker>, MarketError>> {
        self.inner.all_tickers(route)
    }

    fn subscribe_ticker(
        &self,
        listing: ListingKey,
    ) -> BoxFuture<'_, Result<DataStream<Ticker>, MarketError>> {
        self.inner.subscribe_ticker(listing)
    }

    fn open_interest(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<OpenInterestPoint>, MarketError>> {
        self.inner.open_interest(query)
    }

    fn top_trader_account_ratio(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        self.inner.top_trader_account_ratio(query)
    }

    fn top_trader_position_ratio(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        self.inner.top_trader_position_ratio(query)
    }

    fn long_short_account_ratio(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        self.inner.long_short_account_ratio(query)
    }

    fn taker_volume(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<TakerVolumePoint>, MarketError>> {
        self.inner.taker_volume(query)
    }

    fn prediction_events(
        &self,
        query: PredictionEventsQuery,
    ) -> BoxFuture<'_, Result<PredictionEventsPage, MarketError>> {
        self.inner.prediction_events(query)
    }

    fn prediction_event(
        &self,
        event: PredictionEventRef,
    ) -> BoxFuture<'_, Result<PredictionEventDetail, MarketError>> {
        self.inner.prediction_event(event)
    }

    fn prediction_series(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        range: PredictionRange,
    ) -> BoxFuture<'_, Result<Vec<PredictionSeries>, MarketError>> {
        self.inner.prediction_series(event, legs, range)
    }

    fn subscribe_prediction_series(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionSeries>>, MarketError>> {
        self.inner.subscribe_prediction_series(event, legs)
    }

    fn prediction_order_book(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<PredictionOrderBook, MarketError>> {
        self.inner.prediction_order_book(event, legs, leg)
    }

    fn subscribe_prediction_order_book(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionOrderBookUpdate>>, MarketError>> {
        self.inner.subscribe_prediction_order_book(event, legs, leg)
    }
}

fn dec(text: &str) -> Decimal {
    parse_decimal(text).expect("valid decimal")
}

fn ts(ms: i64) -> UnixMillis {
    UnixMillis::new(ms).expect("valid timestamp")
}

fn levels(pairs: &[(&str, &str)]) -> Vec<OrderBookLevel> {
    pairs
        .iter()
        .map(|(price, quantity)| OrderBookLevel {
            price: dec(price),
            quantity: dec(quantity),
        })
        .collect()
}

fn spot_route() -> VenueRoute {
    VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT)
}

fn spot_scope(route: &VenueRoute) -> ScopeDescriptor {
    ScopeDescriptor {
        route: route.clone(),
        capabilities: CapabilitySet::EMPTY
            .with(CapabilityId::Candlesticks)
            .with(CapabilityId::OrderBook)
            .with(CapabilityId::MarketTrade)
            .with(CapabilityId::Tickers)
            .with(CapabilityId::AllTickers),
        has_catalog: true,
    }
}

fn spot_listing(
    route: &VenueRoute,
    base: &str,
    quote: &str,
    symbol: &str,
    price_tick: &str,
    qty_step: &str,
) -> (ListingKey, ListingInfo) {
    let instrument = Instrument::Spot {
        base: SmolStr::new(base),
        quote: SmolStr::new(quote),
        disambiguator: None,
    };
    let key = instrument.listing_key(route.clone());
    let info = ListingInfo {
        key: key.clone(),
        instrument,
        status: ListingStatus::Trading,
        description: None,
        native_symbol: SmolStr::new(symbol),
        price_tick: dec(price_tick),
        qty_step: dec(qty_step),
        contract_size: None,
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: spot_scope(route).capabilities,
    };
    (key, info)
}

fn register_hub(services: &ServiceMap, hub: &Arc<MockOrderBookHub>) {
    services.insert::<dyn MarketDataSource>(Arc::clone(hub) as Arc<dyn MarketDataSource>);
    services.insert::<dyn CatalogReader>(Arc::clone(hub) as Arc<dyn CatalogReader>);
}

fn tab_spec(
    selection: Option<InstrumentSelection>,
    config: &OrderBookTabConfig,
) -> InstrumentTabEntry<OrderBookTabConfig> {
    InstrumentTabEntry {
        id: TabId::generate(),
        selection,
        pinned: true,
        config: config.clone(),
    }
}

fn raw_tab_spec(
    selection: Option<InstrumentSelection>,
    payload_json: &str,
) -> InstrumentTabEntry<OrderBookTabConfig> {
    let config: OrderBookTabConfig =
        serde_json::from_str(payload_json).expect("parse order book tab config");
    InstrumentTabEntry {
        id: TabId::generate(),
        selection,
        pinned: true,
        config,
    }
}

fn extract_tab_config(doc: &WorkspacesDocument, tab_idx: usize) -> OrderBookTabConfig {
    let entry = doc.entries.first().expect("workspace entry");
    let WorkspaceLayout::Pane { pane } = &entry.layout else {
        panic!("expected single pane layout");
    };
    let PaneContentSpec::Widget { config, .. } = &pane.content else {
        panic!("expected widget");
    };
    let encoded = config.clone().expect("encoded widget config");
    let tabs_cfg = encoded
        .decode::<InstrumentTabsConfig<OrderBookTabConfig>>()
        .expect("decode tabs config");
    tabs_cfg.tabs[tab_idx].config.clone()
}

fn make_level(price: &str, qty: &str) -> OrderBookLevel {
    OrderBookLevel {
        price: dec(price),
        quantity: dec(qty),
    }
}

fn order_book_view(harness: &WidgetHarness) -> &OrderBookWidget {
    harness
        .manager
        .stage()
        .pane_widget_ref::<OrderBookWidget>(&harness.primary_pane)
        .expect("order book widget")
}

fn activate_order_book_tab(harness: &mut WidgetHarness, pane_id: &PaneId, tab_id: &TabId) -> bool {
    let (window, reactive) = harness
        .headless
        .window_and_reactive_mut(harness.win)
        .expect("window");
    harness
        .manager
        .stage_mut()
        .with_pane_widget(pane_id, window, reactive, &harness.host, |any, ctx| {
            any.downcast_mut::<OrderBookWidget>()
                .expect("order book widget")
                .activate_tab_by_id(tab_id, ctx)
        })
        .unwrap_or(false)
}

fn replace_order_book_tab_selection(
    harness: &mut WidgetHarness,
    pane_id: &PaneId,
    tab_id: &TabId,
    selection: InstrumentSelection,
) -> bool {
    let (window, reactive) = harness
        .headless
        .window_and_reactive_mut(harness.win)
        .expect("window");
    harness
        .manager
        .stage_mut()
        .with_pane_widget(pane_id, window, reactive, &harness.host, |any, ctx| {
            any.downcast_mut::<OrderBookWidget>()
                .expect("order book widget")
                .replace_tab_selection(tab_id, selection, true, ctx)
        })
        .unwrap_or(false)
}

fn click_exact_option(harness: &mut WidgetHarness, label: &str) {
    let node = harness
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::ListBoxOption)
                && n.a11y_label.as_deref() == Some(label)
        })
        .unwrap_or_else(|| {
            panic!(
                "no visible ListBoxOption with exact label {label:?}; texts: {:?}",
                harness.visible_texts()
            )
        });
    harness.click(node.x + node.width * 0.5, node.y + node.height * 0.5);
}

fn mean_luma(img: &ui::headless::RgbaImage, x0: u32, y0: u32, x1: u32, y1: u32) -> f32 {
    let (mut sum, mut cnt) = (0.0f32, 0usize);
    let x1 = x1.min(img.width);
    let y1 = y1.min(img.height);
    for y in y0.min(y1)..y1 {
        for x in x0.min(x1)..x1 {
            let p = img.pixel_at(x, y);
            sum += 0.2126 * p[0] as f32 + 0.7152 * p[1] as f32 + 0.0722 * p[2] as f32;
            cnt += 1;
        }
    }
    if cnt == 0 { 0.0 } else { sum / cnt as f32 }
}

fn make_linear_snapshot(
    listing: ListingKey,
    sequence: u64,
    mid_base: f64,
    step: f64,
    count: usize,
    decimals: usize,
) -> OrderBookSnapshot {
    let mut asks = Vec::with_capacity(count);
    let mut bids = Vec::with_capacity(count);
    for i in 1..=count {
        let ask_p = format!("{:.*}", decimals, mid_base + i as f64 * step);
        let bid_p = format!("{:.*}", decimals, mid_base - i as f64 * step);
        asks.push(make_level(&ask_p, "1.000"));
        bids.push(make_level(&bid_p, "1.000"));
    }
    OrderBookSnapshot {
        listing,
        sequence,
        timestamp: ts(1_700_000_000_000 + sequence as i64 * 100),
        bids,
        asks,
    }
}

fn visible_listbox_option_labels(harness: &WidgetHarness) -> Vec<String> {
    harness
        .dom_nodes()
        .into_iter()
        .filter(|n| n.visible && n.a11y_role == Some(accesskit::Role::ListBoxOption))
        .filter_map(|n| n.a11y_label)
        .collect()
}

fn drag_ob_scrollbar(
    harness: &mut WidgetHarness,
    sb: &ui::controls::scrollbar::OverlayScrollbarHandle,
    dy: f32,
) {
    let dpr = harness.window().scale().value().max(1.0);
    let hit_ov = harness
        .window()
        .node_motion(sb.hit_target())
        .rect_override()
        .expect("hit target rect");
    let cx = (hit_ov[0] + hit_ov[2] * 0.5) / dpr;
    let cy = (hit_ov[1] + hit_ov[3] * 0.5) / dpr;
    let start = ui::math::LogicalPoint::new(px(cx), px(cy));
    let end = ui::math::LogicalPoint::new(px(cx), px(cy + dy));
    harness.headless.inject_input(
        harness.win,
        ui::event::InputKind::PointerMove {
            position: start,
            modifiers: Modifiers::empty(),
        },
    );
    harness.pump_frames(2, 16.6);
    harness.headless.inject_input(
        harness.win,
        ui::event::InputKind::PointerDown {
            position: start,
            button: ui::event::PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    harness.pump_frames(1, 16.6);
    harness.headless.inject_input(
        harness.win,
        ui::event::InputKind::PointerMove {
            position: end,
            modifiers: Modifiers::empty(),
        },
    );
    harness.pump_frames(2, 16.6);
    harness.headless.inject_input(
        harness.win,
        ui::event::InputKind::PointerUp {
            position: end,
            button: ui::event::PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    harness.pump_until_idle(60);
}

#[test]
fn column_right_alignment_pixel_and_layout_precision() {
    let route = spot_route();
    let (btc_key, btc_info) = spot_listing(&route, "BTC", "USDT", "BTCUSDT", "1", "0.001");
    let btc_sel = InstrumentSelection::new(btc_key.clone());

    let hub = Arc::new(MockOrderBookHub::new());
    hub.set_catalog(vec![spot_scope(&route)], vec![btc_info]);
    let ws_hold: Arc<Mutex<Vec<StreamProducer<OrderBookUpdate>>>> =
        Arc::new(Mutex::new(Vec::new()));
    {
        let hold = Arc::clone(&ws_hold);
        hub.set_on_subscribe_order_book(move |_listing, _depth| {
            let (prod, stream) = data_stream_channel(64);
            hold.lock().unwrap().push(prod);
            Ok(stream)
        });
    }
    {
        hub.set_on_order_book(move |_listing, _depth| {
            Ok(OrderBookSnapshot {
                listing: btc_key.clone(),
                sequence: 1,
                timestamp: ts(1_700_000_000_000),
                asks: levels(&[
                    ("47950", "4.035"),
                    ("47951", "0.108"),
                    ("47952", "125.500"),
                    ("47957", "1.987"),
                    ("47964", "6.098"),
                ]),
                bids: levels(&[
                    ("47949", "8.970"),
                    ("47948", "0.521"),
                    ("47942", "1.670"),
                    ("47941", "0.610"),
                    ("47935", "184.100"),
                ]),
            })
        });
    }

    let hub_setup = Arc::clone(&hub);
    let mut harness = WidgetHarness::for_widget::<OrderBookWidget>(
        i18n_locales::catalog::embedded(),
        InstrumentTabsConfig::from_tabs(
            vec![tab_spec(Some(btc_sel), &OrderBookTabConfig::default())],
            0,
        ),
        move |_rt, services, _host| register_hub(services, &hub_setup),
    );
    harness.resize(420.0, 640.0);
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("184.100"))
    });
    harness.pump_until_idle(60);

    let dom = harness.dom_nodes();
    let amount_hdr = dom
        .iter()
        .find(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::ColumnHeader)
                && n.text.as_deref() == Some("Amount (BTC)")
        })
        .expect("amount column header");
    let total_hdr = dom
        .iter()
        .find(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::ColumnHeader)
                && n.text.as_deref() == Some("Total (BTC)")
        })
        .expect("total column header");
    let expected_amount_right = amount_hdr.x + amount_hdr.width;
    let expected_total_right = total_hdr.x + total_hdr.width;

    let amount_samples = [
        "4.035", "0.108", "125.500", "1.987", "6.098", "8.970", "0.521", "1.670", "0.610",
        "184.100",
    ];
    let img = harness.readback();
    let mut rightmost_ink_xs = Vec::new();
    for sample in amount_samples {
        let cell = dom
            .iter()
            .find(|n| n.visible && n.kind == "Text" && n.text.as_deref() == Some(sample))
            .unwrap_or_else(|| panic!("missing amount cell {sample}"));
        let right = cell.x + cell.width;
        assert!(
            (right - expected_amount_right).abs() <= 0.5,
            "amount cell {sample} right edge {right} misaligned with header {expected_amount_right}"
        );

        let x0 = (cell.x.floor().max(0.0) as u32).min(img.width.saturating_sub(1));
        let x1 = ((cell.x + cell.width).ceil().max(0.0) as u32).min(img.width);
        let y0 = (cell.y.floor().max(0.0) as u32).min(img.height.saturating_sub(1));
        let y1 = ((cell.y + cell.height).ceil().max(0.0) as u32).min(img.height);
        let bg_luma = mean_luma(&img, x0, y0, (x0 + 6).min(x1), y1);
        let mut rightmost = 0u32;
        for y in y0..y1 {
            for x in x0..x1 {
                let p = img.pixel_at(x, y);
                let luma = 0.2126 * p[0] as f32 + 0.7152 * p[1] as f32 + 0.0722 * p[2] as f32;
                if luma > bg_luma + 18.0 {
                    rightmost = rightmost.max(x);
                }
            }
        }
        assert!(rightmost > x0, "no rendered ink found for {sample}");
        rightmost_ink_xs.push((sample, rightmost));
    }
    let min_ink = rightmost_ink_xs.iter().map(|(_, x)| *x).min().unwrap();
    let max_ink = rightmost_ink_xs.iter().map(|(_, x)| *x).max().unwrap();
    assert!(
        max_ink.saturating_sub(min_ink) <= 2,
        "rendered rightmost ink in Amount column drifted: {rightmost_ink_xs:?}"
    );

    let total_samples = ["137.728", "195.871"];
    for sample in total_samples {
        let cell = dom
            .iter()
            .find(|n| n.visible && n.kind == "Text" && n.text.as_deref() == Some(sample))
            .unwrap_or_else(|| panic!("missing total cell {sample}"));
        let right = cell.x + cell.width;
        assert!(
            (right - expected_total_right).abs() <= 0.5,
            "total cell {sample} right edge {right} misaligned with header {expected_total_right}"
        );
    }
    assert_no_visible_text_overlap(harness.window());
}

#[test]
fn depth_bar_only_flash_no_full_row_or_mid_bar_flash_and_cooldown_prevents_strobing() {
    let route = spot_route();
    let (btc_key, btc_info) = spot_listing(&route, "BTC", "USDT", "BTCUSDT", "0.01", "0.001");
    let btc_sel = InstrumentSelection::new(btc_key.clone());

    let ws_producer: Arc<Mutex<Option<StreamProducer<OrderBookUpdate>>>> =
        Arc::new(Mutex::new(None));
    let hub = Arc::new(MockOrderBookHub::new());
    hub.set_catalog(vec![spot_scope(&route)], vec![btc_info]);
    {
        let ws = Arc::clone(&ws_producer);
        hub.set_on_subscribe_order_book(move |_listing, _depth| {
            let (prod, stream) = data_stream_channel(64);
            *ws.lock().unwrap() = Some(prod);
            Ok(stream)
        });
    }
    {
        let key = btc_key.clone();
        hub.set_on_order_book(move |_listing, _depth| {
            Ok(OrderBookSnapshot {
                listing: key.clone(),
                sequence: 10,
                timestamp: ts(1_700_000_000_000),
                asks: levels(&[("50001.00", "2.000"), ("50002.00", "8.000")]),
                bids: levels(&[("49999.00", "3.000"), ("49998.00", "7.000")]),
            })
        });
    }

    let hub_setup = Arc::clone(&hub);
    let mut harness = WidgetHarness::for_widget::<OrderBookWidget>(
        i18n_locales::catalog::embedded(),
        InstrumentTabsConfig::from_tabs(
            vec![tab_spec(Some(btc_sel), &OrderBookTabConfig::default())],
            0,
        ),
        move |_rt, services, _host| register_hub(services, &hub_setup),
    );
    harness.resize(440.0, 640.0);
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("49999.00"))
    });
    harness.pump_until_idle(60);

    let (bid_bar_0, mid_bar_node) = {
        let view = order_book_view(&harness);
        (
            view.side_bar_node(BookSide::Bid, 0).expect("bid bar 0"),
            view.mid_bar_node(),
        )
    };
    let rest_op = harness
        .window()
        .node_motion(bid_bar_0)
        .opacity
        .unwrap_or(DEPTH_BAR_REST_OPACITY);
    assert!((rest_op - DEPTH_BAR_REST_OPACITY).abs() < 0.02);

    let bar_rect = harness
        .window()
        .node_motion(bid_bar_0)
        .rect_override()
        .expect("bid bar rect");
    let before_img = harness.readback();
    let before_bar_luma = mean_luma(
        &before_img,
        (bar_rect[0] + 4.0) as u32,
        (bar_rect[1] + 2.0) as u32,
        (bar_rect[0] + bar_rect[2] - 4.0) as u32,
        (bar_rect[1] + bar_rect[3] - 2.0) as u32,
    );
    let empty_left_x0 = 100u32;
    let empty_left_x1 = 150u32.min((bar_rect[0] - 8.0).max(108.0) as u32);
    let before_empty_luma = mean_luma(
        &before_img,
        empty_left_x0,
        (bar_rect[1] + 2.0) as u32,
        empty_left_x1,
        (bar_rect[1] + bar_rect[3] - 2.0) as u32,
    );

    let push_bid = |seq: u64, qty: &str| {
        let guard = ws_producer.lock().unwrap();
        let prod = guard.as_ref().expect("ws producer");
        let _ = prod.try_push(OrderBookUpdate {
            listing: btc_key.clone(),
            is_snapshot: false,
            first_sequence: seq,
            last_sequence: seq,
            previous_sequence: Some(seq - 1),
            timestamp: ts(1_700_000_000_000 + seq as i64 * 25),
            asks: vec![],
            bids: levels(&[("49999.00", qty)]),
        });
    };

    push_bid(11, "3.200");
    harness.pump_until(Duration::from_secs(2), |h| {
        order_book_view(h).flash_triggers_for(BookSide::Bid) == 1
    });

    assert!(harness.window().node_motion(mid_bar_node).fill.is_none());
    let mid_vis = harness.window().visual_style(mid_bar_node).unwrap();
    assert!(mid_vis.background.is_transparent());
    assert_eq!(mid_vis.border.width.value(), 0.0);
    let op_t1 = harness
        .window()
        .node_motion(bid_bar_0)
        .opacity
        .expect("flash opacity");
    assert!(op_t1 > 0.70, "expected bright depth bar flash, got {op_t1}");

    let flash_img = harness.readback();
    let flash_bar_luma = mean_luma(
        &flash_img,
        (bar_rect[0] + 4.0) as u32,
        (bar_rect[1] + 2.0) as u32,
        (bar_rect[0] + bar_rect[2] - 4.0) as u32,
        (bar_rect[1] + bar_rect[3] - 2.0) as u32,
    );
    let flash_empty_luma = mean_luma(
        &flash_img,
        empty_left_x0,
        (bar_rect[1] + 2.0) as u32,
        empty_left_x1,
        (bar_rect[1] + bar_rect[3] - 2.0) as u32,
    );
    assert!(
        flash_bar_luma > before_bar_luma + 3.0,
        "depth bar must brighten during flash: before={before_bar_luma} flash={flash_bar_luma}"
    );
    assert!(
        (flash_empty_luma - before_empty_luma).abs() < 1.5,
        "row outside depth bar must NOT flash: before={before_empty_luma} flash={flash_empty_luma}"
    );

    let mut prev_op = op_t1;
    for (seq, qty) in [(12, "3.300"), (13, "3.100"), (14, "3.400"), (15, "3.250")] {
        push_bid(seq, qty);
        harness.pump_frames(2, 16.6);
        assert_eq!(
            order_book_view(&harness).flash_triggers_for(BookSide::Bid),
            1,
            "rapid updates on same price during cooldown must NOT retrigger flash"
        );
        let cur_op = harness
            .window()
            .node_motion(bid_bar_0)
            .opacity
            .unwrap_or(DEPTH_BAR_REST_OPACITY);
        assert!(
            cur_op <= prev_op + 0.01,
            "flash opacity must decay monotonically without strobing: prev={prev_op} cur={cur_op}"
        );
        prev_op = cur_op;
    }

    harness.pump_frames(35, 16.6);
    push_bid(16, "3.600");
    harness.pump_until(Duration::from_secs(2), |h| {
        order_book_view(h).flash_triggers_for(BookSide::Bid) == 2
    });
    let op_second = harness
        .window()
        .node_motion(bid_bar_0)
        .opacity
        .expect("second flash opacity");
    assert!(op_second > 0.70);
    harness.pump_until_idle(60);
}

#[test]
fn imbalance_ratio_bar_and_depth_bar_spring_animation_motion_only_and_reduce_motion() {
    let route = spot_route();
    let (btc_key, btc_info) = spot_listing(&route, "BTC", "USDT", "BTCUSDT", "0.01", "0.001");
    let btc_sel = InstrumentSelection::new(btc_key.clone());

    let ws_producer: Arc<Mutex<Option<StreamProducer<OrderBookUpdate>>>> =
        Arc::new(Mutex::new(None));
    let hub = Arc::new(MockOrderBookHub::new());
    hub.set_catalog(vec![spot_scope(&route)], vec![btc_info]);
    {
        let ws = Arc::clone(&ws_producer);
        hub.set_on_subscribe_order_book(move |_listing, _depth| {
            let (prod, stream) = data_stream_channel(64);
            *ws.lock().unwrap() = Some(prod);
            Ok(stream)
        });
    }
    {
        let key = btc_key.clone();
        hub.set_on_order_book(move |_listing, _depth| {
            Ok(OrderBookSnapshot {
                listing: key.clone(),
                sequence: 1,
                timestamp: ts(1_700_000_000_000),
                asks: levels(&[("50001.00", "5.000"), ("50002.00", "5.000")]),
                bids: levels(&[("49999.00", "2.000"), ("49998.00", "8.000")]),
            })
        });
    }

    let hub_setup = Arc::clone(&hub);
    let mut harness = WidgetHarness::for_widget::<OrderBookWidget>(
        i18n_locales::catalog::embedded(),
        InstrumentTabsConfig::from_tabs(
            vec![tab_spec(Some(btc_sel), &OrderBookTabConfig::default())],
            0,
        ),
        move |_rt, services, _host| register_hub(services, &hub_setup),
    );
    harness.resize(440.0, 640.0);
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("50.0%"))
    });
    harness.pump_until_idle(60);

    let (imb_bid, bid_bar_0, bid_slot_right) = {
        let view = order_book_view(&harness);
        let imb_bid = view.imbalance_bid_bar_node();
        let bid_bar_0 = view.side_bar_node(BookSide::Bid, 0).expect("bid bar 0");
        let r0 = harness
            .window()
            .node_motion(bid_bar_0)
            .rect_override()
            .expect("initial bid bar 0 rect");
        (imb_bid, bid_bar_0, r0[0] + r0[2])
    };
    let w_before = harness
        .window()
        .node_motion(imb_bid)
        .rect_override()
        .expect("imb bid rect")[2];
    let bar_w_before = harness
        .window()
        .node_motion(bid_bar_0)
        .rect_override()
        .expect("bar0 rect")[2];

    {
        let guard = ws_producer.lock().unwrap();
        let prod = guard.as_ref().expect("ws producer");
        let _ = prod.try_push(OrderBookUpdate {
            listing: btc_key.clone(),
            is_snapshot: false,
            first_sequence: 2,
            last_sequence: 2,
            previous_sequence: Some(1),
            timestamp: ts(1_700_000_001_000),
            asks: vec![],
            bids: levels(&[("49999.00", "32.000")]),
        });
    }
    harness.pump_until(Duration::from_secs(2), |h| {
        h.visible_texts().iter().any(|t| t.contains("80.0%"))
    });
    assert_contains_text(harness.window(), "20.0%");

    let rebuilds_before = harness.headless.batch_rebuilds(harness.win);
    let mid_out = harness.pump_frame(24.0);
    assert!(mid_out.motion_only_update);
    assert!(!mid_out.did_layout);
    assert!(!mid_out.did_paint);
    assert_eq!(
        harness.headless.batch_rebuilds(harness.win),
        rebuilds_before
    );

    let w_mid = harness
        .window()
        .node_motion(imb_bid)
        .rect_override()
        .expect("mid imb rect")[2];
    let bar_mid = harness
        .window()
        .node_motion(bid_bar_0)
        .rect_override()
        .expect("mid bar0 rect");
    assert!(
        (bar_mid[0] + bar_mid[2] - bid_slot_right).abs() <= 0.5,
        "right-anchored depth bar drifted mid-spring"
    );

    harness.pump_until_idle(80);
    let w_after = harness
        .window()
        .node_motion(imb_bid)
        .rect_override()
        .expect("final imb rect")[2];
    let bar_w_after = harness
        .window()
        .node_motion(bid_bar_0)
        .rect_override()
        .expect("final bar0 rect")[2];

    assert!(
        w_mid > w_before + 2.0 && w_mid < w_after - 2.0,
        "imbalance bar must smoothly animate: before={w_before} mid={w_mid} after={w_after}"
    );
    assert!(
        bar_w_before < bar_mid[2] && bar_mid[2] < bar_w_after,
        "depth bar width must smoothly animate: before={bar_w_before} mid={} after={bar_w_after}",
        bar_mid[2]
    );
    assert!(harness.pump_frame(16.6).idle);

    harness.set_reduce_motion(true);
    {
        let guard = ws_producer.lock().unwrap();
        let prod = guard.as_ref().expect("ws producer");
        let _ = prod.try_push(OrderBookUpdate {
            listing: btc_key,
            is_snapshot: false,
            first_sequence: 3,
            last_sequence: 3,
            previous_sequence: Some(2),
            timestamp: ts(1_700_000_002_000),
            asks: levels(&[("50001.00", "155.000")]),
            bids: vec![],
        });
    }
    harness.pump_until(Duration::from_secs(2), |h| {
        h.visible_texts().iter().any(|t| t.contains("155.000"))
    });
    assert_contains_text(harness.window(), "20.0%");
    assert_contains_text(harness.window(), "80.0%");
    assert!(!harness.window().has_active_animations());
    assert!(harness.pump_frame(16.6).idle);
}

#[test]
fn body_top_toolbar_per_tab_isolation_and_display_modes() {
    let route = spot_route();
    let (btc_key, btc_info) = spot_listing(&route, "BTC", "USDT", "BTCUSDT", "0.01", "0.001");
    let (eth_key, eth_info) = spot_listing(&route, "ETH", "USDT", "ETHUSDT", "0.01", "0.01");
    let btc_sel = InstrumentSelection::new(btc_key.clone());
    let eth_sel = InstrumentSelection::new(eth_key.clone());

    let hub = Arc::new(MockOrderBookHub::new());
    hub.set_catalog(vec![spot_scope(&route)], vec![btc_info, eth_info]);
    let ws_hold: Arc<Mutex<Vec<StreamProducer<OrderBookUpdate>>>> =
        Arc::new(Mutex::new(Vec::new()));
    {
        let hold = Arc::clone(&ws_hold);
        hub.set_on_subscribe_order_book(move |_listing, _depth| {
            let (prod, stream) = data_stream_channel(64);
            hold.lock().unwrap().push(prod);
            Ok(stream)
        });
    }
    {
        let bk = btc_key;
        let ek = eth_key;
        hub.set_on_order_book(move |listing, _depth| {
            if listing == bk {
                let mut asks = levels(&[
                    ("50001.00", "2.000"),
                    ("50002.00", "3.000"),
                    ("50020.00", "4.000"),
                ]);
                let mut bids = levels(&[
                    ("49999.00", "4.000"),
                    ("49998.00", "5.000"),
                    ("49980.00", "6.000"),
                ]);
                for i in 1..=60u64 {
                    asks.push(make_level(
                        &format!("{:.2}", 50020.0 + i as f64 * 0.50),
                        "1.000",
                    ));
                    bids.push(make_level(
                        &format!("{:.2}", 49980.0 - i as f64 * 0.50),
                        "1.000",
                    ));
                }
                Ok(OrderBookSnapshot {
                    listing: bk.clone(),
                    sequence: 1,
                    timestamp: ts(1_700_000_000_000),
                    asks,
                    bids,
                })
            } else {
                Ok(OrderBookSnapshot {
                    listing: ek.clone(),
                    sequence: 1,
                    timestamp: ts(1_700_000_000_000),
                    asks: levels(&[("3201.00", "10.00"), ("3202.00", "12.00")]),
                    bids: levels(&[("3199.00", "11.00"), ("3198.00", "14.00")]),
                })
            }
        });
    }

    let btc_tab_id = TabId::generate();
    let eth_tab_id = TabId::generate();
    let tabs = vec![
        InstrumentTabEntry {
            id: btc_tab_id.clone(),
            selection: Some(btc_sel),
            pinned: true,
            config: OrderBookTabConfig::default(),
        },
        InstrumentTabEntry {
            id: eth_tab_id.clone(),
            selection: Some(eth_sel),
            pinned: true,
            config: OrderBookTabConfig::default(),
        },
    ];
    let hub_setup = Arc::clone(&hub);
    let mut harness = WidgetHarness::for_widget::<OrderBookWidget>(
        i18n_locales::catalog::embedded(),
        InstrumentTabsConfig::from_tabs(tabs, 0),
        move |_rt, services, _host| register_hub(services, &hub_setup),
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("50001.00"))
    });
    harness.pump_until_idle(60);

    let chrome = harness
        .manager
        .stage()
        .pane_chrome_nodes(&harness.primary_pane)
        .expect("pane chrome");
    assert_eq!(
        harness.window().children(chrome.header_slot),
        vec![order_book_view(&harness).tab_strip().root()],
        "PaneChrome header_slot must contain only the tab strip; controls belong inside WidgetBody top toolbar"
    );
    let top_toolbar = order_book_view(&harness).top_toolbar_node();
    let header_rect = harness.rect_of(chrome.header_row);
    let tb_rect = harness.rect_of(top_toolbar);
    assert!(
        tb_rect.origin.y.value()
            >= header_rect.origin.y.value() + header_rect.size.height.value() - 1.0,
        "OrderBook top toolbar must sit inside WidgetBody below PaneChrome header"
    );

    let (seg_node, both_btn, bids_btn, asks_btn, both_glyph, bids_glyph) = {
        let view = order_book_view(&harness);
        (
            view.mode_segmented_node(),
            view.mode_button_node(OrderBookDisplayMode::Both),
            view.mode_button_node(OrderBookDisplayMode::BidsOnly),
            view.mode_button_node(OrderBookDisplayMode::AsksOnly),
            view.mode_glyph_node(OrderBookDisplayMode::Both),
            view.mode_glyph_node(OrderBookDisplayMode::BidsOnly),
        )
    };
    let theme = harness.host.current_theme(harness.headless.reactive_mut());
    assert_eq!(
        harness.window().a11y_role(seg_node),
        Some(accesskit::Role::RadioGroup)
    );
    assert_eq!(
        harness.rect_of(seg_node).size.height,
        theme.chrome.control_xs
    );
    assert_eq!(
        harness.rect_of(both_glyph).size,
        LogicalSize::new(px(16.0), px(16.0))
    );
    let ChartLayer::Bars(both_bars_init) = &harness
        .window()
        .chart_content(both_glyph)
        .expect("both glyph chart")
        .layers[0]
    else {
        panic!("expected Bars layer");
    };
    assert_eq!(both_bars_init.len(), 8);
    assert_eq!(
        both_bars_init[0].body_color,
        theme.market_color(false).with_opacity(1.0)
    );
    assert_eq!(
        both_bars_init[4].body_color,
        theme.market_color(true).with_opacity(1.0)
    );
    assert_eq!(both_bars_init[1].body_color, theme.palette.text_secondary);

    harness.click_a11y(accesskit::Role::RadioButton, "Bids only");
    harness.pump_until_idle(40);
    let capsule = harness.window().first_child(seg_node).expect("capsule");
    assert_eq!(
        harness.window().visual_style(capsule).unwrap().background,
        theme.palette.control_hover
    );
    let bids_r = harness.window().node_screen_rect(bids_btn);
    assert_eq!(
        harness.window().node_motion(capsule).rect_override(),
        Some([
            bids_r.origin.x.0,
            bids_r.origin.y.0,
            bids_r.size.width.0,
            bids_r.size.height.0,
        ])
    );
    let ChartLayer::Bars(bids_bars) = &harness
        .window()
        .chart_content(bids_glyph)
        .expect("bids glyph chart")
        .layers[0]
    else {
        panic!("expected Bars layer");
    };
    assert_eq!(
        bids_bars[0].body_color,
        theme.market_color(true).with_opacity(1.0)
    );
    let ChartLayer::Bars(both_bars_inactive) = &harness
        .window()
        .chart_content(both_glyph)
        .expect("both glyph chart")
        .layers[0]
    else {
        panic!("expected Bars layer");
    };
    assert_eq!(
        both_bars_inactive[0].body_color,
        theme.market_color(false).with_opacity(0.65)
    );
    assert_eq!(both_bars_inactive[1].body_color, theme.palette.text_dim);
    let _ = (both_btn, asks_btn);
    assert!(find_node_by_a11y(harness.window(), accesskit::Role::List, "Asks").is_none());
    let bids_node = find_node_by_a11y(harness.window(), accesskit::Role::List, "Bids")
        .expect("bids visible in BidsOnly");
    let mid_node = find_node_by_a11y(harness.window(), accesskit::Role::Status, "Mid price")
        .expect("mid bar visible");
    assert!(
        mid_node.y + mid_node.height <= bids_node.y + 1.0,
        "mid_bar must dock above bids in BidsOnly mode"
    );
    assert_not_contains_text(harness.window(), "50001.00");
    assert_contains_text(harness.window(), "49999.00");

    harness.click_a11y(accesskit::Role::ComboBox, "Order book price grouping");
    harness.pump_frames(2, 16.6);
    click_exact_option(&mut harness, "1");
    harness.pump_frames(2, 16.6);
    harness.click_a11y(accesskit::Role::ComboBox, "Order book visible rows");
    harness.pump_frames(2, 16.6);
    click_exact_option(&mut harness, "50 rows");
    harness.pump_frames(2, 16.6);

    let primary_pane = harness.primary_pane.clone();
    assert!(activate_order_book_tab(
        &mut harness,
        &primary_pane,
        &eth_tab_id
    ));
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("3201.00"))
    });
    harness.pump_until_idle(60);

    assert!(find_node_by_a11y(harness.window(), accesskit::Role::List, "Asks").is_some());
    assert!(find_node_by_a11y(harness.window(), accesskit::Role::List, "Bids").is_some());
    assert_contains_text(harness.window(), "3201.00");
    assert_contains_text(harness.window(), "3199.00");

    harness.click_a11y(accesskit::Role::RadioButton, "Asks only");
    harness.pump_until_idle(40);
    let eth_seg = order_book_view(&harness).mode_segmented_node();
    let eth_asks_btn = order_book_view(&harness).mode_button_node(OrderBookDisplayMode::AsksOnly);
    let eth_capsule = harness.window().first_child(eth_seg).expect("capsule");
    let eth_asks_r = harness.window().node_screen_rect(eth_asks_btn);
    assert_eq!(
        harness.window().node_motion(eth_capsule).rect_override(),
        Some([
            eth_asks_r.origin.x.0,
            eth_asks_r.origin.y.0,
            eth_asks_r.size.width.0,
            eth_asks_r.size.height.0,
        ])
    );
    assert!(find_node_by_a11y(harness.window(), accesskit::Role::List, "Bids").is_none());
    let asks_node = find_node_by_a11y(harness.window(), accesskit::Role::List, "Asks")
        .expect("asks visible in AsksOnly");
    let mid_node_ask = find_node_by_a11y(harness.window(), accesskit::Role::Status, "Mid price")
        .expect("mid bar visible");
    assert!(
        asks_node.y + asks_node.height <= mid_node_ask.y + 1.0,
        "mid_bar must dock below asks in AsksOnly mode"
    );

    let saved = harness.spy.last_saved_document().expect("saved workspace");
    let btc_cfg = extract_tab_config(&saved, 0);
    let eth_cfg = extract_tab_config(&saved, 1);
    assert_eq!(btc_cfg.display_mode, OrderBookDisplayMode::BidsOnly);
    assert_eq!(btc_cfg.price_step, Some(dec("1")));
    assert_eq!(btc_cfg.window_size, Some(50));
    assert_eq!(eth_cfg.display_mode, OrderBookDisplayMode::AsksOnly);
    assert_eq!(eth_cfg.price_step, None);
    assert_eq!(eth_cfg.window_size, None);

    assert!(activate_order_book_tab(
        &mut harness,
        &primary_pane,
        &btc_tab_id
    ));
    harness.pump_frames(3, 16.6);
    assert!(find_node_by_a11y(harness.window(), accesskit::Role::List, "Asks").is_none());
    assert!(find_node_by_a11y(harness.window(), accesskit::Role::List, "Bids").is_some());

    let before_asia = harness.readback();
    harness.set_market_scheme(MarketColorScheme::Asia);
    let after_asia = harness.readback();
    assert_region_changed(&before_asia, &after_asia, tb_rect, 0.0025);
    for label in ["Order book", "Bids only", "Asks only"] {
        let btn = find_node_by_a11y(harness.window(), accesskit::Role::RadioButton, label)
            .unwrap_or_else(|| panic!("mode button {label}"));
        let btn_rect = LogicalRect::new(px(btn.x), px(btn.y), px(btn.width), px(btn.height));
        assert_region_changed(&before_asia, &after_asia, btn_rect, 0.05);
    }
    harness.set_market_scheme(MarketColorScheme::International);
    assert_no_visible_text_overlap(harness.window());
}

#[test]
fn range_mirror_hover_stability_under_live_deltas_scroll_rank_and_floating_card() {
    let route = spot_route();
    let (btc_key, btc_info) = spot_listing(&route, "BTC", "USDT", "BTCUSDT", "1", "1");
    let btc_sel = InstrumentSelection::new(btc_key.clone());

    let ws_producer: Arc<Mutex<Option<StreamProducer<OrderBookUpdate>>>> =
        Arc::new(Mutex::new(None));
    let hub = Arc::new(MockOrderBookHub::new());
    hub.set_catalog(vec![spot_scope(&route)], vec![btc_info]);
    {
        let ws = Arc::clone(&ws_producer);
        hub.set_on_subscribe_order_book(move |_listing, _depth| {
            let (prod, stream) = data_stream_channel(128);
            *ws.lock().unwrap() = Some(prod);
            Ok(stream)
        });
    }
    {
        let key = btc_key.clone();
        hub.set_on_order_book(move |_listing, _depth| {
            let mut asks = Vec::with_capacity(20);
            let mut bids = Vec::with_capacity(20);
            for i in 0..20 {
                asks.push(OrderBookLevel {
                    price: Decimal::from(1001 + i),
                    quantity: Decimal::from(2),
                });
                bids.push(OrderBookLevel {
                    price: Decimal::from(1000 - i),
                    quantity: Decimal::from(1),
                });
            }
            Ok(OrderBookSnapshot {
                listing: key.clone(),
                sequence: 100,
                timestamp: ts(1_700_000_000_000),
                asks,
                bids,
            })
        });
    }

    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<OrderBookWidget>()
        .expect("register");
    let left_pane = PaneId::generate();
    let right_pane = PaneId::generate();
    let ws_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("HoverTest"),
            layout: WorkspaceLayout::Split {
                orientation: SplitOrientation::Horizontal,
                ratio: widget::persistence::SplitRatio::clamped(0.65),
                head: Box::new(WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: left_pane,
                        content: PaneContentSpec::Empty,
                        follow_group: None,
                    },
                }),
                tail: Box::new(WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: right_pane.clone(),
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new(OrderBookWidget::DESCRIPTOR.id.as_str()),
                            config: Some(
                                VersionedWidgetConfig::encode(&InstrumentTabsConfig::from_tabs(
                                    vec![tab_spec(Some(btc_sel), &OrderBookTabConfig::default())],
                                    0,
                                ))
                                .unwrap(),
                            ),
                        },
                        follow_group: None,
                    },
                }),
            },
        }],
        widget_defaults: Default::default(),
    };

    let hub_setup = Arc::clone(&hub);
    let mut harness = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        LogicalSize::new(px(1200.0), px(780.0)),
        HeadlessBackend::Auto,
        move |_rt, services, _host| register_hub(services, &hub_setup),
    );
    harness.primary_pane = right_pane;
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("1001"))
    });
    harness.pump_until_idle(60);

    let bids_list =
        find_node_by_a11y(harness.window(), accesskit::Role::List, "Bids").expect("bids");
    let asks_list =
        find_node_by_a11y(harness.window(), accesskit::Role::List, "Asks").expect("asks");
    let row_h = harness
        .host
        .current_theme(harness.headless.reactive_mut())
        .chrome
        .compact_row_height
        .value();

    let hover_x = bids_list.x + bids_list.width * 0.5;
    let hover_y_rank4 = bids_list.y + 4.5 * row_h;
    harness.hover(hover_x, hover_y_rank4);
    harness.pump_frames(2, 16.6);

    let view = order_book_view(&harness);
    let active = view.active_hover().expect("active hover on bid rank 4");
    assert_eq!(active.side, BookSide::Bid);
    assert_eq!(active.rank, 4);

    let (ask_veil, ask_edge, ask_line) = view.hover_nodes(BookSide::Ask);
    let (bid_veil, bid_edge, bid_line) = view.hover_nodes(BookSide::Bid);
    let card_root = view.hover_card_node().expect("hover card node");

    let bid_veil_m = harness.window().node_motion(bid_veil);
    let ask_veil_m = harness.window().node_motion(ask_veil);
    assert_eq!(bid_veil_m.opacity, Some(1.0));
    assert_eq!(ask_veil_m.opacity, Some(1.0));
    assert!((bid_veil_m.rect_override().unwrap()[3] - 5.0 * row_h).abs() <= 0.5);
    assert!((ask_veil_m.rect_override().unwrap()[3] - 5.0 * row_h).abs() <= 0.5);

    let bid_line_r = harness
        .window()
        .node_motion(bid_line)
        .rect_override()
        .unwrap();
    let ask_line_r = harness
        .window()
        .node_motion(ask_line)
        .rect_override()
        .unwrap();
    assert!((bid_line_r[1] - (bids_list.y + 5.0 * row_h - 1.0)).abs() <= 1.0);
    assert!((ask_line_r[1] - (asks_list.y + asks_list.height - 5.0 * row_h)).abs() <= 1.0);
    assert!(
        harness
            .window()
            .node_motion(bid_edge)
            .opacity
            .unwrap_or(0.0)
            > 0.9
    );
    assert!(
        harness
            .window()
            .node_motion(ask_edge)
            .opacity
            .unwrap_or(0.0)
            > 0.6
    );

    assert!(harness.window().visual_style(card_root).unwrap().opacity > 0.99);
    assert!(harness.window().is_pointer_transparent(card_root));
    let card_rect = harness.rect_of(card_root);
    assert!(
        card_rect.origin.x.value() + card_rect.size.width.value() <= bids_list.x + 1.0,
        "hover summary card must dock cleanly to left outside right-hand pane: card={card_rect:?} pane_x={}",
        bids_list.x
    );
    assert_contains_text(harness.window(), "998");
    assert_contains_text(harness.window(), "4990.00");

    let nodes_before = harness.dom_nodes().len();
    for seq in 101u64..=112u64 {
        {
            let guard = ws_producer.lock().unwrap();
            let prod = guard.as_ref().expect("ws producer");
            let _ = prod.try_push(OrderBookUpdate {
                listing: btc_key.clone(),
                is_snapshot: false,
                first_sequence: seq,
                last_sequence: seq,
                previous_sequence: Some(seq - 1),
                timestamp: ts(1_700_000_001_000 + seq as i64 * 16),
                asks: vec![OrderBookLevel {
                    price: Decimal::from(1001),
                    quantity: Decimal::from(2 + (seq % 5)),
                }],
                bids: vec![OrderBookLevel {
                    price: Decimal::from(1000),
                    quantity: Decimal::from(1 + (seq - 100)),
                }],
            });
        }
        harness.pump_frame(16.6);
        assert_eq!(harness.dom_nodes().len(), nodes_before);
        let cur = order_book_view(&harness)
            .active_hover()
            .expect("hover must NEVER drop during live deltas");
        assert_eq!(cur.side, BookSide::Bid);
        assert_eq!(cur.rank, 4);
        assert_eq!(harness.window().node_motion(bid_veil).opacity, Some(1.0));
        assert_eq!(harness.window().node_motion(ask_veil).opacity, Some(1.0));
        assert!(harness.window().visual_style(card_root).unwrap().opacity > 0.99);
    }
    harness.pump_until(Duration::from_secs(2), |h| {
        h.visible_texts().iter().any(|t| t == "16990.00")
    });
    assert_contains_text(harness.window(), "16990.00");

    {
        let guard = ws_producer.lock().unwrap();
        let prod = guard.as_ref().expect("ws producer");
        let mut ask_removals = Vec::new();
        for i in 3..20 {
            ask_removals.push(OrderBookLevel {
                price: Decimal::from(1001 + i),
                quantity: Decimal::ZERO,
            });
        }
        let _ = prod.try_push(OrderBookUpdate {
            listing: btc_key.clone(),
            is_snapshot: false,
            first_sequence: 113,
            last_sequence: 113,
            previous_sequence: Some(112),
            timestamp: ts(1_700_000_005_000),
            asks: ask_removals,
            bids: vec![],
        });
    }
    harness.pump_frames(3, 16.6);
    let ask_veil_clamped = harness
        .window()
        .node_motion(ask_veil)
        .rect_override()
        .unwrap();
    let bid_veil_full = harness
        .window()
        .node_motion(bid_veil)
        .rect_override()
        .unwrap();
    assert!((bid_veil_full[3] - 5.0 * row_h).abs() <= 0.5);
    assert!(
        (ask_veil_clamped[3] - 3.0 * row_h).abs() <= 0.5,
        "opposite side mirror must clamp to available 3 ask levels, got height {}",
        ask_veil_clamped[3]
    );

    {
        let guard = ws_producer.lock().unwrap();
        let prod = guard.as_ref().expect("ws producer");
        let mut restore_asks = Vec::new();
        for i in 3..25 {
            restore_asks.push(OrderBookLevel {
                price: Decimal::from(1001 + i),
                quantity: Decimal::from(2),
            });
        }
        let mut extra_bids = Vec::new();
        for i in 20..25 {
            extra_bids.push(OrderBookLevel {
                price: Decimal::from(1000 - i),
                quantity: Decimal::from(1),
            });
        }
        let _ = prod.try_push(OrderBookUpdate {
            listing: btc_key,
            is_snapshot: false,
            first_sequence: 114,
            last_sequence: 114,
            previous_sequence: Some(113),
            timestamp: ts(1_700_000_006_000),
            asks: restore_asks,
            bids: extra_bids,
        });
    }
    harness.pump_frames(3, 16.6);

    harness.wheel_px(
        hover_x,
        bids_list.y + 20.0,
        0.0,
        row_h * 3.0,
        Modifiers::empty(),
    );
    harness.pump_frames(2, 16.6);
    harness.hover(hover_x, bids_list.y + 2.5 * row_h);
    harness.pump_frames(2, 16.6);
    let scrolled_hover = order_book_view(&harness)
        .active_hover()
        .expect("scrolled hover");
    assert_eq!(scrolled_hover.side, BookSide::Bid);
    assert_eq!(scrolled_hover.visible_slot, 2);
    assert!(
        scrolled_hover.rank > 2,
        "scrolled hover must match true book rank, got {:?}",
        scrolled_hover
    );
    let scrolled_card = order_book_view(&harness)
        .hover_card_node()
        .expect("scrolled hover card");
    assert!(
        harness
            .window()
            .node_motion(scrolled_card)
            .opacity
            .is_some_and(|op| op > 0.0)
    );
    let expected_ask_mirror_h = ((scrolled_hover.rank + 1) as f32 * row_h).min(asks_list.height);
    let actual_ask_mirror_h = harness
        .window()
        .node_motion(ask_veil)
        .rect_override()
        .unwrap()[3];
    assert!(
        (actual_ask_mirror_h - expected_ask_mirror_h).abs() <= row_h + 1.0,
        "mirror ask hover must track true scrolled rank"
    );

    harness.hover(10.0, 10.0);
    harness.pump_frames(2, 16.6);
    assert!(order_book_view(&harness).active_hover().is_none());
    assert!(order_book_view(&harness).hover_card_node().is_none());
    assert_eq!(harness.window().node_motion(bid_veil).opacity, Some(0.0));
    assert_eq!(harness.window().node_motion(ask_veil).opacity, Some(0.0));
    assert!(
        harness
            .window()
            .node_motion(scrolled_card)
            .opacity
            .is_none_or(|op| op < 1.0)
    );
    harness.pump_until_idle(40);
    assert!(harness.window().is_alive(scrolled_card));
    assert_eq!(
        harness.window().node_motion(scrolled_card).opacity,
        Some(0.0)
    );
    assert_no_visible_text_overlap(harness.window());
}

#[test]
fn ws_first_snapshot_sync_buffered_retry_live_delta_gap_resync_and_ui_gates() {
    let route = spot_route();
    let (btc_key, btc_info) = spot_listing(&route, "BTC", "USDT", "BTCUSDT", "0.01", "0.001");
    let btc_sel = InstrumentSelection::new(btc_key.clone());

    let order_log: Arc<Mutex<Vec<&'static str>>> = Arc::new(Mutex::new(Vec::new()));
    let fetch_count = Arc::new(AtomicUsize::new(0));
    let ws_producer: Arc<Mutex<Option<StreamProducer<OrderBookUpdate>>>> =
        Arc::new(Mutex::new(None));

    let hub = Arc::new(MockOrderBookHub::new());
    hub.set_catalog(vec![spot_scope(&route)], vec![btc_info]);

    {
        let order_log = Arc::clone(&order_log);
        let ws_producer = Arc::clone(&ws_producer);
        let btc_key = btc_key.clone();
        hub.set_on_subscribe_order_book(move |_listing, _depth| {
            order_log.lock().unwrap().push("subscribe");
            let (prod, stream) = data_stream_channel(64);
            let buffered_delta = OrderBookUpdate {
                listing: btc_key.clone(),
                is_snapshot: false,
                first_sequence: 105,
                last_sequence: 105,
                previous_sequence: Some(104),
                timestamp: ts(1_700_000_000_100),
                asks: levels(&[("50001.20", "4.500")]),
                bids: levels(&[("49999.80", "5.250")]),
            };
            let _ = prod.try_push(buffered_delta);
            *ws_producer.lock().unwrap() = Some(prod);
            Ok(stream)
        });
    }

    {
        let order_log = Arc::clone(&order_log);
        let fetch_count = Arc::clone(&fetch_count);
        let btc_key = btc_key.clone();
        hub.set_on_order_book(move |_listing, _depth| {
            order_log.lock().unwrap().push("fetch");
            let call = fetch_count.fetch_add(1, Ordering::AcqRel) + 1;
            let book = match call {
                1 => OrderBookSnapshot {
                    listing: btc_key.clone(),
                    sequence: 100,
                    timestamp: ts(1_700_000_000_000),
                    asks: levels(&[("50001.00", "1.000")]),
                    bids: levels(&[("49999.00", "1.000")]),
                },
                2 => {
                    let mut ask_pairs = Vec::with_capacity(20);
                    let mut bid_pairs = Vec::with_capacity(20);
                    for i in 0..20 {
                        ask_pairs.push((
                            format!("{:.2}", 50001.00 + (i as f64) * 0.10),
                            format!("{:.3}", 1.0 + (i as f64) * 0.25),
                        ));
                        bid_pairs.push((
                            format!("{:.2}", 49999.50 - (i as f64) * 0.10),
                            format!("{:.3}", 1.5 + (i as f64) * 0.20),
                        ));
                    }
                    let ask_refs: Vec<(&str, &str)> = ask_pairs
                        .iter()
                        .map(|(p, q)| (p.as_str(), q.as_str()))
                        .collect();
                    let bid_refs: Vec<(&str, &str)> = bid_pairs
                        .iter()
                        .map(|(p, q)| (p.as_str(), q.as_str()))
                        .collect();
                    OrderBookSnapshot {
                        listing: btc_key.clone(),
                        sequence: 104,
                        timestamp: ts(1_700_000_000_050),
                        asks: levels(&ask_refs),
                        bids: levels(&bid_refs),
                    }
                }
                _ => OrderBookSnapshot {
                    listing: btc_key.clone(),
                    sequence: 200,
                    timestamp: ts(1_700_000_005_000),
                    asks: levels(&[("52001.00", "2.000"), ("52002.00", "3.000")]),
                    bids: levels(&[("51999.00", "4.000"), ("51998.00", "2.500")]),
                },
            };
            Ok(book)
        });
    }

    let tabs = vec![tab_spec(Some(btc_sel), &OrderBookTabConfig::default())];
    let hub_setup = Arc::clone(&hub);
    let mut harness = WidgetHarness::for_widget::<OrderBookWidget>(
        i18n_locales::catalog::embedded(),
        InstrumentTabsConfig::from_tabs(tabs, 0),
        move |_runtime, services, _host| {
            register_hub(services, &hub_setup);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("50001.20"))
    });
    harness.pump_until_idle(60);

    let log = order_log.lock().unwrap().clone();
    assert!(log.len() >= 3);
    assert_eq!(log[0], "subscribe");
    assert_eq!(log[1], "fetch");
    assert_eq!(log[2], "fetch");

    assert_contains_text(harness.window(), "Price (USDT)");
    assert_contains_text(harness.window(), "Amount (BTC)");
    assert_contains_text(harness.window(), "Total (BTC)");
    assert_contains_text(harness.window(), "50001.20");
    assert_contains_text(harness.window(), "49999.80");
    assert_contains_text(harness.window(), "Spread 1.20");
    assert_no_visible_text_overlap(harness.window());

    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Table,
        "Live market depth",
    );
    assert_has_a11y_role(harness.window(), accesskit::Role::List, "Asks");
    assert_has_a11y_role(harness.window(), accesskit::Role::List, "Bids");
    assert_has_a11y_role(harness.window(), accesskit::Role::Status, "Mid price");
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Meter,
        "Order book imbalance",
    );
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::ComboBox,
        "Order book price grouping",
    );
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::ComboBox,
        "Order book visible rows",
    );
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::ColumnHeader,
        "Price (USDT)",
    );

    let pane_container = harness
        .manager
        .stage()
        .pane_container(&harness.primary_pane)
        .expect("pane container");
    let pane_rect = harness.rect_of(pane_container);
    let before_delta_img = harness.readback();
    assert_not_blank(&before_delta_img);
    assert_region_non_uniform(&before_delta_img, pane_rect);

    {
        let guard = ws_producer.lock().unwrap();
        let prod = guard.as_ref().expect("active ws producer");
        let live_delta = OrderBookUpdate {
            listing: btc_key.clone(),
            is_snapshot: false,
            first_sequence: 106,
            last_sequence: 106,
            previous_sequence: Some(105),
            timestamp: ts(1_700_000_001_000),
            asks: levels(&[("50001.00", "0")]),
            bids: levels(&[("50000.40", "150.000")]),
        };
        let _ = prod.try_push(live_delta);
    }

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("50000.40"))
    });
    harness.pump_until_idle(60);

    let after_delta_img = harness.readback();
    assert_region_changed(&before_delta_img, &after_delta_img, pane_rect, 0.001);
    assert_no_visible_text_overlap(harness.window());

    let bids_node =
        find_node_by_a11y(harness.window(), accesskit::Role::List, "Bids").expect("bids list node");
    harness.wheel_px(
        bids_node.x + bids_node.width * 0.5,
        bids_node.y + bids_node.height * 0.5,
        0.0,
        120.0,
        Modifiers::empty(),
    );
    harness.pump_frames(2, 16.6);
    assert_no_visible_text_overlap(harness.window());

    {
        let guard = ws_producer.lock().unwrap();
        let prod = guard.as_ref().expect("active ws producer");
        let gap_delta = OrderBookUpdate {
            listing: btc_key,
            is_snapshot: false,
            first_sequence: 200,
            last_sequence: 200,
            previous_sequence: Some(199),
            timestamp: ts(1_700_000_004_000),
            asks: levels(&[("52001.00", "2.000")]),
            bids: levels(&[("51999.00", "4.000")]),
        };
        let _ = prod.try_push(gap_delta);
    }

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("52001.00"))
    });
    assert!(fetch_count.load(Ordering::Acquire) >= 3);
    assert_contains_text(harness.window(), "51999.00");
    assert_contains_text(harness.window(), "52000.00");
    assert_contains_text(harness.window(), "Spread 2.00");

    harness.set_time_zone(UtcOffset::from_hms(8, 0, 0).expect("valid offset"));
    harness.set_reduce_motion(true);
    harness.run_standard_ui_gates();
    harness.resize(420.0, 340.0);
    harness.pump_frames(2, 16.6);
    assert_no_visible_text_overlap(harness.window());
    harness.resize(1280.0, 800.0);
    harness.pump_until_idle(60);
}

#[test]
fn price_step_and_window_select_ui_grouping_and_config_persistence() {
    let route = spot_route();
    let (btc_key, btc_info) = spot_listing(&route, "BTC", "USDT", "BTCUSDT", "0.01", "0.001");
    let btc_sel = InstrumentSelection::new(btc_key.clone());

    let hub = Arc::new(MockOrderBookHub::new());
    hub.set_catalog(vec![spot_scope(&route)], vec![btc_info]);
    let ws_hold: Arc<Mutex<Vec<StreamProducer<OrderBookUpdate>>>> =
        Arc::new(Mutex::new(Vec::new()));
    {
        let hold = Arc::clone(&ws_hold);
        hub.set_on_subscribe_order_book(move |_listing, _depth| {
            let (prod, stream) = data_stream_channel(64);
            hold.lock().unwrap().push(prod);
            Ok(stream)
        });
    }
    {
        hub.set_on_order_book(move |_listing, _depth| {
            let mut asks = levels(&[
                ("500.01", "2.000"),
                ("500.45", "3.000"),
                ("501.05", "1.000"),
                ("505.00", "2.000"),
            ]);
            let mut bids = levels(&[
                ("499.95", "4.000"),
                ("499.10", "6.000"),
                ("498.80", "3.000"),
                ("495.00", "2.000"),
            ]);
            for i in 1..=60u64 {
                asks.push(make_level(
                    &format!("{:.2}", 505.0 + i as f64 * 0.10),
                    "1.000",
                ));
                bids.push(make_level(
                    &format!("{:.2}", 495.0 - i as f64 * 0.10),
                    "1.000",
                ));
            }
            Ok(OrderBookSnapshot {
                listing: btc_key.clone(),
                sequence: 50,
                timestamp: ts(1_700_000_000_000),
                asks,
                bids,
            })
        });
    }

    let invalid_tab = raw_tab_spec(Some(btc_sel), r#"{"price_step":"0.015","window_size":999}"#);
    let hub_setup = Arc::clone(&hub);
    let mut harness = WidgetHarness::for_widget::<OrderBookWidget>(
        i18n_locales::catalog::embedded(),
        InstrumentTabsConfig::from_tabs(vec![invalid_tab], 0),
        move |_runtime, services, _host| {
            register_hub(services, &hub_setup);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("500.01"))
    });
    harness.pump_until_idle(60);

    let normalized_doc = harness
        .spy
        .last_saved_document()
        .expect("invalid config on load should mark config_dirty");
    let normalized_cfg = extract_tab_config(&normalized_doc, 0);
    assert_eq!(normalized_cfg.price_step, None);
    assert_eq!(normalized_cfg.window_size, None);

    assert_contains_text(harness.window(), "500.01");
    assert_contains_text(harness.window(), "500.45");
    assert_contains_text(harness.window(), "499.95");
    assert_contains_text(harness.window(), "499.10");

    harness.click_a11y(accesskit::Role::ComboBox, "Order book price grouping");
    harness.pump_frames(2, 16.6);
    assert_has_a11y_role(harness.window(), accesskit::Role::ListBox, "options");
    assert_no_visible_text_overlap(harness.window());

    click_exact_option(&mut harness, "1");
    harness.pump_frames(3, 16.6);

    assert_contains_text(harness.window(), "501");
    assert_contains_text(harness.window(), "5.000");
    assert_contains_text(harness.window(), "502");
    assert_contains_text(harness.window(), "499");
    assert_contains_text(harness.window(), "10.000");
    assert_contains_text(harness.window(), "498");
    assert_contains_text(harness.window(), "499.98");
    assert_contains_text(harness.window(), "Spread 0.06");
    assert_not_contains_text(harness.window(), "500.01");
    assert_not_contains_text(harness.window(), "499.95");

    let saved_after_step = harness
        .spy
        .last_saved_document()
        .expect("saved doc after step select");
    let cfg_after_step = extract_tab_config(&saved_after_step, 0);
    assert_eq!(cfg_after_step.price_step, Some(dec("1")));

    harness.click_a11y(accesskit::Role::ComboBox, "Order book visible rows");
    harness.pump_frames(2, 16.6);
    click_exact_option(&mut harness, "50 rows");
    harness.pump_frames(3, 16.6);

    let saved_after_window = harness
        .spy
        .last_saved_document()
        .expect("saved doc after window select");
    let cfg_after_window = extract_tab_config(&saved_after_window, 0);
    assert_eq!(cfg_after_window.price_step, Some(dec("1")));
    assert_eq!(cfg_after_window.window_size, Some(50));

    assert_no_visible_text_overlap(harness.window());
    harness.pump_until_idle(60);
}

#[test]
fn shallow_depth_route_adapts_window_options_and_persists() {
    let route = spot_route();
    let (btc_key, btc_info) = spot_listing(&route, "BTC", "USDT", "BTCUSDT", "0.1", "0.01");
    let btc_sel = InstrumentSelection::new(btc_key.clone());

    let hub = Arc::new(MockOrderBookHub::new());
    hub.set_catalog(vec![spot_scope(&route)], vec![btc_info]);
    hub.set_order_book_depth(route, 20);

    let ws_hold: Arc<Mutex<Vec<StreamProducer<OrderBookUpdate>>>> =
        Arc::new(Mutex::new(Vec::new()));
    {
        let hold = Arc::clone(&ws_hold);
        hub.set_on_subscribe_order_book(move |_listing, _depth| {
            let (prod, stream) = data_stream_channel(64);
            hold.lock().unwrap().push(prod);
            Ok(stream)
        });
    }
    {
        hub.set_on_order_book(move |_listing, _depth| {
            let mut ask_pairs = Vec::with_capacity(20);
            let mut bid_pairs = Vec::with_capacity(20);
            for i in 0..20 {
                ask_pairs.push((
                    format!("{:.1}", 200.1 + (i as f64) * 0.1),
                    "1.00".to_owned(),
                ));
                bid_pairs.push((
                    format!("{:.1}", 199.9 - (i as f64) * 0.1),
                    "1.00".to_owned(),
                ));
            }
            let ask_refs: Vec<(&str, &str)> = ask_pairs
                .iter()
                .map(|(p, q)| (p.as_str(), q.as_str()))
                .collect();
            let bid_refs: Vec<(&str, &str)> = bid_pairs
                .iter()
                .map(|(p, q)| (p.as_str(), q.as_str()))
                .collect();
            Ok(OrderBookSnapshot {
                listing: btc_key.clone(),
                sequence: 1,
                timestamp: ts(1_700_000_000_000),
                asks: levels(&ask_refs),
                bids: levels(&bid_refs),
            })
        });
    }

    let tabs = vec![tab_spec(Some(btc_sel), &OrderBookTabConfig::default())];
    let hub_setup = Arc::clone(&hub);
    let mut harness = WidgetHarness::for_widget::<OrderBookWidget>(
        i18n_locales::catalog::embedded(),
        InstrumentTabsConfig::from_tabs(tabs, 0),
        move |_runtime, services, _host| {
            register_hub(services, &hub_setup);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("200.1"))
    });
    harness.pump_until_idle(60);

    assert!(
        harness.spy.last_saved_document().is_none(),
        "default config on shallow venue must adapt to 20 rows without dirty rewrite"
    );
    assert_eq!(
        order_book_view(&harness)
            .displayed_depth_ladder()
            .iter()
            .collect::<Vec<_>>(),
        vec![5, 10, 15, 20]
    );
    assert_contains_text(harness.window(), "20 rows");

    harness.click_a11y(accesskit::Role::ComboBox, "Order book visible rows");
    harness.pump_frames(2, 16.6);
    assert_contains_text(harness.window(), "5 rows");
    assert_contains_text(harness.window(), "10 rows");
    assert_contains_text(harness.window(), "15 rows");
    assert_contains_text(harness.window(), "20 rows");
    assert_not_contains_text(harness.window(), "25 rows");
    assert_not_contains_text(harness.window(), "50 rows");
    assert_not_contains_text(harness.window(), "100 rows");

    click_exact_option(&mut harness, "5 rows");
    harness.pump_frames(3, 16.6);

    let saved = harness
        .spy
        .last_saved_document()
        .expect("saved shallow window");
    assert_eq!(extract_tab_config(&saved, 0).window_size, Some(5));
    assert_contains_text(harness.window(), "200.5");
    assert_not_contains_text(harness.window(), "200.6");
    assert_no_visible_text_overlap(harness.window());
    harness.pump_until_idle(60);
}

#[test]
fn multi_tab_warm_cache_workspace_restore_and_follow_group_sync() {
    let route = spot_route();
    let (btc_key, btc_info) = spot_listing(&route, "BTC", "USDT", "BTCUSDT", "0.01", "0.001");
    let (eth_key, eth_info) = spot_listing(&route, "ETH", "USDT", "ETHUSDT", "0.01", "0.01");
    let btc_sel = InstrumentSelection::new(btc_key.clone());
    let eth_sel = InstrumentSelection::new(eth_key.clone());

    let block_btc = Arc::new(AtomicBool::new(false));
    let hub = Arc::new(MockOrderBookHub::new());
    hub.set_catalog(vec![spot_scope(&route)], vec![btc_info, eth_info]);
    let ws_hold: Arc<Mutex<Vec<StreamProducer<OrderBookUpdate>>>> =
        Arc::new(Mutex::new(Vec::new()));

    {
        let hold = Arc::clone(&ws_hold);
        hub.set_on_subscribe_order_book(move |_listing, _depth| {
            let (prod, stream) = data_stream_channel(64);
            hold.lock().unwrap().push(prod);
            Ok(stream)
        });
    }
    {
        let block_btc = Arc::clone(&block_btc);
        hub.set_on_order_book(move |listing, _depth| {
            if listing == btc_key {
                if block_btc.load(Ordering::Acquire) {
                    return Err(MarketError::InvalidRequest {
                        reason: SmolStr::new_static("gated"),
                    });
                }
                Ok(OrderBookSnapshot {
                    listing: btc_key.clone(),
                    sequence: 10,
                    timestamp: ts(1_700_000_000_000),
                    asks: levels(&[("61001.00", "2.000")]),
                    bids: levels(&[("60999.00", "3.000")]),
                })
            } else if listing == eth_key {
                Ok(OrderBookSnapshot {
                    listing: eth_key.clone(),
                    sequence: 20,
                    timestamp: ts(1_700_000_000_000),
                    asks: levels(&[("3201.00", "10.00")]),
                    bids: levels(&[("3199.00", "12.00")]),
                })
            } else {
                panic!("unexpected listing");
            }
        });
    }

    let btc_tab_id = TabId::generate();
    let eth_tab_id = TabId::generate();
    let initial_tabs = vec![
        InstrumentTabEntry {
            id: btc_tab_id.clone(),
            selection: Some(btc_sel),
            pinned: true,
            config: OrderBookTabConfig::default(),
        },
        InstrumentTabEntry {
            id: eth_tab_id.clone(),
            selection: Some(eth_sel.clone()),
            pinned: true,
            config: OrderBookTabConfig::default(),
        },
    ];

    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<OrderBookWidget>()
        .expect("register order_book");
    let primary_pane_id = PaneId::generate();
    let ws1_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws1_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws1_id.clone(),
            name: SmolStr::new_static("Primary"),
            layout: WorkspaceLayout::Pane {
                pane: PaneSpec {
                    id: primary_pane_id.clone(),
                    content: PaneContentSpec::Widget {
                        widget_id: SmolStr::new_static("kytrix.order_book"),
                        config: Some(
                            VersionedWidgetConfig::encode(&InstrumentTabsConfig::from_tabs(
                                initial_tabs,
                                0,
                            ))
                            .unwrap(),
                        ),
                    },
                    follow_group: Some(FollowGroup::GROUP_1),
                },
            },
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
        move |_runtime, services, _host| {
            register_hub(services, &hub_setup);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("61001.00"))
    });
    harness.pump_until_idle(60);

    let second_pane_id = {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("window");
        let mut env = StageEnv::new(window, reactive, &harness.registry, &harness.host);
        let new_pane = harness
            .manager
            .split_pane(
                &primary_pane_id,
                SplitOrientation::Horizontal,
                SplitPlacement::After,
                &mut env,
            )
            .expect("split pane");
        assert!(harness.manager.set_pane_widget(
            &new_pane,
            &WidgetId::new_static("kytrix.order_book"),
            env.window,
            env.reactive,
            env.registry,
            env.host,
        ));
        assert!(harness.manager.stage_mut().set_pane_follow_group(
            &new_pane,
            Some(FollowGroup::GROUP_1),
            env.window,
            env.reactive,
            env.host,
        ));
        new_pane
    };
    harness.pump_frames(3, 16.6);

    assert!(activate_order_book_tab(
        &mut harness,
        &primary_pane_id,
        &eth_tab_id
    ));

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts()
            .iter()
            .filter(|t| t.contains("3201.00"))
            .count()
            >= 2
    });
    assert_eq!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<OrderBookWidget>(&second_pane_id)
            .expect("follower order book")
            .tabs()
            .active_selection(),
        Some(eth_sel)
    );

    block_btc.store(true, Ordering::Release);
    assert!(activate_order_book_tab(
        &mut harness,
        &primary_pane_id,
        &btc_tab_id
    ));
    harness.pump_frame(16.6);
    assert_contains_text(harness.window(), "61001.00");
    assert_contains_text(harness.window(), "60999.00");

    let ws2_id = {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("window");
        harness
            .manager
            .add_workspace(
                "Secondary",
                window,
                reactive,
                &harness.registry,
                &harness.host,
            )
            .expect("add workspace")
    };
    harness.pump_frame(16.6);
    assert_not_contains_text(harness.window(), "61001.00");

    {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("window");
        assert!(harness.manager.switch_workspace(
            &ws1_id,
            window,
            reactive,
            &harness.registry,
            &harness.host,
        ));
    }
    let _ = ws2_id;
    harness.pump_frame(16.6);
    assert_contains_text(harness.window(), "61001.00");
    assert_contains_text(harness.window(), "60999.00");

    block_btc.store(false, Ordering::Release);
    harness.pump_until_idle(60);
    assert_no_visible_text_overlap(harness.window());
}

#[test]
fn error_retry_empty_waiting_and_unloaded_market_recovery() {
    let route = spot_route();
    let (btc_key, btc_info) = spot_listing(&route, "BTC", "USDT", "BTCUSDT", "0.01", "0.001");
    let btc_sel = InstrumentSelection::new(btc_key.clone());

    let empty_harness_tabs = vec![tab_spec(None, &OrderBookTabConfig::default())];
    let mut waiting_harness = WidgetHarness::for_widget::<OrderBookWidget>(
        i18n_locales::catalog::embedded(),
        InstrumentTabsConfig::from_tabs(empty_harness_tabs, 0),
        |_runtime, _services, _host| {},
    );
    waiting_harness.pump_frames(2, 16.6);
    assert_contains_text(waiting_harness.window(), "Select instrument");
    assert_not_contains_text(waiting_harness.window(), "<p");
    waiting_harness.set_language(Locale::ZhCn);
    assert_contains_text(waiting_harness.window(), "选择标的");
    waiting_harness.set_language(Locale::En);
    assert_no_visible_text_overlap(waiting_harness.window());
    waiting_harness.pump_until_idle(30);

    let fail_first = Arc::new(AtomicBool::new(true));
    let return_empty = Arc::new(AtomicBool::new(false));
    let ws_producer: Arc<Mutex<Option<StreamProducer<OrderBookUpdate>>>> =
        Arc::new(Mutex::new(None));
    let hub = Arc::new(MockOrderBookHub::new());

    {
        let ws_producer = Arc::clone(&ws_producer);
        hub.set_on_subscribe_order_book(move |_listing, _depth| {
            let (prod, stream) = data_stream_channel(64);
            *ws_producer.lock().unwrap() = Some(prod);
            Ok(stream)
        });
    }
    {
        let fail_first = Arc::clone(&fail_first);
        let return_empty = Arc::clone(&return_empty);
        let btc_key = btc_key.clone();
        hub.set_on_order_book(move |_listing, _depth| {
            if fail_first.swap(false, Ordering::AcqRel) {
                return Err(MarketError::RateLimited);
            }
            if return_empty.load(Ordering::Acquire) {
                return Ok(OrderBookSnapshot {
                    listing: btc_key.clone(),
                    sequence: 1,
                    timestamp: ts(1_700_000_000_000),
                    asks: Vec::new(),
                    bids: Vec::new(),
                });
            }
            Ok(OrderBookSnapshot {
                listing: btc_key.clone(),
                sequence: 1,
                timestamp: ts(1_700_000_000_000),
                asks: levels(&[("41001.00", "2.000")]),
                bids: levels(&[("40999.00", "3.000")]),
            })
        });
    }

    let hub_setup = Arc::clone(&hub);
    let mut harness = WidgetHarness::for_widget::<OrderBookWidget>(
        i18n_locales::catalog::embedded(),
        InstrumentTabsConfig::from_tabs(
            vec![tab_spec(Some(btc_sel), &OrderBookTabConfig::default())],
            0,
        ),
        move |_runtime, services, _host| {
            register_hub(services, &hub_setup);
        },
    );

    harness.pump_frames(2, 16.6);
    assert_contains_text(harness.window(), "Binance Disconnected");
    assert_contains_text(harness.window(), "Connect Binance");
    assert_contains_text(harness.window(), "Switch Instrument");
    assert_no_visible_text_overlap(harness.window());
    harness.pump_until_idle(30);

    hub.set_catalog(vec![spot_scope(&route)], vec![btc_info]);
    harness.bump_catalog();

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("Retry"))
    });
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Retry");
    harness.pump_until_idle(30);

    return_empty.store(true, Ordering::Release);
    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("No data"))
    });
    assert_no_visible_text_overlap(harness.window());
    harness.pump_until_idle(30);

    {
        let guard = ws_producer.lock().unwrap();
        let prod = guard.as_ref().expect("ws producer after empty sync");
        let _ = prod.try_push(OrderBookUpdate {
            listing: btc_key,
            is_snapshot: false,
            first_sequence: 2,
            last_sequence: 2,
            previous_sequence: Some(1),
            timestamp: ts(1_700_000_001_000),
            asks: levels(&[("41001.00", "2.000")]),
            bids: levels(&[("40999.00", "3.000")]),
        });
    }

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("41001.00"))
    });
    assert_contains_text(harness.window(), "40999.00");
    harness.pump_until_idle(60);

    return_empty.store(false, Ordering::Release);
    {
        let prod = ws_producer
            .lock()
            .unwrap()
            .take()
            .expect("ws producer active");
        prod.close(StreamCloseReason::Disconnected);
    }
    harness.pump_until(Duration::from_secs(3), |h| {
        find_node_by_a11y(h.window(), accesskit::Role::Alert, "disconnected").is_some()
            || h.visible_texts().iter().any(|t| t.contains("Retry"))
    });
    assert_contains_text(harness.window(), "41001.00");

    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("41001.00"))
            && !h.visible_texts().iter().any(|t| t.contains("Retry"))
    });

    let intl = harness.readback();
    harness.set_market_scheme(MarketColorScheme::Asia);
    let asia = harness.readback();
    let full = LogicalRect::new(
        px(0.0),
        px(0.0),
        px(intl.width as f32),
        px(intl.height as f32),
    );
    assert_region_changed(&intl, &asia, full, 0.01);
    harness.set_market_scheme(MarketColorScheme::International);
    assert_no_visible_text_overlap(harness.window());
    harness.pump_until_idle(60);
}

#[test]
fn fractional_dpi_depth_bars_and_hover_align_with_text_rows_across_all_ranks() {
    let route = spot_route();
    let (btc_key, btc_info) = spot_listing(&route, "BTC", "USDT", "BTCUSDT", "1", "0.01");
    let btc_sel = InstrumentSelection::new(btc_key.clone());

    let hub = Arc::new(MockOrderBookHub::new());
    hub.set_catalog(vec![spot_scope(&route)], vec![btc_info]);
    let ws_hold: Arc<Mutex<Vec<StreamProducer<OrderBookUpdate>>>> =
        Arc::new(Mutex::new(Vec::new()));
    {
        let hold = Arc::clone(&ws_hold);
        hub.set_on_subscribe_order_book(move |_listing, _depth| {
            let (prod, stream) = data_stream_channel(64);
            hold.lock().unwrap().push(prod);
            Ok(stream)
        });
    }
    {
        let bk = btc_key;
        hub.set_on_order_book(move |_listing, _depth| {
            let mut asks = Vec::new();
            let mut bids = Vec::new();
            for i in 0..30 {
                asks.push(OrderBookLevel {
                    price: Decimal::from(47566 + i),
                    quantity: Decimal::from(10 + i * 3),
                });
                bids.push(OrderBookLevel {
                    price: Decimal::from(47565 - i),
                    quantity: Decimal::from(12 + i * 2),
                });
            }
            Ok(OrderBookSnapshot {
                listing: bk.clone(),
                sequence: 1,
                timestamp: ts(1_700_000_000_000),
                asks,
                bids,
            })
        });
    }

    let hub_setup = Arc::clone(&hub);
    let mut harness = WidgetHarness::for_widget::<OrderBookWidget>(
        i18n_locales::catalog::embedded(),
        InstrumentTabsConfig::from_tabs(
            vec![tab_spec(Some(btc_sel), &OrderBookTabConfig::default())],
            0,
        ),
        move |_rt, services, _host| register_hub(services, &hub_setup),
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "47566")
    });

    for dpr in [1.00f32, 1.25, 1.50, 1.75, 2.00] {
        harness.headless.resize_window(
            harness.win,
            LogicalSize::new(px(900.0), px(1360.0)),
            ScaleFactor::new(dpr),
        );
        harness.pump_frames(4, 16.6);
        harness.pump_until_idle(60);

        let asks_list =
            find_node_by_a11y(harness.window(), accesskit::Role::List, "Asks").expect("asks list");
        let bids_list =
            find_node_by_a11y(harness.window(), accesskit::Role::List, "Bids").expect("bids list");
        let (ask_veil, ask_edge, ask_line) = order_book_view(&harness).hover_nodes(BookSide::Ask);
        let (bid_veil, bid_edge, bid_line) = order_book_view(&harness).hover_nodes(BookSide::Bid);

        let mut ask_count = 0usize;
        let mut bid_count = 0usize;
        for slot in 0..25 {
            if let (Some(row_node), Some(bar_node)) = (
                order_book_view(&harness).side_row_node(BookSide::Ask, slot),
                order_book_view(&harness).side_bar_node(BookSide::Ask, slot),
            ) && harness.window().visual_style(row_node).unwrap().opacity > 0.5
            {
                ask_count = slot + 1;
                let row_r = harness.window().node_screen_rect(row_node);
                let bar_r = harness
                    .window()
                    .node_motion(bar_node)
                    .rect_override()
                    .expect("ask bar rect");
                let row_cy = row_r.origin.y.value() + row_r.size.height.value() * 0.5;
                let bar_cy = bar_r[1] + bar_r[3] * 0.5;
                assert!(
                    (bar_cy - row_cy).abs() <= 0.1,
                    "dpr={dpr} ask slot={slot} vertical drift: bar_cy={bar_cy} row_cy={row_cy} bar_r={bar_r:?} row_r={row_r:?}"
                );
                assert!(
                    row_r.origin.y.value() >= asks_list.y - 0.1,
                    "dpr={dpr} ask slot={slot} clipped above slot: row_top={} slot_top={}",
                    row_r.origin.y.value(),
                    asks_list.y
                );
            }
            if let (Some(row_node), Some(bar_node)) = (
                order_book_view(&harness).side_row_node(BookSide::Bid, slot),
                order_book_view(&harness).side_bar_node(BookSide::Bid, slot),
            ) && harness.window().visual_style(row_node).unwrap().opacity > 0.5
            {
                bid_count = slot + 1;
                let row_r = harness.window().node_screen_rect(row_node);
                let bar_r = harness
                    .window()
                    .node_motion(bar_node)
                    .rect_override()
                    .expect("bid bar rect");
                let row_cy = row_r.origin.y.value() + row_r.size.height.value() * 0.5;
                let bar_cy = bar_r[1] + bar_r[3] * 0.5;
                assert!(
                    (bar_cy - row_cy).abs() <= 0.1,
                    "dpr={dpr} bid slot={slot} vertical drift: bar_cy={bar_cy} row_cy={row_cy} bar_r={bar_r:?} row_r={row_r:?}"
                );
                assert!(
                    row_r.origin.y.value() + row_r.size.height.value()
                        <= bids_list.y + bids_list.height + 0.1,
                    "dpr={dpr} bid slot={slot} clipped below slot"
                );
            }
        }
        assert!(
            ask_count >= 15 && bid_count >= 15,
            "dpr={dpr} expected deep visible ladder, got asks={ask_count} bids={bid_count}"
        );

        let target_slot = ask_count.min(bid_count) - 1;
        let bid_row_0 = harness.window().node_screen_rect(
            order_book_view(&harness)
                .side_row_node(BookSide::Bid, 0)
                .unwrap(),
        );
        let bid_row_last = harness.window().node_screen_rect(
            order_book_view(&harness)
                .side_row_node(BookSide::Bid, target_slot)
                .unwrap(),
        );
        let ask_row_0 = harness.window().node_screen_rect(
            order_book_view(&harness)
                .side_row_node(BookSide::Ask, 0)
                .unwrap(),
        );
        let ask_row_last = harness.window().node_screen_rect(
            order_book_view(&harness)
                .side_row_node(BookSide::Ask, target_slot)
                .unwrap(),
        );

        let hover_x = bids_list.x + bids_list.width * 0.5;
        let hover_y = bid_row_last.origin.y.value() + bid_row_last.size.height.value() * 0.5;
        harness.hover(hover_x, hover_y);
        harness.pump_frames(2, 16.6);

        let active = order_book_view(&harness)
            .active_hover()
            .expect("active hover on last visible bid row");
        assert_eq!(active.side, BookSide::Bid);
        assert_eq!(
            active.rank, target_slot,
            "dpr={dpr} hover hit-test rank mismatch"
        );

        let bid_edge_r = harness
            .window()
            .node_motion(bid_edge)
            .rect_override()
            .expect("bid edge rect");
        let ask_edge_r = harness
            .window()
            .node_motion(ask_edge)
            .rect_override()
            .expect("ask edge rect");
        let bid_veil_r = harness
            .window()
            .node_motion(bid_veil)
            .rect_override()
            .expect("bid veil rect");
        let ask_veil_r = harness
            .window()
            .node_motion(ask_veil)
            .rect_override()
            .expect("ask veil rect");
        let bid_line_r = harness
            .window()
            .node_motion(bid_line)
            .rect_override()
            .expect("bid line rect");
        let ask_line_r = harness
            .window()
            .node_motion(ask_line)
            .rect_override()
            .expect("ask line rect");

        assert!(
            (bid_edge_r[1] - bid_row_last.origin.y.value()).abs() <= 0.1
                && (bid_edge_r[3] - bid_row_last.size.height.value()).abs() <= 0.1,
            "dpr={dpr} bid edge hover misaligned: edge={bid_edge_r:?} row={bid_row_last:?}"
        );
        assert!(
            (ask_edge_r[1] - ask_row_last.origin.y.value()).abs() <= 0.1
                && (ask_edge_r[3] - ask_row_last.size.height.value()).abs() <= 0.1,
            "dpr={dpr} ask mirror edge hover misaligned: edge={ask_edge_r:?} row={ask_row_last:?}"
        );
        let expected_bid_range_h = bid_row_last.origin.y.value() + bid_row_last.size.height.value()
            - bid_row_0.origin.y.value();
        let expected_ask_range_h = ask_row_0.origin.y.value() + ask_row_0.size.height.value()
            - ask_row_last.origin.y.value();
        assert!(
            (bid_veil_r[1] - bid_row_0.origin.y.value()).abs() <= 0.1
                && (bid_veil_r[3] - expected_bid_range_h).abs() <= 0.1,
            "dpr={dpr} bid veil misaligned"
        );
        assert!(
            (ask_veil_r[1] - ask_row_last.origin.y.value()).abs() <= 0.1
                && (ask_veil_r[3] - expected_ask_range_h).abs() <= 0.1,
            "dpr={dpr} ask mirror veil misaligned"
        );
        assert!(
            (bid_line_r[1] + bid_line_r[3]
                - (bid_row_last.origin.y.value() + bid_row_last.size.height.value()))
            .abs()
                <= 0.1
        );
        assert!((ask_line_r[1] - ask_row_last.origin.y.value()).abs() <= 0.1);
    }
}

#[test]
fn pane_resize_maximize_and_mode_switches_keep_asks_bids_and_mid_bar_symmetric() {
    let route = spot_route();
    let (btc_key, btc_info) = spot_listing(&route, "BTC", "USDT", "BTCUSDT", "0.1", "0.01");
    let btc_sel = InstrumentSelection::new(btc_key.clone());

    let hub = Arc::new(MockOrderBookHub::new());
    hub.set_catalog(vec![spot_scope(&route)], vec![btc_info]);
    let ws_hold: Arc<Mutex<Vec<StreamProducer<OrderBookUpdate>>>> =
        Arc::new(Mutex::new(Vec::new()));
    {
        let hold = Arc::clone(&ws_hold);
        hub.set_on_subscribe_order_book(move |_listing, _depth| {
            let (prod, stream) = data_stream_channel(64);
            hold.lock().unwrap().push(prod);
            Ok(stream)
        });
    }
    {
        let bk = btc_key;
        hub.set_on_order_book(move |_listing, _depth| {
            let mut asks = Vec::new();
            let mut bids = Vec::new();
            for i in 0..50 {
                asks.push(OrderBookLevel {
                    price: dec("47613.6") + Decimal::from(i) * dec("0.1"),
                    quantity: Decimal::from(5 + i * 2),
                });
                bids.push(OrderBookLevel {
                    price: dec("47613.5") - Decimal::from(i) * dec("0.1"),
                    quantity: Decimal::from(6 + i * 2),
                });
            }
            Ok(OrderBookSnapshot {
                listing: bk.clone(),
                sequence: 1,
                timestamp: ts(1_700_000_000_000),
                asks,
                bids,
            })
        });
    }

    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<OrderBookWidget>()
        .expect("register");
    let left_pane = PaneId::generate();
    let right_pane = PaneId::generate();
    let ws_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("ResizeSymmetry"),
            layout: WorkspaceLayout::Split {
                orientation: SplitOrientation::Vertical,
                ratio: widget::persistence::SplitRatio::clamped(0.55),
                head: Box::new(WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: left_pane,
                        content: PaneContentSpec::Empty,
                        follow_group: None,
                    },
                }),
                tail: Box::new(WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: right_pane.clone(),
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new(OrderBookWidget::DESCRIPTOR.id.as_str()),
                            config: Some(
                                VersionedWidgetConfig::encode(&InstrumentTabsConfig::from_tabs(
                                    vec![tab_spec(
                                        Some(btc_sel),
                                        &OrderBookTabConfig {
                                            price_step: None,
                                            window_size: Some(50),
                                            display_mode: OrderBookDisplayMode::Both,
                                        },
                                    )],
                                    0,
                                ))
                                .unwrap(),
                            ),
                        },
                        follow_group: None,
                    },
                }),
            },
        }],
        widget_defaults: Default::default(),
    };

    let hub_setup = Arc::clone(&hub);
    let mut harness = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        LogicalSize::new(px(900.0), px(720.0)),
        HeadlessBackend::Auto,
        move |_rt, services, _host| register_hub(services, &hub_setup),
    );
    harness.primary_pane = right_pane.clone();
    harness.headless.resize_window(
        harness.win,
        LogicalSize::new(px(900.0), px(720.0)),
        ScaleFactor::new(1.25),
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "47613.6")
    });
    harness.pump_until_idle(60);

    let assert_symmetric = |h: &WidgetHarness, stage: &str| {
        let asks_list =
            find_node_by_a11y(h.window(), accesskit::Role::List, "Asks").expect("asks list");
        let bids_list =
            find_node_by_a11y(h.window(), accesskit::Role::List, "Bids").expect("bids list");
        let mid_rect = h
            .window()
            .node_screen_rect(order_book_view(h).mid_bar_node());
        assert!(
            (asks_list.height - bids_list.height).abs() <= 1.0,
            "{stage}: asks/bids heights must stay symmetric: asks={} bids={}",
            asks_list.height,
            bids_list.height
        );
        let span_mid_y = (asks_list.y + (bids_list.y + bids_list.height)) * 0.5;
        let mid_bar_cy = mid_rect.origin.y.value() + mid_rect.size.height.value() * 0.5;
        assert!(
            (mid_bar_cy - span_mid_y).abs() <= 1.0,
            "{stage}: mid_bar must stay centered between asks and bids: mid_cy={mid_bar_cy} expected={span_mid_y}"
        );
        for side in [BookSide::Ask, BookSide::Bid] {
            for slot in 0..50 {
                if let (Some(row_node), Some(bar_node)) = (
                    order_book_view(h).side_row_node(side, slot),
                    order_book_view(h).side_bar_node(side, slot),
                ) && h.window().visual_style(row_node).unwrap().opacity > 0.5
                {
                    let row_r = h.window().node_screen_rect(row_node);
                    let bar_r = h
                        .window()
                        .node_motion(bar_node)
                        .rect_override()
                        .expect("bar rect");
                    let row_cy = row_r.origin.y.value() + row_r.size.height.value() * 0.5;
                    let bar_cy = bar_r[1] + bar_r[3] * 0.5;
                    assert!(
                        (bar_cy - row_cy).abs() <= 0.1,
                        "{stage}: {side:?} slot {slot} bar drifted after resize: bar_cy={bar_cy} row_cy={row_cy}"
                    );
                }
            }
        }
    };

    assert_symmetric(&harness, "initial split pane");

    harness.click_a11y(accesskit::Role::RadioButton, "Asks only");
    harness.pump_frames(4, 16.6);
    harness.headless.resize_window(
        harness.win,
        LogicalSize::new(px(1280.0), px(1200.0)),
        ScaleFactor::new(1.25),
    );
    harness.pump_frames(4, 16.6);
    harness.click_a11y(accesskit::Role::RadioButton, "Order book");
    harness.pump_frames(4, 16.6);
    harness.pump_until_idle(60);
    assert_symmetric(&harness, "after AsksOnly pool growth -> Both");

    {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("win");
        harness
            .manager
            .stage_mut()
            .toggle_maximize(&right_pane, window, reactive, &harness.host);
    }
    harness.pump_frames(6, 16.6);
    harness.pump_until_idle(60);
    assert_symmetric(&harness, "after pane maximize");

    for (w, h) in [
        (520.0f32, 431.0f32),
        (760.0, 619.0),
        (1140.0, 987.0),
        (1280.0, 1260.0),
        (480.0, 513.0),
    ] {
        harness.headless.resize_window(
            harness.win,
            LogicalSize::new(px(w), px(h)),
            ScaleFactor::new(1.25),
        );
        harness.pump_frames(4, 16.6);
        harness.pump_until_idle(60);
        assert_symmetric(&harness, &format!("after resize {w}x{h}"));
    }

    {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("win");
        harness
            .manager
            .stage_mut()
            .toggle_maximize(&right_pane, window, reactive, &harness.host);
    }
    harness.pump_frames(6, 16.6);
    harness.pump_until_idle(60);
    assert_symmetric(&harness, "after pane restore");
}

#[test]
fn headless_adaptive_dropdown_clean_labels_and_hyperliquid_effective_tick() {
    let binance_route = spot_route();
    let hl_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
    let (btc_key, btc_info) =
        spot_listing(&binance_route, "BTC", "USDT", "BTCUSDT", "0.01", "0.001");
    let (usdc_key, usdc_info) =
        spot_listing(&binance_route, "USDC", "USDT", "USDCUSDT", "0.0001", "1");
    let sol_inst = Instrument::Perpetual {
        base: SmolStr::new_static("SOL"),
        quote: SmolStr::new_static("USDC"),
        settle: SmolStr::new_static("USDC"),
    };
    let sol_key = sol_inst.listing_key(hl_route.clone());
    let sol_info = ListingInfo {
        key: sol_key.clone(),
        instrument: sol_inst,
        status: ListingStatus::Trading,
        description: None,
        native_symbol: SmolStr::new_static("SOL"),
        price_tick: dec("0.0001"),
        qty_step: dec("0.01"),
        contract_size: None,
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: CapabilitySet::EMPTY.with(CapabilityId::OrderBook),
    };

    let hub = Arc::new(MockOrderBookHub::new());
    hub.set_catalog(
        vec![spot_scope(&binance_route), spot_scope(&hl_route)],
        vec![btc_info, usdc_info, sol_info],
    );
    hub.set_order_book_depth(hl_route, 20);

    let ws_hold: Arc<Mutex<Vec<StreamProducer<OrderBookUpdate>>>> =
        Arc::new(Mutex::new(Vec::new()));
    {
        let hold = Arc::clone(&ws_hold);
        hub.set_on_subscribe_order_book(move |_listing, _depth| {
            let (prod, stream) = data_stream_channel(64);
            hold.lock().unwrap().push(prod);
            Ok(stream)
        });
    }
    {
        let bk = btc_key.clone();
        let uk = usdc_key.clone();
        let sk = sol_key.clone();
        hub.set_on_order_book(move |listing, _depth| {
            if listing == bk {
                let mut asks = Vec::new();
                let mut bids = Vec::new();
                for i in 1..=20u64 {
                    asks.push(make_level(
                        &format!("{:.2}", 60000.0 + i as f64 * 50.0),
                        "1.000",
                    ));
                    bids.push(make_level(
                        &format!("{:.2}", 60000.0 - i as f64 * 50.0),
                        "1.000",
                    ));
                }
                asks.insert(0, make_level("60000.01", "2.000"));
                bids.insert(0, make_level("59999.99", "2.000"));
                Ok(OrderBookSnapshot {
                    listing: bk.clone(),
                    sequence: 1,
                    timestamp: ts(1_700_000_000_000),
                    bids,
                    asks,
                })
            } else if listing == sk {
                let mut asks = Vec::new();
                let mut bids = Vec::new();
                for i in 1..=20u64 {
                    asks.push(make_level(
                        &format!("{:.2}", 150.00 + i as f64 * 0.01),
                        "5.00",
                    ));
                    bids.push(make_level(
                        &format!("{:.2}", 150.00 - i as f64 * 0.01),
                        "5.00",
                    ));
                }
                Ok(OrderBookSnapshot {
                    listing: sk.clone(),
                    sequence: 1,
                    timestamp: ts(1_700_000_000_000),
                    bids,
                    asks,
                })
            } else {
                let mut asks = Vec::new();
                let mut bids = Vec::new();
                for i in 1..=40u64 {
                    asks.push(make_level(
                        &format!("{:.4}", 1.0000 + i as f64 * 0.0001),
                        "1000",
                    ));
                    bids.push(make_level(
                        &format!("{:.4}", 1.0000 - i as f64 * 0.0001),
                        "1000",
                    ));
                }
                Ok(OrderBookSnapshot {
                    listing: uk.clone(),
                    sequence: 1,
                    timestamp: ts(1_700_000_000_000),
                    bids,
                    asks,
                })
            }
        });
    }

    let btc_tab = TabId::generate();
    let sol_tab = TabId::generate();
    let usdc_tab = TabId::generate();
    let tabs = vec![
        InstrumentTabEntry {
            id: btc_tab,
            selection: Some(InstrumentSelection::new(btc_key)),
            pinned: true,
            config: OrderBookTabConfig::default(),
        },
        InstrumentTabEntry {
            id: sol_tab.clone(),
            selection: Some(InstrumentSelection::new(sol_key)),
            pinned: true,
            config: OrderBookTabConfig::default(),
        },
        InstrumentTabEntry {
            id: usdc_tab.clone(),
            selection: Some(InstrumentSelection::new(usdc_key)),
            pinned: true,
            config: OrderBookTabConfig::default(),
        },
    ];
    let hub_setup = Arc::clone(&hub);
    let mut harness = WidgetHarness::for_widget::<OrderBookWidget>(
        i18n_locales::catalog::embedded(),
        InstrumentTabsConfig::from_tabs(tabs, 0),
        move |_rt, services, _host| register_hub(services, &hub_setup),
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("60000.01"))
    });
    harness.pump_until_idle(60);

    assert_eq!(
        order_book_view(&harness).displayed_step_ladder().as_slice(),
        &[
            dec("0.01"),
            dec("0.1"),
            dec("1"),
            dec("5"),
            dec("10"),
            dec("50"),
            dec("100"),
        ]
    );
    harness.click_a11y(accesskit::Role::ComboBox, "Order book price grouping");
    harness.pump_frames(2, 16.6);
    assert_not_contains_text(harness.window(), "1x");
    assert_not_contains_text(harness.window(), "10x");
    assert_not_contains_text(harness.window(), "100x");
    assert_not_contains_text(harness.window(), "10000x");
    click_exact_option(&mut harness, "50");
    harness.pump_frames(3, 16.6);
    let saved = harness.spy.last_saved_document().expect("saved btc step");
    assert_eq!(extract_tab_config(&saved, 0).price_step, Some(dec("50")));

    let primary_pane = harness.primary_pane.clone();
    assert!(activate_order_book_tab(
        &mut harness,
        &primary_pane,
        &sol_tab
    ));
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("150.01"))
    });
    harness.pump_until_idle(60);

    assert_eq!(order_book_view(&harness).effective_min_step(), dec("0.01"));
    assert_eq!(
        order_book_view(&harness).displayed_step_ladder().as_slice(),
        &[dec("0.01"), dec("0.02"), dec("0.05")]
    );
    assert_not_contains_text(harness.window(), "150.0100");
    harness.click_a11y(accesskit::Role::ComboBox, "Order book price grouping");
    harness.pump_frames(2, 16.6);
    assert_not_contains_text(harness.window(), "0.0001");
    click_exact_option(&mut harness, "0.05");
    harness.pump_frames(3, 16.6);
    assert_contains_text(harness.window(), "150.05");
    assert_contains_text(harness.window(), "150.10");

    assert!(activate_order_book_tab(
        &mut harness,
        &primary_pane,
        &usdc_tab
    ));
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("1.0001"))
    });
    harness.pump_until_idle(60);

    assert_eq!(
        order_book_view(&harness).displayed_step_ladder().as_slice(),
        &[dec("0.0001"), dec("0.0002"), dec("0.0005"), dec("0.001")]
    );
    harness.click_a11y(accesskit::Role::ComboBox, "Order book price grouping");
    harness.pump_frames(2, 16.6);
    click_exact_option(&mut harness, "0.001");
    harness.pump_frames(3, 16.6);
    assert_contains_text(harness.window(), "1.001");
    assert_contains_text(harness.window(), "1.002");
    assert_contains_text(harness.window(), "1.003");
    assert_no_visible_text_overlap(harness.window());
}

#[test]
fn headless_same_tab_instrument_replacement_resets_step_and_reload_restores() {
    let route = spot_route();
    let (btc_key, btc_info) = spot_listing(&route, "BTC", "USDT", "BTCUSDT", "0.01", "0.001");
    let (eth_key, eth_info) = spot_listing(&route, "ETH", "USDT", "ETHUSDT", "0.01", "0.01");
    let btc_sel = InstrumentSelection::new(btc_key.clone());
    let eth_sel = InstrumentSelection::new(eth_key.clone());

    let hub = Arc::new(MockOrderBookHub::new());
    hub.set_catalog(vec![spot_scope(&route)], vec![btc_info, eth_info]);
    let ws_hold: Arc<Mutex<Vec<StreamProducer<OrderBookUpdate>>>> =
        Arc::new(Mutex::new(Vec::new()));
    {
        let hold = Arc::clone(&ws_hold);
        hub.set_on_subscribe_order_book(move |_listing, _depth| {
            let (prod, stream) = data_stream_channel(64);
            hold.lock().unwrap().push(prod);
            Ok(stream)
        });
    }
    {
        let bk = btc_key;
        let ek = eth_key;
        hub.set_on_order_book(move |listing, _depth| {
            if listing == bk {
                Ok(OrderBookSnapshot {
                    listing: bk.clone(),
                    sequence: 1,
                    timestamp: ts(1_700_000_000_000),
                    asks: levels(&[
                        ("60000.01", "2.000"),
                        ("60004.00", "3.000"),
                        ("60500.00", "4.000"),
                    ]),
                    bids: levels(&[
                        ("59999.99", "2.000"),
                        ("59996.00", "3.000"),
                        ("59500.00", "4.000"),
                    ]),
                })
            } else {
                Ok(OrderBookSnapshot {
                    listing: ek.clone(),
                    sequence: 1,
                    timestamp: ts(1_700_000_000_000),
                    asks: levels(&[
                        ("3000.01", "5.00"),
                        ("3004.00", "6.00"),
                        ("3100.00", "7.00"),
                    ]),
                    bids: levels(&[
                        ("2999.99", "5.00"),
                        ("2996.00", "6.00"),
                        ("2900.00", "7.00"),
                    ]),
                })
            }
        });
    }

    let tab_id = TabId::generate();
    let initial_tabs = vec![InstrumentTabEntry {
        id: tab_id.clone(),
        selection: Some(btc_sel.clone()),
        pinned: true,
        config: OrderBookTabConfig::default(),
    }];
    let hub_a = Arc::clone(&hub);
    let mut harness_a = WidgetHarness::for_widget::<OrderBookWidget>(
        i18n_locales::catalog::embedded(),
        InstrumentTabsConfig::from_tabs(initial_tabs, 0),
        move |_rt, services, _host| register_hub(services, &hub_a),
    );
    harness_a.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("60000.01"))
    });
    harness_a.pump_until_idle(60);

    harness_a.click_a11y(accesskit::Role::ComboBox, "Order book price grouping");
    harness_a.pump_frames(2, 16.6);
    click_exact_option(&mut harness_a, "5");
    harness_a.pump_frames(3, 16.6);
    assert_contains_text(harness_a.window(), "60005");
    let saved_doc = harness_a
        .spy
        .last_saved_document()
        .expect("saved doc with step 5");
    assert_eq!(extract_tab_config(&saved_doc, 0).price_step, Some(dec("5")));

    let mut reg_reload = WidgetRegistry::new();
    reg_reload
        .register_widget::<OrderBookWidget>()
        .expect("register");
    let hub_b = Arc::clone(&hub);
    let mut harness_b = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        reg_reload,
        saved_doc,
        LogicalSize::new(px(420.0), px(760.0)),
        HeadlessBackend::Auto,
        move |_rt, services, _host| register_hub(services, &hub_b),
    );
    harness_b.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("60005"))
    });
    harness_b.pump_until_idle(60);
    assert_not_contains_text(harness_b.window(), "60000.01");

    let b_primary = harness_b.primary_pane.clone();
    assert!(replace_order_book_tab_selection(
        &mut harness_b,
        &b_primary,
        &tab_id,
        eth_sel.clone(),
    ));
    harness_b.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("3000.01"))
    });
    harness_b.pump_until_idle(60);
    assert!(
        order_book_view(&harness_b)
            .displayed_step_ladder()
            .contains(dec("5")),
        "ETH also supports step 5, proving reset happened on replacement rather than clamping"
    );
    let after_replace = harness_b
        .spy
        .last_saved_document()
        .expect("saved after replace");
    assert_eq!(extract_tab_config(&after_replace, 0).price_step, None);

    let mut reg_follow = WidgetRegistry::new();
    reg_follow
        .register_widget::<OrderBookWidget>()
        .expect("register");
    let left_pane = PaneId::generate();
    let right_pane = PaneId::generate();
    let left_tab = TabId::generate();
    let right_tab = TabId::generate();
    let ws_id = WorkspaceId::generate();
    let follow_doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("FollowReset"),
            layout: WorkspaceLayout::Split {
                orientation: SplitOrientation::Vertical,
                ratio: widget::persistence::SplitRatio::clamped(0.5),
                head: Box::new(WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: left_pane.clone(),
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new(OrderBookWidget::DESCRIPTOR.id.as_str()),
                            config: Some(
                                VersionedWidgetConfig::encode(&InstrumentTabsConfig::from_tabs(
                                    vec![InstrumentTabEntry {
                                        id: left_tab.clone(),
                                        selection: Some(btc_sel.clone()),
                                        pinned: true,
                                        config: OrderBookTabConfig::default(),
                                    }],
                                    0,
                                ))
                                .unwrap(),
                            ),
                        },
                        follow_group: Some(FollowGroup::GROUP_1),
                    },
                }),
                tail: Box::new(WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: right_pane.clone(),
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new(OrderBookWidget::DESCRIPTOR.id.as_str()),
                            config: Some(
                                VersionedWidgetConfig::encode(&InstrumentTabsConfig::from_tabs(
                                    vec![InstrumentTabEntry {
                                        id: right_tab,
                                        selection: Some(btc_sel),
                                        pinned: false,
                                        config: OrderBookTabConfig {
                                            price_step: Some(dec("5")),
                                            window_size: Some(50),
                                            display_mode: OrderBookDisplayMode::Both,
                                        },
                                    }],
                                    0,
                                ))
                                .unwrap(),
                            ),
                        },
                        follow_group: Some(FollowGroup::GROUP_1),
                    },
                }),
            },
        }],
        widget_defaults: Default::default(),
    };
    let hub_c = Arc::clone(&hub);
    let mut harness_c = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        reg_follow,
        follow_doc,
        LogicalSize::new(px(900.0), px(720.0)),
        HeadlessBackend::Auto,
        move |_rt, services, _host| register_hub(services, &hub_c),
    );
    harness_c.primary_pane = right_pane;
    harness_c.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("60005"))
    });
    harness_c.pump_until_idle(60);

    assert!(replace_order_book_tab_selection(
        &mut harness_c,
        &left_pane,
        &left_tab,
        eth_sel,
    ));
    harness_c.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("3000.01"))
    });
    harness_c.pump_until_idle(60);

    let follow_saved = harness_c
        .spy
        .last_saved_document()
        .expect("saved after follow preview switch");
    let WorkspaceLayout::Split { tail, .. } = &follow_saved.entries[0].layout else {
        panic!("expected split layout");
    };
    let WorkspaceLayout::Pane { pane } = tail.as_ref() else {
        panic!("expected tail pane");
    };
    let PaneContentSpec::Widget { config, .. } = &pane.content else {
        panic!("expected widget");
    };
    let right_tabs = config
        .as_ref()
        .expect("right widget cfg")
        .decode::<InstrumentTabsConfig<OrderBookTabConfig>>()
        .expect("decode right tabs cfg");
    let right_cfg = &right_tabs.tabs[0].config;
    assert_eq!(right_cfg.price_step, None);
    assert_eq!(right_cfg.window_size, Some(50));
}

#[test]
fn headless_live_jitter_zero_toolbar_rebuild_and_pinned_step_survives_thinning() {
    let route = spot_route();
    let (btc_key, btc_info) = spot_listing(&route, "BTC", "USDT", "BTCUSDT", "0.01", "0.001");
    let btc_sel = InstrumentSelection::new(btc_key.clone());

    let hub = Arc::new(MockOrderBookHub::new());
    hub.set_catalog(vec![spot_scope(&route)], vec![btc_info]);
    let producer_slot: Arc<Mutex<Option<StreamProducer<OrderBookUpdate>>>> =
        Arc::new(Mutex::new(None));
    {
        let slot = Arc::clone(&producer_slot);
        hub.set_on_subscribe_order_book(move |_listing, _depth| {
            let (prod, stream) = data_stream_channel(256);
            *slot.lock().unwrap() = Some(prod);
            Ok(stream)
        });
    }
    {
        let bk = btc_key.clone();
        hub.set_on_order_book(move |_listing, _depth| {
            let mut asks = Vec::new();
            let mut bids = Vec::new();
            for i in 1..=20u64 {
                asks.push(make_level(
                    &format!("{:.2}", 60000.0 + i as f64 * 50.0),
                    "1.000",
                ));
                bids.push(make_level(
                    &format!("{:.2}", 60000.0 - i as f64 * 50.0),
                    "1.000",
                ));
            }
            asks.insert(0, make_level("60000.01", "2.000"));
            bids.insert(0, make_level("59999.99", "2.000"));
            Ok(OrderBookSnapshot {
                listing: bk.clone(),
                sequence: 100,
                timestamp: ts(1_700_000_000_000),
                bids,
                asks,
            })
        });
    }

    let hub_setup = Arc::clone(&hub);
    let mut harness = WidgetHarness::for_widget::<OrderBookWidget>(
        i18n_locales::catalog::embedded(),
        InstrumentTabsConfig::from_tabs(
            vec![tab_spec(Some(btc_sel), &OrderBookTabConfig::default())],
            0,
        ),
        move |_rt, services, _host| register_hub(services, &hub_setup),
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("60000.01"))
    });
    harness.pump_until_idle(60);

    let baseline_rebuilds = order_book_view(&harness).toolbar_rebuilds();
    let baseline_nodes = harness.dom_nodes().len();
    let mut seq = 100u64;
    for step in 1..=40u64 {
        seq += 1;
        let ask_far = format!("{:.2}", 60800.0 + (step % 10) as f64 * 25.0);
        let qty = format!("{:.3}", 1.5 + (step % 7) as f64 * 0.25);
        let _ = producer_slot
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .try_push(OrderBookUpdate {
                listing: btc_key.clone(),
                is_snapshot: false,
                first_sequence: seq,
                last_sequence: seq,
                previous_sequence: Some(seq - 1),
                timestamp: ts(1_700_000_000_000 + seq as i64 * 20),
                asks: vec![make_level("60000.01", &qty), make_level(&ask_far, &qty)],
                bids: vec![make_level("59999.99", &qty)],
            });
        let out = harness.pump_frame(16.6);
        assert!(!out.did_layout, "live jitter must not trigger layout");
        assert_eq!(
            harness.dom_nodes().len(),
            baseline_nodes,
            "live jitter must have zero node churn"
        );
    }
    assert_eq!(
        order_book_view(&harness).toolbar_rebuilds(),
        baseline_rebuilds,
        "40 live jitter deltas inside hysteresis band must cause 0 toolbar rebuilds"
    );

    harness.click_a11y(accesskit::Role::ComboBox, "Order book price grouping");
    harness.pump_frames(2, 16.6);
    click_exact_option(&mut harness, "50");
    harness.pump_frames(3, 16.6);
    assert_contains_text(harness.window(), "60050");

    seq += 1;
    let _ = producer_slot
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .try_push(OrderBookUpdate {
            listing: btc_key,
            is_snapshot: true,
            first_sequence: seq,
            last_sequence: seq,
            previous_sequence: None,
            timestamp: ts(1_700_000_010_000),
            asks: levels(&[
                ("60001.00", "2.000"),
                ("60006.00", "3.000"),
                ("60018.00", "4.000"),
            ]),
            bids: levels(&[
                ("59999.00", "2.000"),
                ("59994.00", "3.000"),
                ("59982.00", "4.000"),
            ]),
        });
    harness.pump_frames(4, 16.6);

    assert!(
        order_book_view(&harness)
            .displayed_step_ladder()
            .contains(dec("50")),
        "selected step 50 must remain pinned in dropdown after liquidity thinning"
    );
    assert_contains_text(harness.window(), "60050");
    let saved_pinned = harness
        .spy
        .last_saved_document()
        .expect("saved pinned config");
    assert_eq!(
        extract_tab_config(&saved_pinned, 0).price_step,
        Some(dec("50"))
    );

    harness.click_a11y(accesskit::Role::ComboBox, "Order book price grouping");
    harness.pump_frames(2, 16.6);
    click_exact_option(&mut harness, "5");
    harness.pump_frames(3, 16.6);
    assert!(
        !order_book_view(&harness)
            .displayed_step_ladder()
            .contains(dec("50")),
        "temporary pin 50 must disappear once user selects in-range step 5"
    );
    assert_contains_text(harness.window(), "60005");
    assert_no_visible_text_overlap(harness.window());
}

#[test]
fn headless_cross_venue_follow_group_non_destructive_window_clamp() {
    let binance_route = spot_route();
    let lb_route = VenueRoute::new_static(VenueId::Longbridge, LONGBRIDGE_US);
    let hl_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);

    let (btc_key, btc_info) =
        spot_listing(&binance_route, "BTC", "USDT", "BTCUSDT", "0.01", "0.001");
    let (eth_key, eth_info) =
        spot_listing(&binance_route, "ETH", "USDT", "ETHUSDT", "0.01", "0.01");
    let (thin_key, thin_info) =
        spot_listing(&binance_route, "THIN", "USDT", "THINUSDT", "0.01", "1");
    let (aapl_key, aapl_info) = spot_listing(&lb_route, "AAPL", "USD", "AAPL.US", "0.01", "1");
    let (sol_key, sol_info) = spot_listing(&hl_route, "SOL", "USDC", "SOL", "0.01", "0.1");

    let btc_sel = InstrumentSelection::new(btc_key.clone());
    let eth_sel = InstrumentSelection::new(eth_key.clone());
    let thin_sel = InstrumentSelection::new(thin_key.clone());
    let aapl_sel = InstrumentSelection::new(aapl_key.clone());
    let sol_sel = InstrumentSelection::new(sol_key.clone());

    let hub = Arc::new(MockOrderBookHub::new());
    hub.set_catalog(
        vec![
            spot_scope(&binance_route),
            spot_scope(&lb_route),
            spot_scope(&hl_route),
        ],
        vec![btc_info, eth_info, thin_info, aapl_info, sol_info],
    );
    hub.set_order_book_depth(binance_route, 5_000);
    hub.set_order_book_depth(lb_route, 10);
    hub.set_order_book_depth(hl_route, 20);

    let ws_hold: Arc<Mutex<Vec<StreamProducer<OrderBookUpdate>>>> =
        Arc::new(Mutex::new(Vec::new()));
    {
        let hold = Arc::clone(&ws_hold);
        hub.set_on_subscribe_order_book(move |_listing, _depth| {
            let (prod, stream) = data_stream_channel(64);
            hold.lock().unwrap().push(prod);
            Ok(stream)
        });
    }
    {
        let bk = btc_key;
        let ek = eth_key;
        let tk = thin_key;
        let ak = aapl_key;
        let sk = sol_key;
        hub.set_on_order_book(move |listing, _depth| {
            if listing == bk {
                Ok(make_linear_snapshot(bk.clone(), 1, 60_000.0, 0.50, 200, 2))
            } else if listing == ek {
                Ok(make_linear_snapshot(ek.clone(), 1, 3_000.0, 0.10, 200, 2))
            } else if listing == tk {
                Ok(make_linear_snapshot(tk.clone(), 1, 10.0, 0.05, 18, 2))
            } else if listing == ak {
                Ok(make_linear_snapshot(ak.clone(), 1, 200.0, 0.05, 10, 2))
            } else {
                Ok(make_linear_snapshot(sk.clone(), 1, 150.0, 0.05, 20, 2))
            }
        });
    }

    let mut reg = WidgetRegistry::new();
    reg.register_widget::<OrderBookWidget>()
        .expect("register order_book");
    let left_pane = PaneId::generate();
    let right_pane = PaneId::generate();
    let left_tab = TabId::generate();
    let right_tab = TabId::generate();
    let ws_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("CrossVenueDepth"),
            layout: WorkspaceLayout::Split {
                orientation: SplitOrientation::Vertical,
                ratio: widget::persistence::SplitRatio::clamped(0.45),
                head: Box::new(WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: left_pane.clone(),
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new(OrderBookWidget::DESCRIPTOR.id.as_str()),
                            config: Some(
                                VersionedWidgetConfig::encode(&InstrumentTabsConfig::from_tabs(
                                    vec![InstrumentTabEntry {
                                        id: left_tab.clone(),
                                        selection: Some(btc_sel.clone()),
                                        pinned: true,
                                        config: OrderBookTabConfig::default(),
                                    }],
                                    0,
                                ))
                                .unwrap(),
                            ),
                        },
                        follow_group: Some(FollowGroup::GROUP_1),
                    },
                }),
                tail: Box::new(WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: right_pane.clone(),
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new(OrderBookWidget::DESCRIPTOR.id.as_str()),
                            config: Some(
                                VersionedWidgetConfig::encode(&InstrumentTabsConfig::from_tabs(
                                    vec![InstrumentTabEntry {
                                        id: right_tab,
                                        selection: Some(btc_sel),
                                        pinned: false,
                                        config: OrderBookTabConfig::default(),
                                    }],
                                    0,
                                ))
                                .unwrap(),
                            ),
                        },
                        follow_group: Some(FollowGroup::GROUP_1),
                    },
                }),
            },
        }],
        widget_defaults: Default::default(),
    };

    let hub_setup = Arc::clone(&hub);
    let mut harness = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        reg,
        doc,
        LogicalSize::new(px(960.0), px(720.0)),
        HeadlessBackend::Auto,
        move |_rt, services, _host| register_hub(services, &hub_setup),
    );
    harness.primary_pane = right_pane.clone();
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("60000.50"))
    });
    harness.pump_until_idle(60);

    let extract_right_cfg = |doc: &WorkspacesDocument| -> OrderBookTabConfig {
        let WorkspaceLayout::Split { tail, .. } = &doc.entries[0].layout else {
            panic!("expected split");
        };
        let WorkspaceLayout::Pane { pane } = tail.as_ref() else {
            panic!("expected pane");
        };
        let PaneContentSpec::Widget { config, .. } = &pane.content else {
            panic!("expected widget");
        };
        config
            .as_ref()
            .expect("right cfg")
            .decode::<InstrumentTabsConfig<OrderBookTabConfig>>()
            .expect("decode right cfg")
            .tabs[0]
            .config
            .clone()
    };

    let click_right_rows_combo = |h: &mut WidgetHarness| {
        let pane_rect = h.rect_of(
            h.manager
                .stage()
                .pane_container(&right_pane)
                .expect("right pane container"),
        );
        let combo = h
            .dom_nodes()
            .into_iter()
            .find(|n| {
                n.visible
                    && n.a11y_role == Some(accesskit::Role::ComboBox)
                    && n.a11y_label
                        .as_deref()
                        .is_some_and(|l| l.contains("Order book visible rows"))
                    && n.x >= pane_rect.origin.x.value() - 1.0
                    && n.x <= pane_rect.origin.x.value() + pane_rect.size.width.value() + 1.0
                    && n.y >= pane_rect.origin.y.value() - 1.0
                    && n.y <= pane_rect.origin.y.value() + pane_rect.size.height.value() + 1.0
            })
            .expect("right pane visible rows combo");
        h.click(combo.x + combo.width * 0.5, combo.y + combo.height * 0.5);
        h.pump_frames(2, 16.6);
    };

    click_right_rows_combo(&mut harness);
    assert_eq!(
        visible_listbox_option_labels(&harness),
        vec![
            "5 rows", "10 rows", "25 rows", "50 rows", "100 rows", "150 rows"
        ]
    );
    click_exact_option(&mut harness, "50 rows");
    harness.pump_frames(3, 16.6);
    assert_eq!(
        extract_right_cfg(&harness.spy.last_saved_document().expect("saved 50")).window_size,
        Some(50)
    );

    let switch_left = |h: &mut WidgetHarness, sel: InstrumentSelection| {
        assert!(replace_order_book_tab_selection(
            h, &left_pane, &left_tab, sel,
        ));
    };

    switch_left(&mut harness, aapl_sel);
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("200.05"))
    });
    harness.pump_until_idle(60);
    assert_eq!(
        order_book_view(&harness)
            .displayed_depth_ladder()
            .iter()
            .collect::<Vec<_>>(),
        vec![5, 10]
    );
    assert_eq!(order_book_view(&harness).active_window_size(Some(50)), 10);
    click_right_rows_combo(&mut harness);
    assert_eq!(
        visible_listbox_option_labels(&harness),
        vec!["5 rows", "10 rows"]
    );
    click_right_rows_combo(&mut harness);
    assert_eq!(
        extract_right_cfg(&harness.spy.last_saved_document().expect("saved")).window_size,
        Some(50)
    );

    switch_left(&mut harness, sol_sel);
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("150.05"))
    });
    harness.pump_until_idle(60);
    assert_eq!(
        order_book_view(&harness)
            .displayed_depth_ladder()
            .iter()
            .collect::<Vec<_>>(),
        vec![5, 10, 15, 20]
    );
    assert_eq!(order_book_view(&harness).active_window_size(Some(50)), 20);
    assert_eq!(
        extract_right_cfg(&harness.spy.last_saved_document().expect("saved")).window_size,
        Some(50)
    );

    switch_left(&mut harness, thin_sel);
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("10.05"))
    });
    harness.pump_until_idle(60);
    assert_eq!(
        order_book_view(&harness)
            .displayed_depth_ladder()
            .iter()
            .collect::<Vec<_>>(),
        vec![5, 10, 15, 20]
    );
    assert_eq!(order_book_view(&harness).active_window_size(Some(50)), 20);

    switch_left(&mut harness, eth_sel);
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("3000.10"))
    });
    harness.pump_until_idle(60);
    assert_eq!(
        order_book_view(&harness)
            .displayed_depth_ladder()
            .iter()
            .collect::<Vec<_>>(),
        vec![5, 10, 25, 50, 100, 150]
    );
    assert_eq!(order_book_view(&harness).active_window_size(Some(50)), 50);
    assert_eq!(
        extract_right_cfg(&harness.spy.last_saved_document().expect("saved")).window_size,
        Some(50)
    );

    click_right_rows_combo(&mut harness);
    click_exact_option(&mut harness, "25 rows");
    harness.pump_frames(3, 16.6);
    assert_eq!(
        extract_right_cfg(&harness.spy.last_saved_document().expect("saved default")).window_size,
        None
    );
    assert_no_visible_text_overlap(harness.window());
}

#[test]
fn headless_live_thinning_pins_depth_and_hysteresis_prevents_toolbar_churn() {
    let route = spot_route();
    let (coin_key, coin_info) = spot_listing(&route, "COIN", "USDT", "COINUSDT", "0.01", "0.1");
    let coin_sel = InstrumentSelection::new(coin_key.clone());

    let hub = Arc::new(MockOrderBookHub::new());
    hub.set_catalog(vec![spot_scope(&route)], vec![coin_info]);
    hub.set_order_book_depth(route, 5_000);

    let producer_slot: Arc<Mutex<Option<StreamProducer<OrderBookUpdate>>>> =
        Arc::new(Mutex::new(None));
    {
        let slot = Arc::clone(&producer_slot);
        hub.set_on_subscribe_order_book(move |_listing, _depth| {
            let (prod, stream) = data_stream_channel(256);
            *slot.lock().unwrap() = Some(prod);
            Ok(stream)
        });
    }
    {
        let ck = coin_key.clone();
        hub.set_on_order_book(move |_listing, _depth| {
            Ok(make_linear_snapshot(ck.clone(), 100, 100.0, 0.01, 100, 2))
        });
    }

    let hub_setup = Arc::clone(&hub);
    let mut harness = WidgetHarness::for_widget::<OrderBookWidget>(
        i18n_locales::catalog::embedded(),
        InstrumentTabsConfig::from_tabs(
            vec![tab_spec(Some(coin_sel), &OrderBookTabConfig::default())],
            0,
        ),
        move |_rt, services, _host| register_hub(services, &hub_setup),
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("100.01"))
    });
    harness.pump_until_idle(60);

    assert_eq!(
        order_book_view(&harness)
            .displayed_depth_ladder()
            .iter()
            .collect::<Vec<_>>(),
        vec![5, 10, 25, 50, 100]
    );

    harness.click_a11y(accesskit::Role::ComboBox, "Order book visible rows");
    harness.pump_frames(2, 16.6);
    click_exact_option(&mut harness, "50 rows");
    harness.pump_frames(3, 16.6);
    harness.pump_until_idle(60);
    assert_eq!(
        extract_tab_config(&harness.spy.last_saved_document().expect("saved 50"), 0).window_size,
        Some(50)
    );

    let rebuilds_before = order_book_view(&harness).toolbar_rebuilds();
    let baseline_nodes = harness.dom_nodes().len();
    let mut seq = 100u64;
    for step in 0..20usize {
        seq += 1;
        let depth = if step % 2 == 0 { 65 } else { 135 };
        let snap = make_linear_snapshot(coin_key.clone(), seq, 100.0, 0.01, depth, 2);
        let _ = producer_slot
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .try_push(OrderBookUpdate {
                listing: coin_key.clone(),
                is_snapshot: true,
                first_sequence: seq,
                last_sequence: seq,
                previous_sequence: None,
                timestamp: snap.timestamp,
                bids: snap.bids,
                asks: snap.asks,
            });
        let out = harness.pump_frame(16.6);
        assert!(!out.did_layout, "hysteresis oscillation must not re-layout");
        assert_eq!(
            harness.dom_nodes().len(),
            baseline_nodes,
            "hysteresis oscillation must have zero node churn"
        );
    }
    assert_eq!(
        order_book_view(&harness).toolbar_rebuilds(),
        rebuilds_before,
        "depth oscillating within [50, 150) must trigger 0 toolbar rebuilds"
    );

    seq += 1;
    let thin_snap = make_linear_snapshot(coin_key.clone(), seq, 100.0, 0.01, 14, 2);
    let _ = producer_slot
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .try_push(OrderBookUpdate {
            listing: coin_key,
            is_snapshot: true,
            first_sequence: seq,
            last_sequence: seq,
            previous_sequence: None,
            timestamp: thin_snap.timestamp,
            bids: thin_snap.bids,
            asks: thin_snap.asks,
        });
    harness.pump_until(Duration::from_secs(2), |h| {
        order_book_view(h)
            .displayed_depth_ladder()
            .iter()
            .collect::<Vec<_>>()
            == vec![5, 10, 15, 50]
    });
    harness.pump_frames(2, 16.6);

    assert_eq!(
        order_book_view(&harness)
            .displayed_depth_ladder()
            .iter()
            .collect::<Vec<_>>(),
        vec![5, 10, 15, 50]
    );
    assert_eq!(order_book_view(&harness).active_window_size(Some(50)), 50);
    assert_contains_text(harness.window(), "50 rows");

    harness.click_a11y(accesskit::Role::ComboBox, "Order book visible rows");
    harness.pump_frames(2, 16.6);
    assert_eq!(
        visible_listbox_option_labels(&harness),
        vec!["5 rows", "10 rows", "15 rows", "50 rows"]
    );
    click_exact_option(&mut harness, "10 rows");
    harness.pump_frames(3, 16.6);

    assert_eq!(
        order_book_view(&harness)
            .displayed_depth_ladder()
            .iter()
            .collect::<Vec<_>>(),
        vec![5, 10, 15]
    );
    assert_eq!(
        extract_tab_config(&harness.spy.last_saved_document().expect("saved 10"), 0).window_size,
        Some(10)
    );
    assert_contains_text(harness.window(), "100.10");
    assert_not_contains_text(harness.window(), "100.11");
    assert_no_visible_text_overlap(harness.window());
}

#[test]
fn headless_warm_cache_preserves_depth_state_and_150_rows_scroll() {
    let binance_route = spot_route();
    let hl_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
    let (btc_key, btc_info) =
        spot_listing(&binance_route, "BTC", "USDT", "BTCUSDT", "0.01", "0.001");
    let (sol_key, sol_info) = spot_listing(&hl_route, "SOL", "USDC", "SOL", "0.01", "0.1");
    let btc_sel = InstrumentSelection::new(btc_key.clone());
    let sol_sel = InstrumentSelection::new(sol_key.clone());

    let block_btc = Arc::new(AtomicBool::new(false));
    let hub = Arc::new(MockOrderBookHub::new());
    hub.set_catalog(
        vec![spot_scope(&binance_route), spot_scope(&hl_route)],
        vec![btc_info, sol_info],
    );
    hub.set_order_book_depth(binance_route, 5_000);
    hub.set_order_book_depth(hl_route, 20);

    let ws_hold: Arc<Mutex<Vec<StreamProducer<OrderBookUpdate>>>> =
        Arc::new(Mutex::new(Vec::new()));
    {
        let hold = Arc::clone(&ws_hold);
        hub.set_on_subscribe_order_book(move |_listing, _depth| {
            let (prod, stream) = data_stream_channel(64);
            hold.lock().unwrap().push(prod);
            Ok(stream)
        });
    }
    {
        let bk = btc_key;
        let sk = sol_key;
        let flag = Arc::clone(&block_btc);
        hub.set_on_order_book(move |listing, _depth| {
            if listing == bk {
                if flag.load(Ordering::SeqCst) {
                    return Err(MarketError::Timeout);
                }
                Ok(make_linear_snapshot(bk.clone(), 1, 50_000.0, 0.01, 200, 2))
            } else {
                Ok(make_linear_snapshot(sk.clone(), 1, 150.0, 0.05, 20, 2))
            }
        });
    }

    let btc_tab_id = TabId::generate();
    let sol_tab_id = TabId::generate();
    let tabs = vec![
        InstrumentTabEntry {
            id: btc_tab_id.clone(),
            selection: Some(btc_sel),
            pinned: true,
            config: OrderBookTabConfig::default(),
        },
        InstrumentTabEntry {
            id: sol_tab_id.clone(),
            selection: Some(sol_sel),
            pinned: true,
            config: OrderBookTabConfig::default(),
        },
    ];
    let hub_setup = Arc::clone(&hub);
    let mut harness = WidgetHarness::for_widget::<OrderBookWidget>(
        i18n_locales::catalog::embedded(),
        InstrumentTabsConfig::from_tabs(tabs, 0),
        move |_rt, services, _host| register_hub(services, &hub_setup),
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("50000.01"))
    });
    harness.pump_until_idle(60);

    harness.click_a11y(accesskit::Role::ComboBox, "Order book visible rows");
    harness.pump_frames(2, 16.6);
    click_exact_option(&mut harness, "150 rows");
    harness.pump_frames(3, 16.6);
    assert_eq!(
        extract_tab_config(&harness.spy.last_saved_document().expect("saved 150"), 0).window_size,
        Some(150)
    );

    let bids_node =
        find_node_by_a11y(harness.window(), accesskit::Role::List, "Bids").expect("bids list");
    for _ in 0..8 {
        harness.headless.inject_input(
            harness.win,
            ui::event::InputKind::Scroll {
                position: ui::math::LogicalPoint::new(
                    px(bids_node.x + bids_node.width * 0.5),
                    px(bids_node.y + bids_node.height * 0.5),
                ),
                delta: ui::event::ScrollDelta::Pixels(ui::math::LogicalPoint::new(
                    px(0.0),
                    px(800.0),
                )),
                phase: ui::event::ScrollPhase::Update,
                modifiers: Modifiers::empty(),
            },
        );
        harness.pump_frames(2, 16.6);
    }
    assert_contains_text(harness.window(), "49998.50");
    assert_not_contains_text(harness.window(), "49998.49");
    assert_no_visible_text_overlap(harness.window());

    let primary_pane = harness.primary_pane.clone();
    assert!(activate_order_book_tab(
        &mut harness,
        &primary_pane,
        &sol_tab_id
    ));
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("150.05"))
    });
    harness.pump_until_idle(60);
    assert_eq!(
        order_book_view(&harness)
            .displayed_depth_ladder()
            .iter()
            .collect::<Vec<_>>(),
        vec![5, 10, 15, 20]
    );
    assert_contains_text(harness.window(), "20 rows");

    block_btc.store(true, Ordering::SeqCst);
    assert!(activate_order_book_tab(
        &mut harness,
        &primary_pane,
        &btc_tab_id
    ));
    harness.pump_frames(4, 16.6);
    assert_eq!(
        order_book_view(&harness)
            .displayed_depth_ladder()
            .iter()
            .collect::<Vec<_>>(),
        vec![5, 10, 25, 50, 100, 150]
    );
    assert_eq!(order_book_view(&harness).active_window_size(Some(150)), 150);
    assert_contains_text(harness.window(), "150 rows");
    assert_contains_text(harness.window(), "50000.01");
}

#[test]
fn floating_scrollbars_reversed_asks_drag_and_last_row_reachability() {
    let route = spot_route();
    let (btc_key, btc_info) = spot_listing(&route, "BTC", "USDT", "BTCUSDT", "0.01", "0.001");
    let btc_sel = InstrumentSelection::new(btc_key.clone());

    let hub = Arc::new(MockOrderBookHub::new());
    hub.set_catalog(vec![spot_scope(&route)], vec![btc_info]);
    hub.set_order_book_depth(route, 5_000);

    let producer_slot: Arc<Mutex<Option<StreamProducer<OrderBookUpdate>>>> =
        Arc::new(Mutex::new(None));
    {
        let slot = Arc::clone(&producer_slot);
        hub.set_on_subscribe_order_book(move |_listing, _depth| {
            let (prod, stream) = data_stream_channel(128);
            *slot.lock().unwrap() = Some(prod);
            Ok(stream)
        });
    }
    {
        let ck = btc_key.clone();
        hub.set_on_order_book(move |_listing, _depth| {
            Ok(make_linear_snapshot(ck.clone(), 1, 100.0, 0.01, 60, 2))
        });
    }

    let cfg = OrderBookTabConfig {
        window_size: Some(50),
        ..OrderBookTabConfig::default()
    };
    let hub_setup = Arc::clone(&hub);
    let mut harness = WidgetHarness::for_widget::<OrderBookWidget>(
        i18n_locales::catalog::embedded(),
        InstrumentTabsConfig::from_tabs(vec![tab_spec(Some(btc_sel), &cfg)], 0),
        move |_rt, services, _host| register_hub(services, &hub_setup),
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("100.01"))
    });
    harness.pump_until_idle(60);

    let (asks_sb, bids_sb) = {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<OrderBookWidget>(&harness.primary_pane)
            .expect("ob");
        (
            w.side_scrollbar(BookSide::Ask).clone(),
            w.side_scrollbar(BookSide::Bid).clone(),
        )
    };
    assert!(asks_sb.is_visible());
    assert!(bids_sb.is_visible());

    drag_ob_scrollbar(&mut harness, &asks_sb, -500.0);
    {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<OrderBookWidget>(&harness.primary_pane)
            .expect("ob");
        assert!(w.side_scroll_offset(BookSide::Ask) > 0);
    }
    assert_contains_text(harness.window(), "100.50");

    drag_ob_scrollbar(&mut harness, &asks_sb, 500.0);
    {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<OrderBookWidget>(&harness.primary_pane)
            .expect("ob");
        assert_eq!(w.side_scroll_offset(BookSide::Ask), 0);
    }
    assert_contains_text(harness.window(), "100.01");

    drag_ob_scrollbar(&mut harness, &bids_sb, 500.0);
    {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<OrderBookWidget>(&harness.primary_pane)
            .expect("ob");
        assert!(w.side_scroll_offset(BookSide::Bid) > 0);
    }
    assert_contains_text(harness.window(), "99.50");

    drag_ob_scrollbar(&mut harness, &bids_sb, -500.0);
    {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<OrderBookWidget>(&harness.primary_pane)
            .expect("ob");
        assert_eq!(w.side_scroll_offset(BookSide::Bid), 0);
    }

    let asks_mode_btn = harness
        .manager
        .stage()
        .pane_widget_ref::<OrderBookWidget>(&harness.primary_pane)
        .expect("ob")
        .mode_button_node(OrderBookDisplayMode::AsksOnly);
    harness.click_node(asks_mode_btn);
    harness.pump_until_idle(60);
    assert!(asks_sb.is_visible());
    assert!(!bids_sb.is_visible());

    let both_mode_btn = harness
        .manager
        .stage()
        .pane_widget_ref::<OrderBookWidget>(&harness.primary_pane)
        .expect("ob")
        .mode_button_node(OrderBookDisplayMode::Both);
    harness.click_node(both_mode_btn);
    harness.pump_until_idle(60);
    assert!(asks_sb.is_visible());
    assert!(bids_sb.is_visible());

    let thin = make_linear_snapshot(btc_key.clone(), 2, 100.0, 0.01, 3, 2);
    let _ = producer_slot
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .try_push(OrderBookUpdate {
            listing: btc_key,
            is_snapshot: true,
            first_sequence: 2,
            last_sequence: 2,
            previous_sequence: None,
            timestamp: thin.timestamp,
            bids: thin.bids,
            asks: thin.asks,
        });
    harness.pump_until(Duration::from_secs(2), |h| {
        !h.visible_texts().iter().any(|t| t.contains("100.10"))
    });
    harness.pump_until_idle(60);
    assert!(!asks_sb.is_visible());
    assert!(!bids_sb.is_visible());
}

#[test]
fn empty_zero_venues_disconnect_preserves_selection_stops_streams_and_reconnect_resumes() {
    let mut empty_h = WidgetHarness::for_widget::<OrderBookWidget>(
        i18n_locales::catalog::embedded(),
        InstrumentTabsConfig::from_tabs(vec![tab_spec(None, &OrderBookTabConfig::default())], 0),
        |_rt, _services, _host| {},
    );
    empty_h.pump_frames(2, 16.6);
    assert_contains_text(empty_h.window(), "Select instrument");
    assert_eq!(
        order_book_view(&empty_h).referenced_venues(),
        VenueMask::EMPTY
    );
    empty_h.click_a11y(accesskit::Role::Button, "Select instrument");
    empty_h.pump_frames(2, 16.6);
    assert_eq!(empty_h.spy.picker_requests().len(), 1);
    let primary = empty_h.primary_pane.clone();
    empty_h.trigger_surface_action(&primary, ACTION_SELECT_INSTRUMENT);
    assert_eq!(empty_h.spy.picker_requests().len(), 2);

    let route = spot_route();
    let (btc_key, btc_info) = spot_listing(&route, "BTC", "USDT", "BTCUSDT", "0.01", "0.001");
    let btc_sel = InstrumentSelection::new(btc_key.clone());

    let hub = Arc::new(MockOrderBookHub::new());
    hub.set_catalog(vec![spot_scope(&route)], vec![btc_info.clone()]);
    let ws_producer: Arc<Mutex<Option<StreamProducer<OrderBookUpdate>>>> =
        Arc::new(Mutex::new(None));
    {
        let ws = Arc::clone(&ws_producer);
        hub.set_on_subscribe_order_book(move |_listing, _depth| {
            let (prod, stream) = data_stream_channel(64);
            *ws.lock().unwrap() = Some(prod);
            Ok(stream)
        });
    }
    {
        let key = btc_key;
        hub.set_on_order_book(move |_listing, _depth| {
            Ok(OrderBookSnapshot {
                listing: key.clone(),
                sequence: 1,
                timestamp: ts(1_700_000_000_000),
                asks: levels(&[("51001.00", "2.000")]),
                bids: levels(&[("50999.00", "3.000")]),
            })
        });
    }

    let hub_setup = Arc::clone(&hub);
    let mut h = WidgetHarness::for_widget::<OrderBookWidget>(
        i18n_locales::catalog::embedded(),
        InstrumentTabsConfig::from_tabs(
            vec![tab_spec(
                Some(btc_sel.clone()),
                &OrderBookTabConfig::default(),
            )],
            0,
        ),
        move |_rt, services, _host| register_hub(services, &hub_setup),
    );
    h.set_venue_state(VenueId::Binance, VenueLoadState::Loaded);
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("51001.00"))
    });
    assert_eq!(
        order_book_view(&h).referenced_venues(),
        VenueMask::single(VenueId::Binance)
    );

    hub.set_catalog(Vec::new(), Vec::new());
    h.bump_catalog();
    h.set_venue_state(VenueId::Binance, VenueLoadState::Unloaded);
    h.pump_frames(4, 16.6);

    assert_contains_text(h.window(), "Binance Disconnected");
    assert_contains_text(h.window(), "Connect Binance");
    assert_contains_text(h.window(), "Switch Instrument");
    assert_eq!(
        order_book_view(&h).active_selection(),
        Some(btc_sel.clone())
    );
    assert_eq!(order_book_view(&h).tabs().config().tabs.len(), 1);
    assert_eq!(
        order_book_view(&h).tabs().config().tabs[0].selection,
        Some(btc_sel.clone())
    );
    assert_eq!(
        order_book_view(&h).referenced_venues(),
        VenueMask::single(VenueId::Binance)
    );
    h.pump_until(Duration::from_secs(2), |_| {
        ws_producer
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|p| p.is_closed())
    });

    h.click_a11y(accesskit::Role::Button, "Connect Binance");
    h.pump_frames(2, 16.6);
    assert_eq!(
        h.spy.venue_requests(),
        vec![VenueHostRequest::Connect(VenueId::Binance)]
    );

    h.set_venue_state(VenueId::Binance, VenueLoadState::Loading);
    assert_contains_text(h.window(), "Connecting Binance...");

    h.set_venue_state(
        VenueId::Binance,
        VenueLoadState::Failed(MarketError::Timeout),
    );
    assert_contains_text(h.window(), "Retry");
    h.click_a11y(accesskit::Role::Button, "Retry");
    h.pump_frames(2, 16.6);
    assert_eq!(
        h.spy.venue_requests(),
        vec![
            VenueHostRequest::Connect(VenueId::Binance),
            VenueHostRequest::Connect(VenueId::Binance),
        ]
    );

    h.set_venue_needs_credentials(VenueId::Binance, true);
    assert_contains_text(h.window(), "Configure Credentials");
    h.click_a11y(accesskit::Role::Button, "Configure Credentials");
    h.pump_frames(2, 16.6);
    assert_eq!(
        h.spy.venue_requests().last(),
        Some(&VenueHostRequest::ConfigureCredentials(VenueId::Binance))
    );

    h.click_a11y(accesskit::Role::Button, "Switch Instrument");
    h.pump_frames(2, 16.6);
    assert_eq!(h.spy.picker_requests().len(), 1);

    h.set_venue_needs_credentials(VenueId::Binance, false);
    hub.set_catalog(vec![spot_scope(&route)], vec![btc_info]);
    h.bump_catalog();
    h.set_venue_state(VenueId::Binance, VenueLoadState::Loaded);
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("51001.00"))
    });
    assert_not_contains_text(h.window(), "Binance Disconnected");
    assert_eq!(order_book_view(&h).active_selection(), Some(btc_sel));
}

#[test]
fn rapid_inmemory_connect_disconnect_credentials_reconnect_preserves_multitab_config() {
    let bin_route = spot_route();
    let okx_route = VenueRoute::new_static(VenueId::Okx, OKX_SWAP);
    let (btc_key, btc_info) = spot_listing(&bin_route, "BTC", "USDT", "BTCUSDT", "0.01", "0.001");
    let (eth_key, eth_info) =
        spot_listing(&okx_route, "ETH", "USDT", "ETH-USDT-SWAP", "0.01", "0.01");
    let btc_sel = InstrumentSelection::new(btc_key.clone());
    let eth_sel = InstrumentSelection::new(eth_key);

    let hub = Arc::new(MockOrderBookHub::new());
    hub.inner.set_venue_load_fixture(
        VenueId::Binance,
        vec![spot_scope(&bin_route)],
        vec![btc_info],
    );
    hub.inner
        .set_venue_load_fixture(VenueId::Okx, vec![spot_scope(&okx_route)], vec![eth_info]);
    let ws_producer: Arc<Mutex<Option<StreamProducer<OrderBookUpdate>>>> =
        Arc::new(Mutex::new(None));
    {
        let ws = Arc::clone(&ws_producer);
        hub.set_on_subscribe_order_book(move |_listing, _depth| {
            let (prod, stream) = data_stream_channel(64);
            *ws.lock().unwrap() = Some(prod);
            Ok(stream)
        });
    }
    {
        let key = btc_key;
        hub.set_on_order_book(move |listing, _depth| {
            let price = if listing == key {
                "51001.00"
            } else {
                "3101.00"
            };
            let bid = if listing == key {
                "50999.00"
            } else {
                "3099.00"
            };
            Ok(OrderBookSnapshot {
                listing,
                sequence: 1,
                timestamp: ts(1_700_000_000_000),
                asks: levels(&[(price, "2.000")]),
                bids: levels(&[(bid, "3.000")]),
            })
        });
    }

    let tab1_cfg = OrderBookTabConfig {
        display_mode: OrderBookDisplayMode::AsksOnly,
        ..OrderBookTabConfig::default()
    };
    let tab2_cfg = OrderBookTabConfig {
        display_mode: OrderBookDisplayMode::BidsOnly,
        ..OrderBookTabConfig::default()
    };
    let hub_setup = Arc::clone(&hub);
    let mut t1 = InstrumentTabEntry::with_selection(btc_sel.clone(), true);
    t1.config = tab1_cfg;
    let mut t2 = InstrumentTabEntry::with_selection(eth_sel.clone(), false);
    t2.config = tab2_cfg;
    let mut h = WidgetHarness::for_widget::<OrderBookWidget>(
        i18n_locales::catalog::embedded(),
        InstrumentTabsConfig::from_tabs(vec![t1, t2], 0),
        move |_rt, services, _host| register_hub(services, &hub_setup),
    );
    assert!(h.spy.venue_requests().is_empty());

    for _ in 0..2 {
        h.runtime
            .block_on(hub.inner.load(VenueId::Binance))
            .expect("load binance");
        h.runtime
            .block_on(hub.inner.load(VenueId::Okx))
            .expect("load okx");
        h.sync_venue_directory(&hub.inner);
        h.bump_catalog();
        h.pump_until(Duration::from_secs(3), |harness| {
            harness
                .visible_texts()
                .iter()
                .any(|t| t.contains("51001.00"))
        });

        h.runtime.block_on(hub.inner.disconnect(VenueId::Binance));
        h.sync_venue_directory(&hub.inner);
        h.bump_catalog();
        h.pump_frames(3, 16.6);
        assert_contains_text(h.window(), "Binance Disconnected");
        assert!(
            ws_producer
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|p| p.is_closed())
        );

        h.set_venue_needs_credentials(VenueId::Binance, true);
        h.pump_frames(2, 16.6);
        assert_contains_text(h.window(), "Configure Credentials");
        h.set_venue_needs_credentials(VenueId::Binance, false);
        h.pump_frames(2, 16.6);
        assert_contains_text(h.window(), "Connect Binance");

        let tabs_cfg = order_book_view(&h).tabs().config();
        assert_eq!(tabs_cfg.tabs.len(), 2);
        assert_eq!(tabs_cfg.tabs[0].selection, Some(btc_sel.clone()));
        assert!(tabs_cfg.tabs[0].pinned);
        assert_eq!(
            tabs_cfg.tabs[0].config.display_mode,
            OrderBookDisplayMode::AsksOnly
        );
        assert_eq!(tabs_cfg.tabs[1].selection, Some(eth_sel.clone()));
        assert_eq!(
            tabs_cfg.tabs[1].config.display_mode,
            OrderBookDisplayMode::BidsOnly
        );
    }

    h.runtime
        .block_on(hub.inner.load(VenueId::Binance))
        .expect("reload binance");
    h.sync_venue_directory(&hub.inner);
    h.bump_catalog();
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("51001.00"))
    });
    assert_not_contains_text(h.window(), "Binance Disconnected");
}
