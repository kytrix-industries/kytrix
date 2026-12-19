use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use ahash::AHashMap;
use data_core::{
    decimal::{Decimal, parse_decimal},
    download::BoxFuture,
    stream::{DataStream, StreamCloseReason, StreamProducer, StreamState, data_stream_channel},
    time::UnixMillis,
};
use i18n::locale::Locale;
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
        BINANCE_SPOT, BINANCE_USD_M_PERP, CapabilityId, CapabilitySet, HYPERLIQUID_CORE_PERP,
        LONGBRIDGE_US, ScopeDescriptor, VenueId, VenueRoute,
    },
};
use parking_lot::Mutex;
use smol_str::SmolStr;
use tokio::sync::watch;
use ui::{
    controls::scrollbar::OverlayScrollbarHandle,
    event::{InputKind, Modifiers, PointerButton},
    kit::icon::IconName,
    math::{LogicalPoint, px},
};
use widget::{
    contract::{Widget, WidgetContext, WidgetInit},
    descriptor::{InstrumentCapabilitySpec, InstrumentRole, WidgetCategory, WidgetDescriptor},
    follow::FollowOutcome,
    headless::{assertions::assert_not_contains_text, harness::WidgetHarness},
    identity::WidgetId,
    persistence::{
        PaneContentSpec, PaneId, WidgetConfig, WidgetConfigSchemaVersion, WorkspaceLayout,
        decode_or_default,
    },
    services::ServiceMap,
    status::WidgetStatusState,
};
use widget_watchlist::{config::WatchlistConfig, widget::WatchlistWidget};

pub const TICKER_CAPS: CapabilitySet = CapabilitySet::EMPTY.with(CapabilityId::Tickers);

pub fn primary_command_modifier() -> Modifiers {
    if cfg!(target_os = "macos") {
        Modifiers::META
    } else {
        Modifiers::CTRL
    }
}

pub struct FakeMarketRig {
    pub hub: InMemoryMarketHub,
    pub binance_spot: VenueRoute,
    pub binance_perp: VenueRoute,
    pub hyperliquid_perp: VenueRoute,
    pub longbridge_us: VenueRoute,
    pub scopes: Mutex<Vec<ScopeDescriptor>>,
    pub listings: Mutex<Vec<ListingInfo>>,
    pub fetch_answers: Mutex<AHashMap<ListingKey, Result<Ticker, MarketError>>>,
    pub subscribe_errors: Mutex<AHashMap<ListingKey, MarketError>>,
    pub subscribe_prefill: Mutex<AHashMap<ListingKey, Ticker>>,
    pub producers: Mutex<AHashMap<ListingKey, Vec<StreamProducer<Ticker>>>>,
    pub subscribe_counts: Mutex<AHashMap<ListingKey, usize>>,
    pub fetch_counts: Mutex<AHashMap<ListingKey, usize>>,
    pub candle_requests: AtomicUsize,
}

impl FakeMarketRig {
    pub fn new() -> Self {
        Self {
            hub: InMemoryMarketHub::new(),
            binance_spot: VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT),
            binance_perp: VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP),
            hyperliquid_perp: VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP),
            longbridge_us: VenueRoute::new_static(VenueId::Longbridge, LONGBRIDGE_US),
            scopes: Mutex::new(Vec::new()),
            listings: Mutex::new(Vec::new()),
            fetch_answers: Mutex::new(AHashMap::new()),
            subscribe_errors: Mutex::new(AHashMap::new()),
            subscribe_prefill: Mutex::new(AHashMap::new()),
            producers: Mutex::new(AHashMap::new()),
            subscribe_counts: Mutex::new(AHashMap::new()),
            fetch_counts: Mutex::new(AHashMap::new()),
            candle_requests: AtomicUsize::new(0),
        }
    }

    pub fn upsert_venue(
        &self,
        venue: VenueId,
        new_scopes: Vec<ScopeDescriptor>,
        new_listings: Vec<ListingInfo>,
    ) {
        let mut scopes = self.scopes.lock();
        scopes.retain(|s| s.route.venue != venue);
        scopes.extend(new_scopes);
        let mut listings = self.listings.lock();
        listings.retain(|l| l.key.route.venue != venue);
        listings.extend(new_listings);
        self.hub.set_catalog(scopes.clone(), listings.clone());
    }

    pub fn load_binance(&self, entries: Vec<ListingInfo>) {
        self.upsert_venue(
            VenueId::Binance,
            vec![
                ScopeDescriptor {
                    route: self.binance_spot.clone(),
                    capabilities: TICKER_CAPS,
                    has_catalog: true,
                },
                ScopeDescriptor {
                    route: self.binance_perp.clone(),
                    capabilities: TICKER_CAPS,
                    has_catalog: true,
                },
            ],
            entries,
        );
    }

    pub fn load_hyperliquid(&self, entries: Vec<ListingInfo>) {
        self.upsert_venue(
            VenueId::Hyperliquid,
            vec![ScopeDescriptor {
                route: self.hyperliquid_perp.clone(),
                capabilities: TICKER_CAPS,
                has_catalog: true,
            }],
            entries,
        );
    }

    pub fn load_longbridge(&self, entries: Vec<ListingInfo>) {
        self.upsert_venue(
            VenueId::Longbridge,
            vec![ScopeDescriptor {
                route: self.longbridge_us.clone(),
                capabilities: TICKER_CAPS,
                has_catalog: true,
            }],
            entries,
        );
    }

    pub fn set_fetch_ok(&self, key: ListingKey, ticker: Ticker) {
        self.fetch_answers.lock().insert(key, Ok(ticker));
    }

    pub fn set_fetch_err(&self, key: ListingKey, error: MarketError) {
        self.fetch_answers.lock().insert(key, Err(error));
    }

    pub fn set_subscribe_prefill(&self, key: ListingKey, ticker: Ticker) {
        self.subscribe_prefill.lock().insert(key, ticker);
    }

    pub fn clear_subscribe_err(&self, key: &ListingKey) {
        self.subscribe_errors.lock().remove(key);
    }

    pub fn push_ticker(&self, key: &ListingKey, ticker: Ticker) {
        let guard = self.producers.lock();
        let senders = guard.get(key).expect("active subscription for key");
        let last = senders.last().expect("active ticker producer");
        let _ = last.try_push(ticker);
    }

    pub fn push_status(&self, key: &ListingKey, state: StreamState) {
        let guard = self.producers.lock();
        let senders = guard.get(key).expect("active subscription for key");
        let last = senders.last().expect("active ticker producer");
        last.set_state(state);
    }

    pub fn push_gap(&self, key: &ListingKey) {
        let guard = self.producers.lock();
        let senders = guard.get(key).expect("active subscription for key");
        let last = senders.last().expect("active ticker producer");
        last.mark_gap();
    }

    pub fn close_stream(&self, key: &ListingKey, reason: StreamCloseReason) {
        let producer = self
            .producers
            .lock()
            .get_mut(key)
            .and_then(Vec::pop)
            .expect("active ticker producer to close");
        producer.close(reason);
    }

    pub fn subscribe_count(&self, key: &ListingKey) -> usize {
        self.subscribe_counts.lock().get(key).copied().unwrap_or(0)
    }

    pub fn fetch_count(&self, key: &ListingKey) -> usize {
        self.fetch_counts.lock().get(key).copied().unwrap_or(0)
    }

    pub fn candle_request_count(&self) -> usize {
        self.candle_requests.load(Ordering::Acquire)
    }
}

impl CatalogReader for FakeMarketRig {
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

impl MarketDataSource for FakeMarketRig {
    fn candles(&self, query: CandleQuery) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
        self.candle_requests.fetch_add(1, Ordering::AcqRel);
        self.hub.candles(query)
    }

    fn subscribe_candles(
        &self,
        listing: ListingKey,
        timeframe: TimeFrame,
        adjustment: Adjustment,
    ) -> BoxFuture<'_, Result<DataStream<Candle>, MarketError>> {
        self.hub.subscribe_candles(listing, timeframe, adjustment)
    }

    fn order_book(
        &self,
        listing: ListingKey,
        depth: u16,
    ) -> BoxFuture<'_, Result<OrderBookSnapshot, MarketError>> {
        self.hub.order_book(listing, depth)
    }

    fn subscribe_order_book(
        &self,
        listing: ListingKey,
        depth: u16,
    ) -> BoxFuture<'_, Result<DataStream<OrderBookUpdate>, MarketError>> {
        self.hub.subscribe_order_book(listing, depth)
    }

    fn trades(
        &self,
        listing: ListingKey,
        limit: usize,
    ) -> BoxFuture<'_, Result<Vec<MarketTrade>, MarketError>> {
        self.hub.trades(listing, limit)
    }

    fn subscribe_trades(
        &self,
        listing: ListingKey,
    ) -> BoxFuture<'_, Result<DataStream<MarketTrade>, MarketError>> {
        self.hub.subscribe_trades(listing)
    }

    fn subscribe_force_orders(
        &self,
        route: VenueRoute,
    ) -> BoxFuture<'_, Result<DataStream<ForceOrder>, MarketError>> {
        self.hub.subscribe_force_orders(route)
    }

    fn ticker(&self, listing: ListingKey) -> BoxFuture<'_, Result<Ticker, MarketError>> {
        *self.fetch_counts.lock().entry(listing.clone()).or_insert(0) += 1;
        let answer = self
            .fetch_answers
            .lock()
            .get(&listing)
            .cloned()
            .unwrap_or(Err(MarketError::ServiceClosed));
        Box::pin(async move { answer })
    }

    fn all_tickers(&self, route: VenueRoute) -> BoxFuture<'_, Result<Vec<Ticker>, MarketError>> {
        self.hub.all_tickers(route)
    }

    fn subscribe_ticker(
        &self,
        listing: ListingKey,
    ) -> BoxFuture<'_, Result<DataStream<Ticker>, MarketError>> {
        *self
            .subscribe_counts
            .lock()
            .entry(listing.clone())
            .or_insert(0) += 1;
        if let Some(err) = self.subscribe_errors.lock().get(&listing).cloned() {
            return Box::pin(async move { Err(err) });
        }
        let (prod, stream) = data_stream_channel(64);
        if let Some(prefill) = self.subscribe_prefill.lock().get(&listing).cloned() {
            let _ = prod.try_push(prefill);
        }
        self.producers.lock().entry(listing).or_default().push(prod);
        Box::pin(async move { Ok(stream) })
    }

    fn open_interest(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<OpenInterestPoint>, MarketError>> {
        self.hub.open_interest(query)
    }

    fn top_trader_account_ratio(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        self.hub.top_trader_account_ratio(query)
    }

    fn top_trader_position_ratio(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        self.hub.top_trader_position_ratio(query)
    }

    fn long_short_account_ratio(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        self.hub.long_short_account_ratio(query)
    }

    fn taker_volume(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<TakerVolumePoint>, MarketError>> {
        self.hub.taker_volume(query)
    }

    fn prediction_events(
        &self,
        query: PredictionEventsQuery,
    ) -> BoxFuture<'_, Result<PredictionEventsPage, MarketError>> {
        self.hub.prediction_events(query)
    }

    fn prediction_event(
        &self,
        event: PredictionEventRef,
    ) -> BoxFuture<'_, Result<PredictionEventDetail, MarketError>> {
        self.hub.prediction_event(event)
    }

    fn prediction_series(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        range: PredictionRange,
    ) -> BoxFuture<'_, Result<Vec<PredictionSeries>, MarketError>> {
        self.hub.prediction_series(event, legs, range)
    }

    fn subscribe_prediction_series(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionSeries>>, MarketError>> {
        self.hub.subscribe_prediction_series(event, legs)
    }

    fn prediction_order_book(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<PredictionOrderBook, MarketError>> {
        self.hub.prediction_order_book(event, legs, leg)
    }

    fn subscribe_prediction_order_book(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionOrderBookUpdate>>, MarketError>> {
        self.hub.subscribe_prediction_order_book(event, legs, leg)
    }
}

pub fn register_rig(services: &ServiceMap, rig: &Arc<FakeMarketRig>) {
    services.insert::<dyn CatalogReader>(Arc::clone(rig) as Arc<dyn CatalogReader>);
    services.insert::<dyn MarketDataSource>(Arc::clone(rig) as Arc<dyn MarketDataSource>);
}

pub fn dec(s: &str) -> Decimal {
    parse_decimal(s).expect("decimal")
}

pub fn spot_entry(route: &VenueRoute, base: &str, quote: &str, symbol: &str) -> ListingInfo {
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
        price_tick: dec("0.01"),
        qty_step: dec("0.001"),
        contract_size: None,
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: TICKER_CAPS,
    }
}

pub fn perp_entry(
    route: &VenueRoute,
    base: &str,
    quote: &str,
    settle: &str,
    symbol: &str,
) -> ListingInfo {
    let instrument = Instrument::Perpetual {
        base: SmolStr::new(base),
        quote: SmolStr::new(quote),
        settle: SmolStr::new(settle),
    };
    ListingInfo {
        key: instrument.listing_key(route.clone()),
        instrument,
        status: ListingStatus::Trading,
        description: None,
        native_symbol: SmolStr::new(symbol),
        price_tick: dec("0.01"),
        qty_step: dec("0.001"),
        contract_size: None,
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: TICKER_CAPS,
    }
}

pub fn us_entry(route: &VenueRoute, symbol: &str, name: &str) -> ListingInfo {
    let code = symbol.strip_suffix(".US").unwrap_or(symbol);
    let instrument = Instrument::Spot {
        base: SmolStr::new(code),
        quote: SmolStr::new_static("USD"),
        disambiguator: None,
    };
    ListingInfo {
        key: instrument.listing_key(route.clone()),
        instrument,
        status: ListingStatus::Trading,
        description: Some(SmolStr::new(name)),
        native_symbol: SmolStr::new(symbol),
        price_tick: dec("0.01"),
        qty_step: Decimal::ONE,
        contract_size: None,
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: TICKER_CAPS,
    }
}

pub struct TickerSpec<'a> {
    pub monotonic_id: Option<i64>,
    pub open: &'a str,
    pub high: Option<&'a str>,
    pub low: Option<&'a str>,
    pub last: &'a str,
    pub volume: &'a str,
    pub quote_volume: Option<&'a str>,
    pub mark_price: Option<&'a str>,
    pub index_price: Option<&'a str>,
    pub ts_ms: i64,
}

pub fn make_ticker_spec(listing: ListingKey, spec: TickerSpec<'_>) -> Ticker {
    Ticker {
        listing,
        timestamp: UnixMillis::new(spec.ts_ms).expect("ts"),
        monotonic_id: spec.monotonic_id,
        open: dec(spec.open),
        high: spec.high.map(dec),
        low: spec.low.map(dec),
        last: dec(spec.last),
        volume: dec(spec.volume),
        quote_volume: spec.quote_volume.map(dec),
        mark_price: spec.mark_price.map(dec),
        index_price: spec.index_price.map(dec),
    }
}

pub fn make_ticker(
    listing: ListingKey,
    monotonic_id: Option<i64>,
    open: &str,
    last: &str,
    volume: &str,
    quote_volume: Option<&str>,
) -> Ticker {
    make_ticker_spec(
        listing,
        TickerSpec {
            monotonic_id,
            open,
            high: None,
            low: None,
            last,
            volume,
            quote_volume,
            mark_price: None,
            index_price: None,
            ts_ms: 1_700_000_123_000,
        },
    )
}

pub fn decode_saved_watchlist_config(harness: &WidgetHarness) -> WatchlistConfig {
    let doc = harness
        .spy
        .last_saved_document()
        .expect("saved workspace document");
    let entry = doc.entries.first().expect("workspace entry");
    fn find_widget(layout: &WorkspaceLayout) -> Option<WatchlistConfig> {
        match layout {
            WorkspaceLayout::Pane { pane } => match &pane.content {
                PaneContentSpec::Widget { widget_id, config }
                    if widget_id.as_str() == "kytrix.watchlist" =>
                {
                    Some(decode_or_default::<WatchlistConfig>(config.clone()))
                }
                _ => None,
            },
            WorkspaceLayout::Split { head, tail, .. } => {
                find_widget(head).or_else(|| find_widget(tail))
            }
        }
    }
    find_widget(&entry.layout).expect("watchlist pane in saved document")
}

pub fn right_click(harness: &mut WidgetHarness, x: f32, y: f32) {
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
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
        },
    );
    harness.headless.inject_input(
        harness.win,
        InputKind::PointerUp {
            position: pos,
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
        },
    );
    harness.pump_frames(2, 16.6);
}

pub fn assert_no_row_selection(harness: &WidgetHarness, pane_id: &PaneId) {
    let (backdrop_children, expected_children) = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(pane_id)
            .expect("wl");
        (
            harness.window().children(wl.backdrop_layer_node()).len(),
            3 + wl.mounted_row_slots(),
        )
    };
    assert_eq!(
        backdrop_children, expected_children,
        "backdrop_layer must contain only hover_veil, hover_edge, drag_indicator, and row flash bars"
    );
    for node in harness.dom_nodes() {
        if node.a11y_role == Some(accesskit::Role::Row) {
            assert_eq!(
                node.a11y_selected, None,
                "watchlist rows must never expose a11y_selected: {:?}",
                node.a11y_label
            );
        }
    }
}

pub fn assert_no_legacy_filter_controls(harness: &WidgetHarness) {
    for node in harness.dom_nodes() {
        assert_ne!(
            node.a11y_role,
            Some(accesskit::Role::ComboBox),
            "watchlist must not contain any ComboBox venue filter: {:?}",
            node.a11y_label
        );
        assert_ne!(
            node.a11y_role,
            Some(accesskit::Role::TextInput),
            "watchlist must not contain any TextInput symbol search when not renaming: {:?}",
            node.a11y_label
        );
    }
    for forbidden in [
        "All venues",
        "全部市场",
        "Filter by symbol",
        "输入标的代码筛选",
        "Clear filter",
        "清空筛选",
    ] {
        assert_not_contains_text(harness.window(), forbidden);
    }
}

pub fn assert_toolbar_layout_aligned(harness: &WidgetHarness, pane_id: &PaneId, locale: Locale) {
    let (bar_node, seg_node, add_node, bar_r, seg_r, add_r) = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(pane_id)
            .expect("wl");
        let bar_node = wl.toolbar_node();
        let seg_node = wl.polarity_control_node();
        let add_node = wl.add_instrument_btn_node();
        (
            bar_node,
            seg_node,
            add_node,
            harness.rect_of(bar_node),
            harness.rect_of(seg_node),
            harness.rect_of(add_node),
        )
    };
    assert_eq!(
        harness.window().a11y_role(bar_node),
        Some(accesskit::Role::Toolbar)
    );
    let expected_toolbar_label = match locale {
        Locale::En => "Toolbar",
        Locale::ZhCn => "工具栏",
    };
    assert_eq!(
        harness.window().a11y_label(bar_node),
        Some(expected_toolbar_label)
    );
    assert_eq!(
        harness.window().children(bar_node),
        vec![seg_node, add_node],
        "toolbar must contain left polarity SegmentedControl and right add instrument button"
    );
    assert_eq!(
        harness.window().a11y_role(seg_node),
        Some(accesskit::Role::RadioGroup)
    );
    let expected_labels = match locale {
        Locale::En => ["All", "Up", "Down"],
        Locale::ZhCn => ["全部", "上涨", "下跌"],
    };
    let children = harness.window().children(seg_node);
    assert_eq!(children.len(), 4);
    for (btn, expected) in children.into_iter().skip(1).zip(expected_labels) {
        assert_eq!(
            harness.window().a11y_role(btn),
            Some(accesskit::Role::RadioButton)
        );
        assert_eq!(harness.window().a11y_label(btn), Some(expected));
    }
    let expected_add_label = match locale {
        Locale::En => "Add instrument",
        Locale::ZhCn => "添加标的",
    };
    assert_eq!(
        harness.window().a11y_role(add_node),
        Some(accesskit::Role::Button)
    );
    assert_eq!(
        harness.window().a11y_label(add_node),
        Some(expected_add_label)
    );
    let theme = harness.host.current_theme(harness.headless.reactive());
    assert_eq!(
        harness
            .window()
            .visual_style(add_node)
            .expect("add btn visual")
            .background,
        theme.palette.control,
        "add instrument button must use Default glass tone at rest"
    );
    let bar_left = bar_r.origin.x.value();
    let bar_right = bar_left + bar_r.size.width.value();
    let seg_right = seg_r.origin.x.value() + seg_r.size.width.value();
    let add_right = add_r.origin.x.value() + add_r.size.width.value();
    assert!(
        (seg_r.origin.x.value() - (bar_left + 8.0)).abs() <= 1.0,
        "polarity SegmentedControl must align flush left in toolbar: bar={bar_r:?} seg={seg_r:?}"
    );
    assert!(
        (bar_right - 8.0 - add_right).abs() <= 1.0,
        "add instrument button must align flush right in toolbar: bar={bar_r:?} add={add_r:?}"
    );
    assert!(
        seg_right <= add_r.origin.x.value() + 0.5,
        "polarity control and add button must not overlap: seg={seg_r:?} add={add_r:?}"
    );
    assert!(
        seg_r.origin.y.value() >= bar_r.origin.y.value() - 0.5
            && seg_r.origin.y.value() + seg_r.size.height.value()
                <= bar_r.origin.y.value() + bar_r.size.height.value() + 0.5,
        "polarity SegmentedControl clipped vertically: seg={seg_r:?} bar={bar_r:?}"
    );
    assert!(
        add_r.origin.y.value() >= bar_r.origin.y.value() - 0.5
            && add_r.origin.y.value() + add_r.size.height.value()
                <= bar_r.origin.y.value() + bar_r.size.height.value() + 0.5,
        "add instrument button clipped vertically: add={add_r:?} bar={bar_r:?}"
    );
    assert!(
        seg_r.size.width.value() > 40.0
            && seg_r.size.height.value() >= 20.0
            && add_r.size.width.value() >= 18.0
            && add_r.size.height.value() >= 18.0,
        "toolbar controls must have non-degenerate dimensions: seg={seg_r:?} add={add_r:?}"
    );
    assert_no_legacy_filter_controls(harness);
}

pub fn drag_wl_scrollbar(harness: &mut WidgetHarness, sb: &OverlayScrollbarHandle, dy: f32) {
    let dpr = harness.window().scale().value().max(1.0);
    let hit_ov = harness
        .window()
        .node_motion(sb.hit_target())
        .rect_override()
        .expect("hit target rect");
    let cx = (hit_ov[0] + hit_ov[2] * 0.5) / dpr;
    let cy = (hit_ov[1] + hit_ov[3] * 0.5) / dpr;
    let start = LogicalPoint::new(px(cx), px(cy));
    let end = LogicalPoint::new(px(cx), px(cy + dy));
    harness.headless.inject_input(
        harness.win,
        InputKind::PointerMove {
            position: start,
            modifiers: Modifiers::empty(),
        },
    );
    harness.pump_frames(2, 16.6);
    harness.headless.inject_input(
        harness.win,
        InputKind::PointerDown {
            position: start,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    harness.pump_frames(1, 16.6);
    harness.headless.inject_input(
        harness.win,
        InputKind::PointerMove {
            position: end,
            modifiers: Modifiers::empty(),
        },
    );
    harness.pump_frames(2, 16.6);
    harness.headless.inject_input(
        harness.win,
        InputKind::PointerUp {
            position: end,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    harness.pump_until_idle(60);
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct FollowSpyConfig;

impl WidgetConfig for FollowSpyConfig {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::V1;
}

pub struct FollowSpyShared {
    pub received: Mutex<Vec<InstrumentSelection>>,
    pub outbound: Mutex<Option<InstrumentSelection>>,
    pub received_count: AtomicUsize,
}

impl FollowSpyShared {
    pub fn new() -> Self {
        Self {
            received: Mutex::new(Vec::new()),
            outbound: Mutex::new(None),
            received_count: AtomicUsize::new(0),
        }
    }
}

pub struct FollowSpyWidget {
    shared: Arc<FollowSpyShared>,
}

impl Widget for FollowSpyWidget {
    type Config = FollowSpyConfig;
    type Warm = ();

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("kytrix.test_follow_spy"),
        "widget.names.empty",
        WidgetCategory::Market,
        IconName::Eye,
        FollowSpyConfig::SCHEMA_VERSION,
    )
    .with_instrument_role(InstrumentRole::Follow(InstrumentCapabilitySpec::new(
        CapabilityId::Tickers,
    )));

    fn mount(_init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let shared = ctx
            .host
            .service::<FollowSpyShared>()
            .expect("follow spy shared service");
        ctx.set_status(WidgetStatusState::Ready, true);
        Self { shared }
    }

    fn poll_async(&mut self, ctx: &mut WidgetContext<'_>) {
        if let Some(sel) = self.shared.outbound.lock().take() {
            ctx.publish_follow(sel);
        }
    }

    fn on_follow_instrument(
        &mut self,
        selection: &InstrumentSelection,
        _ctx: &mut WidgetContext<'_>,
    ) -> FollowOutcome {
        self.shared.received.lock().push(selection.clone());
        self.shared.received_count.fetch_add(1, Ordering::AcqRel);
        FollowOutcome::Accepted
    }

    fn config(&self) -> Self::Config {
        FollowSpyConfig
    }
}
