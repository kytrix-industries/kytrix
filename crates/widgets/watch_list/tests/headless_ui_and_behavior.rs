use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use ahash::AHashMap;
use data_core::{
    BoxFuture, DataStream, Decimal, StreamCloseReason, StreamProducer, StreamState, UnixMillis,
    data_stream_channel, parse_decimal,
};
use i18n::Locale;
use market_model::{
    Adjustment, BINANCE_SPOT, BINANCE_USD_M_PERP, Candle, CandleQuery, CapabilityId, CapabilitySet,
    CatalogReader, CatalogSnapshot, ForceOrder, HYPERLIQUID_CORE_PERP, InstrumentKind,
    InstrumentSelection, LONGBRIDGE_US, ListingInfo, ListingKey, ListingStatus,
    LongShortRatioPoint, MarketDataSource, MarketError, MarketTrade, OpenInterestPoint,
    OrderBookSnapshot, OrderBookUpdate, PredictionEventDetail, PredictionEventRef,
    PredictionEventsPage, PredictionEventsQuery, PredictionLegRef, PredictionOrderBook,
    PredictionOrderBookUpdate, PredictionRange, PredictionSeries, QuantityKind, ScopeDescriptor,
    StatsQuery, TakerVolumePoint, Ticker, TimeFrame, VenueId, VenueRoute,
    test_support::FakeMarketHub,
};
use parking_lot::Mutex;
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use tokio::sync::watch;
use ui::{
    color::Color,
    event::{InputKind, KeyCode, Modifiers, PointerButton},
    headless::HeadlessBackend,
    kit::icon::IconName,
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
};
use watch_list::{
    ActiveMarketWindow, FilterPolarity, MAX_WATCH_LIST_ENTRIES, MAX_WATCH_LISTS, SortDirection,
    WatchColumn, WatchListConfig, WatchListGroupConfig, WatchListSort, WatchListSortColumn,
    WatchListWidget, WidthTier, hover_card::RANGE_TRACK_WIDTH_PX,
};
use widget::{
    prelude::*,
    test_support::{
        WidgetTestHarness, assert_contains_text, assert_has_a11y_role,
        assert_no_visible_text_overlap, assert_not_blank, assert_not_contains_text,
        assert_region_changed, assert_region_non_uniform, find_node_by_a11y, find_node_by_text,
    },
};

const TICKER_CAPS: CapabilitySet = CapabilitySet::EMPTY.with(CapabilityId::Tickers);

struct FakeMarketRig {
    hub: FakeMarketHub,
    binance_spot: VenueRoute,
    binance_perp: VenueRoute,
    hyperliquid_perp: VenueRoute,
    longbridge_us: VenueRoute,
    scopes: Mutex<Vec<ScopeDescriptor>>,
    listings: Mutex<Vec<ListingInfo>>,
    fetch_answers: Mutex<AHashMap<ListingKey, Result<Ticker, MarketError>>>,
    subscribe_errors: Mutex<AHashMap<ListingKey, MarketError>>,
    subscribe_prefill: Mutex<AHashMap<ListingKey, Ticker>>,
    producers: Mutex<AHashMap<ListingKey, Vec<StreamProducer<Ticker>>>>,
    subscribe_counts: Mutex<AHashMap<ListingKey, usize>>,
    fetch_counts: Mutex<AHashMap<ListingKey, usize>>,
    candle_requests: AtomicUsize,
}

impl FakeMarketRig {
    fn new() -> Self {
        Self {
            hub: FakeMarketHub::new(),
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

    fn upsert_venue(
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

    fn load_binance(&self, entries: Vec<ListingInfo>) {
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

    fn load_hyperliquid(&self, entries: Vec<ListingInfo>) {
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

    fn load_longbridge(&self, entries: Vec<ListingInfo>) {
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

    fn set_fetch_ok(&self, key: ListingKey, ticker: Ticker) {
        self.fetch_answers.lock().insert(key, Ok(ticker));
    }

    fn set_fetch_err(&self, key: ListingKey, error: MarketError) {
        self.fetch_answers.lock().insert(key, Err(error));
    }

    fn set_subscribe_prefill(&self, key: ListingKey, ticker: Ticker) {
        self.subscribe_prefill.lock().insert(key, ticker);
    }

    fn clear_subscribe_err(&self, key: &ListingKey) {
        self.subscribe_errors.lock().remove(key);
    }

    fn push_ticker(&self, key: &ListingKey, ticker: Ticker) {
        let guard = self.producers.lock();
        let senders = guard.get(key).expect("active subscription for key");
        let last = senders.last().expect("active ticker producer");
        let _ = last.try_push(ticker);
    }

    fn push_status(&self, key: &ListingKey, state: StreamState) {
        let guard = self.producers.lock();
        let senders = guard.get(key).expect("active subscription for key");
        let last = senders.last().expect("active ticker producer");
        last.set_state(state);
    }

    fn push_gap(&self, key: &ListingKey) {
        let guard = self.producers.lock();
        let senders = guard.get(key).expect("active subscription for key");
        let last = senders.last().expect("active ticker producer");
        last.mark_gap();
    }

    fn close_stream(&self, key: &ListingKey, reason: StreamCloseReason) {
        let producer = self
            .producers
            .lock()
            .get_mut(key)
            .and_then(Vec::pop)
            .expect("active ticker producer to close");
        producer.close(reason);
    }

    fn subscribe_count(&self, key: &ListingKey) -> usize {
        self.subscribe_counts.lock().get(key).copied().unwrap_or(0)
    }

    fn fetch_count(&self, key: &ListingKey) -> usize {
        self.fetch_counts.lock().get(key).copied().unwrap_or(0)
    }

    fn candle_request_count(&self) -> usize {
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

fn register_rig(services: &ServiceMap, rig: &Arc<FakeMarketRig>) {
    services.insert::<dyn CatalogReader>(Arc::clone(rig) as Arc<dyn CatalogReader>);
    services.insert::<dyn MarketDataSource>(Arc::clone(rig) as Arc<dyn MarketDataSource>);
}

fn dec(s: &str) -> Decimal {
    parse_decimal(s).expect("decimal")
}

fn spot_entry(route: &VenueRoute, base: &str, quote: &str, symbol: &str) -> ListingInfo {
    ListingInfo {
        key: ListingKey::new(route.clone(), symbol),
        kind: InstrumentKind::Spot,
        status: ListingStatus::Trading,
        base: SmolStr::new(base),
        quote: SmolStr::new(quote),
        settle: None,
        display_name: format_smolstr!("{base}/{quote}"),
        native_symbol: SmolStr::new(symbol),
        price_tick: dec("0.01"),
        qty_step: dec("0.001"),
        contract_size: None,
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: TICKER_CAPS,
    }
}

fn perp_entry(
    route: &VenueRoute,
    base: &str,
    quote: &str,
    settle: &str,
    symbol: &str,
) -> ListingInfo {
    ListingInfo {
        key: ListingKey::new(route.clone(), symbol),
        kind: InstrumentKind::Perpetual,
        status: ListingStatus::Trading,
        base: SmolStr::new(base),
        quote: SmolStr::new(quote),
        settle: Some(SmolStr::new(settle)),
        display_name: format_smolstr!("{base}/{quote}:{settle}"),
        native_symbol: SmolStr::new(symbol),
        price_tick: dec("0.01"),
        qty_step: dec("0.001"),
        contract_size: None,
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: TICKER_CAPS,
    }
}

fn us_entry(route: &VenueRoute, symbol: &str, name: &str) -> ListingInfo {
    ListingInfo {
        key: ListingKey::new(route.clone(), symbol),
        kind: InstrumentKind::Spot,
        status: ListingStatus::Trading,
        base: SmolStr::new(symbol),
        quote: SmolStr::new_static("USD"),
        settle: None,
        display_name: SmolStr::new(name),
        native_symbol: SmolStr::new(symbol),
        price_tick: dec("0.01"),
        qty_step: Decimal::ONE,
        contract_size: None,
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: TICKER_CAPS,
    }
}

#[allow(clippy::too_many_arguments)]
fn make_ticker_full(
    listing: ListingKey,
    monotonic_id: Option<i64>,
    open: &str,
    high: Option<&str>,
    low: Option<&str>,
    last: &str,
    volume: &str,
    quote_volume: Option<&str>,
    mark_price: Option<&str>,
    index_price: Option<&str>,
    ts_ms: i64,
) -> Ticker {
    Ticker {
        listing,
        timestamp: UnixMillis::new(ts_ms).expect("ts"),
        monotonic_id,
        open: dec(open),
        high: high.map(dec),
        low: low.map(dec),
        last: dec(last),
        volume: dec(volume),
        quote_volume: quote_volume.map(dec),
        mark_price: mark_price.map(dec),
        index_price: index_price.map(dec),
    }
}

fn make_ticker(
    listing: ListingKey,
    monotonic_id: Option<i64>,
    open: &str,
    last: &str,
    volume: &str,
    quote_volume: Option<&str>,
) -> Ticker {
    make_ticker_full(
        listing,
        monotonic_id,
        open,
        None,
        None,
        last,
        volume,
        quote_volume,
        None,
        None,
        1_700_000_123_000,
    )
}

fn decode_saved_watch_list_config(harness: &WidgetTestHarness) -> WatchListConfig {
    let doc = harness
        .spy
        .last_saved_document()
        .expect("saved workspace document");
    let entry = doc.entries.first().expect("workspace entry");
    fn find_widget(layout: &WorkspaceLayout) -> Option<WatchListConfig> {
        match layout {
            WorkspaceLayout::Pane { pane } => match &pane.content {
                PaneContentSpec::Widget { widget_id, config }
                    if widget_id.as_str() == "kytrix.watch_list" =>
                {
                    Some(decode_or_default::<WatchListConfig>(config.clone()))
                }
                _ => None,
            },
            WorkspaceLayout::Split { head, tail, .. } => {
                find_widget(head).or_else(|| find_widget(tail))
            }
        }
    }
    find_widget(&entry.layout).expect("watch_list pane in saved document")
}

fn right_click(harness: &mut WidgetTestHarness, x: f32, y: f32) {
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

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
struct FollowSpyConfig;

impl WidgetConfig for FollowSpyConfig {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::V1;
}

struct FollowSpyShared {
    received: Mutex<Vec<InstrumentSelection>>,
    outbound: Mutex<Option<InstrumentSelection>>,
    received_count: AtomicUsize,
}

impl FollowSpyShared {
    fn new() -> Self {
        Self {
            received: Mutex::new(Vec::new()),
            outbound: Mutex::new(None),
            received_count: AtomicUsize::new(0),
        }
    }
}

struct FollowSpyWidget {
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
    .with_instrument_role(InstrumentRole::TabbedFollow(InstrumentCapabilitySpec::new(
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

#[test]
fn config_validation_multi_list_global_100_cap_and_dedupe() {
    let empty: WatchListConfig = serde_json::from_str("{}").expect("empty default config");
    assert_eq!(empty.lists.len(), 1);
    assert!(empty.lists[0].entries.is_empty());

    let route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let k1 = ListingKey::new(route.clone(), "BTCUSDT");
    let k2 = ListingKey::new(route.clone(), "ETHUSDT");

    let valid = WatchListConfig {
        lists: vec![
            WatchListGroupConfig {
                id: SmolStr::new_static("core"),
                name: SmolStr::new_static("Core"),
                entries: vec![k1.clone(), k2.clone()],
                pinned: vec![k1.clone()],
                sort: Some(WatchListSort::new(
                    WatchListSortColumn::ChangePercent,
                    SortDirection::Desc,
                )),
            },
            WatchListGroupConfig {
                id: SmolStr::new_static("alt"),
                name: SmolStr::new_static("Alt"),
                entries: vec![k1.clone()],
                pinned: Vec::new(),
                sort: None,
            },
        ],
        active_list_id: SmolStr::new_static("core"),
    };
    let encoded = VersionedWidgetConfig::encode(&valid).expect("encode config");
    assert_eq!(encoded.decode::<WatchListConfig>(), Some(valid));

    let dup_in_list = serde_json::json!({
        "lists": [{ "id": "a", "entries": [k1, k1] }],
        "active_list_id": "a"
    })
    .to_string();
    assert!(serde_json::from_str::<WatchListConfig>(&dup_in_list).is_err());

    let orphan_pin = serde_json::json!({
        "lists": [{ "id": "a", "entries": [k1], "pinned": [k2] }],
        "active_list_id": "a"
    })
    .to_string();
    assert!(serde_json::from_str::<WatchListConfig>(&orphan_pin).is_err());

    let too_many_lists: Vec<WatchListGroupConfig> = (0..=MAX_WATCH_LISTS)
        .map(|i| WatchListGroupConfig {
            id: format_smolstr!("l{i}"),
            name: format_smolstr!("List {i}"),
            entries: Vec::new(),
            pinned: Vec::new(),
            sort: None,
        })
        .collect();
    let over_lists_json = serde_json::json!({
        "lists": too_many_lists,
        "active_list_id": "l0"
    })
    .to_string();
    assert!(serde_json::from_str::<WatchListConfig>(&over_lists_json).is_err());

    let exact_100: Vec<ListingKey> = (0..MAX_WATCH_LIST_ENTRIES)
        .map(|i| ListingKey::new(route.clone(), format!("SYM{i}USDT")))
        .collect();
    let shared_lists = serde_json::json!({
        "lists": [
            { "id": "a", "entries": exact_100 },
            { "id": "b", "entries": [exact_100[0], exact_100[1]] }
        ],
        "active_list_id": "a"
    })
    .to_string();
    assert!(serde_json::from_str::<WatchListConfig>(&shared_lists).is_ok());

    let extra = ListingKey::new(route, "OVER101USDT");
    let over_100_across_lists = serde_json::json!({
        "lists": [
            { "id": "a", "entries": exact_100 },
            { "id": "b", "entries": [extra] }
        ],
        "active_list_id": "a"
    })
    .to_string();
    assert!(serde_json::from_str::<WatchListConfig>(&over_100_across_lists).is_err());
}

#[test]
fn waiting_state_catalog_load_and_terminal_pruning_across_all_tabs() {
    let rig_slot: Arc<Mutex<Option<Arc<FakeMarketRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let btc = spot_entry(&route, "BTC", "USDT", "BTCUSDT");
    let eth = spot_entry(&route, "ETH", "USDT", "ETHUSDT");
    let btc_key = btc.key.clone();
    let eth_key = eth.key.clone();

    let cfg = WatchListConfig {
        lists: vec![
            WatchListGroupConfig {
                id: SmolStr::new_static("l1"),
                name: SmolStr::new_static("Main"),
                entries: vec![btc_key.clone(), eth_key.clone()],
                pinned: vec![eth_key.clone()],
                sort: None,
            },
            WatchListGroupConfig {
                id: SmolStr::new_static("l2"),
                name: SmolStr::new_static("Secondary"),
                entries: vec![eth_key.clone()],
                pinned: Vec::new(),
                sort: None,
            },
        ],
        active_list_id: SmolStr::new_static("l1"),
    };

    let mut harness =
        WidgetTestHarness::for_widget::<WatchListWidget>(cfg, move |_rt, services, _host| {
            let rig = Arc::new(FakeMarketRig::new());
            register_rig(services, &rig);
            *rig_init.lock() = Some(rig);
        });

    assert_contains_text(harness.window(), "Binance is not loaded");

    let rig = rig_slot.lock().clone().expect("rig");
    rig.set_fetch_ok(
        btc_key.clone(),
        make_ticker(
            btc_key.clone(),
            Some(1),
            "60000",
            "65000",
            "1000",
            Some("65000000"),
        ),
    );
    rig.set_fetch_ok(
        eth_key.clone(),
        make_ticker(
            eth_key.clone(),
            Some(1),
            "3000",
            "3200",
            "2000",
            Some("6400000"),
        ),
    );
    rig.load_binance(vec![btc.clone(), eth.clone()]);
    harness.bump_catalog();

    harness.pump_until(Duration::from_secs(3), |h| {
        let t = h.visible_texts();
        t.iter().any(|s| s.contains("65,000")) && t.iter().any(|s| s.contains("3,200"))
    });

    let mut delisted_eth = eth;
    delisted_eth.status = ListingStatus::Expired;
    rig.load_binance(vec![btc, delisted_eth]);
    harness.bump_catalog();

    harness.pump_until(Duration::from_secs(3), |h| {
        !h.visible_texts().iter().any(|s| s.contains("ETH/USDT"))
    });
    let saved = decode_saved_watch_list_config(&harness);
    assert_eq!(saved.lists[0].entries, vec![btc_key]);
    assert!(saved.lists[0].pinned.is_empty());
    assert!(saved.lists[1].entries.is_empty());
    assert_no_visible_text_overlap(harness.window());
}

#[test]
fn multi_tab_lifecycle_shared_single_subscription_and_instant_switch() {
    let rig_slot: Arc<Mutex<Option<Arc<FakeMarketRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let btc = spot_entry(&route, "BTC", "USDT", "BTCUSDT");
    let eth = spot_entry(&route, "ETH", "USDT", "ETHUSDT");
    let btc_key = btc.key.clone();
    let eth_key = eth.key.clone();

    let cfg = WatchListConfig {
        lists: vec![
            WatchListGroupConfig {
                id: SmolStr::new_static("main"),
                name: SmolStr::new_static("Core"),
                entries: vec![btc_key.clone()],
                pinned: Vec::new(),
                sort: None,
            },
            WatchListGroupConfig {
                id: SmolStr::new_static("watch"),
                name: SmolStr::new_static("Watch"),
                entries: vec![btc_key.clone(), eth_key.clone()],
                pinned: Vec::new(),
                sort: None,
            },
        ],
        active_list_id: SmolStr::new_static("main"),
    };

    let btc_s = btc.clone();
    let eth_s = eth.clone();
    let mut harness =
        WidgetTestHarness::for_widget::<WatchListWidget>(cfg, move |_rt, services, _host| {
            let rig = Arc::new(FakeMarketRig::new());
            rig.set_fetch_ok(
                btc_s.key.clone(),
                make_ticker(
                    btc_s.key.clone(),
                    Some(1),
                    "60000",
                    "64000",
                    "500",
                    Some("32000000"),
                ),
            );
            rig.set_fetch_ok(
                eth_s.key.clone(),
                make_ticker(
                    eth_s.key.clone(),
                    Some(1),
                    "3000",
                    "3100",
                    "1200",
                    Some("3720000"),
                ),
            );
            rig.load_binance(vec![btc_s, eth_s]);
            register_rig(services, &rig);
            *rig_init.lock() = Some(rig);
        });

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|s| s.contains("64,000"))
    });
    let rig = rig_slot.lock().clone().expect("rig");
    assert_eq!(rig.subscribe_count(&btc_key), 1);
    assert_eq!(rig.subscribe_count(&eth_key), 1);

    rig.push_ticker(
        &eth_key,
        make_ticker(
            eth_key.clone(),
            Some(5),
            "3000",
            "3450",
            "1500",
            Some("5175000"),
        ),
    );
    harness.pump_frames(4, 16.6);

    let tab1 = harness
        .manager
        .stage()
        .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
        .expect("wl")
        .tab_node(1)
        .expect("tab 1");
    harness.click_node(tab1);
    harness.pump_frames(2, 16.6);
    assert_contains_text(harness.window(), "3,450");
    assert_contains_text(harness.window(), "ETH/USDT");
    assert_eq!(rig.subscribe_count(&btc_key), 1);
    assert_eq!(rig.subscribe_count(&eth_key), 1);

    let new_btn = harness
        .manager
        .stage()
        .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
        .expect("wl")
        .new_list_btn_node();
    harness.click_node(new_btn);
    harness.pump_frames(2, 16.6);
    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
            .expect("wl");
        assert_eq!(wl.list_count(), 3);
        assert_eq!(wl.active_list_index(), 2);
    }

    let tab2 = harness
        .manager
        .stage()
        .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
        .expect("wl")
        .tab_node(2)
        .expect("tab 2");
    let tab2_rect = harness.rect_of(tab2);
    right_click(
        &mut harness,
        tab2_rect.origin.x.value() + tab2_rect.size.width.value() * 0.5,
        tab2_rect.origin.y.value() + tab2_rect.size.height.value() * 0.5,
    );
    harness.click_a11y(accesskit::Role::MenuItem, "Rename list");
    harness.pump_frames(2, 16.6);
    harness.key_tap(KeyCode::KeyA, Modifiers::CTRL);
    harness.type_text("Momentum");
    harness.key_tap(KeyCode::Enter, Modifiers::empty());
    harness.pump_frames(2, 16.6);
    assert_contains_text(harness.window(), "Momentum");

    let tab2_rect = harness.rect_of(tab2);
    right_click(
        &mut harness,
        tab2_rect.origin.x.value() + tab2_rect.size.width.value() * 0.5,
        tab2_rect.origin.y.value() + tab2_rect.size.height.value() * 0.5,
    );
    harness.click_a11y(accesskit::Role::MenuItem, "Delete list");
    harness.pump_frames(2, 16.6);
    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
            .expect("wl");
        assert_eq!(wl.list_count(), 2);
    }
}

#[test]
fn cross_market_smart_headers_and_unloaded_route_handling() {
    let rig_slot: Arc<Mutex<Option<Arc<FakeMarketRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let binance_route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let lb_route = VenueRoute::new_static(VenueId::Longbridge, LONGBRIDGE_US);
    let btc = spot_entry(&binance_route, "BTC", "USDT", "BTCUSDT");
    let aapl = us_entry(&lb_route, "AAPL.US", "Apple Inc.");

    let cfg = WatchListConfig {
        lists: vec![
            WatchListGroupConfig {
                id: SmolStr::new_static("crypto"),
                name: SmolStr::new_static("Crypto"),
                entries: vec![btc.key.clone()],
                pinned: Vec::new(),
                sort: None,
            },
            WatchListGroupConfig {
                id: SmolStr::new_static("us"),
                name: SmolStr::new_static("US"),
                entries: vec![aapl.key.clone()],
                pinned: Vec::new(),
                sort: None,
            },
            WatchListGroupConfig {
                id: SmolStr::new_static("mixed"),
                name: SmolStr::new_static("Mixed"),
                entries: vec![btc.key.clone(), aapl.key.clone()],
                pinned: Vec::new(),
                sort: None,
            },
        ],
        active_list_id: SmolStr::new_static("crypto"),
    };

    let btc_s = btc.clone();
    let aapl_s = aapl.clone();
    let mut harness =
        WidgetTestHarness::for_widget::<WatchListWidget>(cfg, move |_rt, services, _host| {
            let rig = Arc::new(FakeMarketRig::new());
            rig.set_fetch_ok(
                btc_s.key.clone(),
                make_ticker(
                    btc_s.key.clone(),
                    Some(1),
                    "60000",
                    "64000",
                    "500",
                    Some("32000000"),
                ),
            );
            rig.set_fetch_ok(
                aapl_s.key.clone(),
                make_ticker(
                    aapl_s.key.clone(),
                    Some(1),
                    "180.00",
                    "185.50",
                    "12000",
                    Some("2226000"),
                ),
            );
            rig.load_binance(vec![btc_s]);
            register_rig(services, &rig);
            *rig_init.lock() = Some(rig);
        });

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|s| s.contains("64,000"))
    });
    assert_eq!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
            .expect("wl")
            .active_window(),
        ActiveMarketWindow::AllContinuous
    );
    assert_contains_text(harness.window(), "24h Change");

    let tab_mixed = harness
        .manager
        .stage()
        .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
        .expect("wl")
        .tab_node(2)
        .expect("tab mixed");
    harness.click_node(tab_mixed);
    harness.pump_frames(2, 16.6);
    assert_eq!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
            .expect("wl")
            .active_window(),
        ActiveMarketWindow::Mixed
    );
    assert_contains_text(harness.window(), "Longbridge is not loaded");
    assert_not_contains_text(harness.window(), "24h Change");
    assert_contains_text(harness.window(), "Change %");

    let rig = rig_slot.lock().clone().expect("rig");
    rig.load_longbridge(vec![aapl]);
    harness.bump_catalog();
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|s| s.contains("185.50"))
    });
    assert_not_contains_text(harness.window(), "Longbridge is not loaded");

    let tab_us = harness
        .manager
        .stage()
        .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
        .expect("wl")
        .tab_node(1)
        .expect("tab us");
    harness.click_node(tab_us);
    harness.pump_frames(2, 16.6);
    assert_eq!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
            .expect("wl")
            .active_window(),
        ActiveMarketWindow::AllUsSession
    );
    assert_contains_text(harness.window(), "Session Change");
    assert_no_visible_text_overlap(harness.window());
}

#[test]
fn responsive_width_tiers_and_multi_dpr_column_alignment() {
    let binance_route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let btc = spot_entry(&binance_route, "BTC", "USDT", "BTCUSDT");
    let eth = spot_entry(&binance_route, "ETH", "USDT", "ETHUSDT");
    let btc_s = btc.clone();
    let eth_s = eth.clone();

    let mut harness = WidgetTestHarness::for_widget::<WatchListWidget>(
        WatchListConfig::from_entries(vec![btc.key.clone(), eth.key.clone()]),
        move |_rt, services, _host| {
            let rig = Arc::new(FakeMarketRig::new());
            rig.set_fetch_ok(
                btc_s.key.clone(),
                make_ticker_full(
                    btc_s.key.clone(),
                    Some(1),
                    "60000.00",
                    Some("66000.00"),
                    Some("59000.00"),
                    "65123.40",
                    "1250",
                    Some("81404250"),
                    None,
                    None,
                    1_700_000_000_000,
                ),
            );
            rig.set_fetch_ok(
                eth_s.key.clone(),
                make_ticker_full(
                    eth_s.key.clone(),
                    Some(1),
                    "3200.00",
                    Some("3300.00"),
                    Some("3050.00"),
                    "3120.50",
                    "9800",
                    Some("30580900"),
                    None,
                    None,
                    1_700_000_000_000,
                ),
            );
            rig.load_binance(vec![btc_s, eth_s]);
            register_rig(services, &rig);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|s| s.contains("65,123.40"))
    });

    let cases = [
        (360.0_f32, WidthTier::Narrow),
        (520.0_f32, WidthTier::Medium),
        (740.0_f32, WidthTier::Wide),
        (960.0_f32, WidthTier::UltraWide),
    ];

    for dpr in [1.0_f32, 1.25, 1.5, 2.0] {
        for (width, expected_tier) in cases {
            harness.headless.resize_window(
                harness.win,
                LogicalSize::new(px(width), px(520.0)),
                ScaleFactor::new(dpr),
            );
            harness.pump_frames(4, 16.6);
            let wl = harness
                .manager
                .stage()
                .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
                .expect("wl");
            assert_eq!(
                wl.active_width_tier(),
                expected_tier,
                "width={width} dpr={dpr}"
            );

            for col in WatchColumn::ALL {
                let hdr_rect = harness.rect_of(wl.header_col_node(col));
                let cell_rect = harness.rect_of(wl.row_cell_node(0, col).expect("row 0 cell"));
                if expected_tier.shows_column(col) {
                    assert!(
                        hdr_rect.size.width.value() > 1.0 && cell_rect.size.width.value() > 1.0,
                        "expected visible col {col:?} at width={width} dpr={dpr}"
                    );
                    let left_diff = (hdr_rect.origin.x.value() - cell_rect.origin.x.value()).abs();
                    let hdr_right = hdr_rect.origin.x.value() + hdr_rect.size.width.value();
                    let cell_right = cell_rect.origin.x.value() + cell_rect.size.width.value();
                    let right_diff = (hdr_right - cell_right).abs();
                    assert!(
                        left_diff <= 1.0 && right_diff <= 1.0,
                        "col {col:?} misaligned at width={width} dpr={dpr}: hdr={hdr_rect:?} cell={cell_rect:?}"
                    );
                } else {
                    assert!(
                        cell_rect.size.width.value() <= 0.1,
                        "expected hidden col {col:?} at width={width} dpr={dpr}"
                    );
                }
            }
            assert_no_visible_text_overlap(harness.window());
        }
    }
}

#[test]
fn hover_and_high_freq_ticks_never_block_click_publish_follow() {
    let binance_route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let btc = spot_entry(&binance_route, "BTC", "USDT", "BTCUSDT");
    let eth = spot_entry(&binance_route, "ETH", "USDT", "ETHUSDT");
    let btc_key = btc.key.clone();
    let eth_key = eth.key.clone();

    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<WatchListWidget>()
        .expect("register watch_list");
    registry
        .register_widget::<FollowSpyWidget>()
        .expect("register follow spy");

    let watch_pane_id = PaneId::generate();
    let spy_pane_id = PaneId::generate();
    let group_1 = FollowGroup::new(1).expect("follow group 1");
    let encoded_cfg = VersionedWidgetConfig::encode(&WatchListConfig::from_entries(vec![
        btc_key.clone(),
        eth_key.clone(),
    ]))
    .expect("encode watch_list config");
    let spy_cfg = VersionedWidgetConfig::encode(&FollowSpyConfig).expect("encode spy config");

    let ws_id = WorkspaceId::generate();
    let document = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("StressFollow"),
            layout: WorkspaceLayout::Split {
                orientation: SplitOrientation::Horizontal,
                ratio: SplitRatio::new(0.75).expect("split ratio"),
                head: Box::new(WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: watch_pane_id.clone(),
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new_static("kytrix.watch_list"),
                            config: Some(encoded_cfg),
                        },
                        follow_group: Some(group_1),
                    },
                }),
                tail: Box::new(WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: spy_pane_id,
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new_static("kytrix.test_follow_spy"),
                            config: Some(spy_cfg),
                        },
                        follow_group: Some(group_1),
                    },
                }),
            },
        }],
        widget_defaults: Default::default(),
    };

    let spy_shared = Arc::new(FollowSpyShared::new());
    let spy_for_setup = Arc::clone(&spy_shared);
    let rig_slot: Arc<Mutex<Option<Arc<FakeMarketRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let btc_s = btc.clone();
    let eth_s = eth.clone();

    let mut harness = WidgetTestHarness::for_workspace(
        registry,
        document,
        LogicalSize::new(px(1280.0), px(800.0)),
        HeadlessBackend::WgpuAuto,
        move |_rt, services, _host| {
            let rig = Arc::new(FakeMarketRig::new());
            rig.set_fetch_ok(
                btc_s.key.clone(),
                make_ticker(
                    btc_s.key.clone(),
                    Some(1),
                    "60000",
                    "65000",
                    "1000",
                    Some("65000000"),
                ),
            );
            rig.set_fetch_ok(
                eth_s.key.clone(),
                make_ticker(
                    eth_s.key.clone(),
                    Some(1),
                    "3000",
                    "3200",
                    "4000",
                    Some("12800000"),
                ),
            );
            rig.load_binance(vec![btc_s, eth_s]);
            register_rig(services, &rig);
            services.insert(spy_for_setup);
            *rig_init.lock() = Some(rig);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        let t = h.visible_texts();
        t.iter().any(|s| s.contains("65,000")) && t.iter().any(|s| s.contains("3,200"))
    });
    harness.pump_until_idle(60);

    let rig = rig_slot.lock().clone().expect("rig");
    let baseline_nodes = harness.dom_nodes().len();

    let row0_rect = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&watch_pane_id)
            .expect("wl");
        harness.rect_of(wl.row_node(0).expect("row 0"))
    };
    let row1_rect = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&watch_pane_id)
            .expect("wl");
        harness.rect_of(wl.row_node(1).expect("row 1"))
    };

    let click_x = row0_rect.origin.x.value() + 80.0;
    let row0_y = row0_rect.origin.y.value() + row0_rect.size.height.value() * 0.5;
    let row1_y = row1_rect.origin.y.value() + row1_rect.size.height.value() * 0.5;

    let mut seq = 10_i64;
    for round in 0..8 {
        let (target_y, expected_key) = if round % 2 == 0 {
            (row0_y, btc_key.clone())
        } else {
            (row1_y, eth_key.clone())
        };
        let pos = LogicalPoint::new(px(click_x), px(target_y));
        harness.hover(click_x, target_y);
        for _ in 0..3 {
            seq += 1;
            rig.push_ticker(
                &btc_key,
                make_ticker(
                    btc_key.clone(),
                    Some(seq),
                    "60000",
                    &format!("{}", 65000 + (seq % 15)),
                    "1000",
                    Some("65000000"),
                ),
            );
            rig.push_ticker(
                &eth_key,
                make_ticker(
                    eth_key.clone(),
                    Some(seq),
                    "3000",
                    &format!("{}", 3200 + (seq % 9)),
                    "4000",
                    Some("12800000"),
                ),
            );
            harness.pump_frame(16.6);
        }

        harness.headless.inject_input(
            harness.win,
            InputKind::PointerDown {
                position: pos,
                button: PointerButton::Primary,
                modifiers: Modifiers::empty(),
            },
        );
        seq += 1;
        rig.push_ticker(
            &btc_key,
            make_ticker(
                btc_key.clone(),
                Some(seq),
                "60000",
                &format!("{}", 65100 + seq),
                "1050",
                Some("68000000"),
            ),
        );
        harness.pump_frame(16.6);

        harness.headless.inject_input(
            harness.win,
            InputKind::PointerUp {
                position: pos,
                button: PointerButton::Primary,
                modifiers: Modifiers::empty(),
            },
        );
        harness.pump_frames(2, 16.6);

        assert_eq!(
            harness
                .manager
                .stage()
                .follow_hub()
                .current_selection(group_1),
            Some(&InstrumentSelection::new(expected_key.clone())),
            "click failed on round {round}"
        );
        assert_eq!(harness.dom_nodes().len(), baseline_nodes);
    }

    assert_eq!(spy_shared.received_count.load(Ordering::Acquire), 8);
}

#[test]
fn publish_only_follow_contract_and_keyboard_chart_scanning() {
    let binance_route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let btc = spot_entry(&binance_route, "BTC", "USDT", "BTCUSDT");
    let eth = spot_entry(&binance_route, "ETH", "USDT", "ETHUSDT");
    let sol = spot_entry(&binance_route, "SOL", "USDT", "SOLUSDT");
    let btc_key = btc.key.clone();
    let eth_key = eth.key.clone();
    let sol_key = sol.key.clone();

    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<WatchListWidget>()
        .expect("register watch_list");
    registry
        .register_widget::<FollowSpyWidget>()
        .expect("register follow spy");

    let watch_pane_id = PaneId::generate();
    let spy_pane_id = PaneId::generate();
    let group_1 = FollowGroup::new(1).expect("follow group 1");
    let encoded_cfg = VersionedWidgetConfig::encode(&WatchListConfig::from_entries(vec![
        btc_key.clone(),
        eth_key.clone(),
        sol_key.clone(),
    ]))
    .expect("encode watch_list config");
    let spy_cfg = VersionedWidgetConfig::encode(&FollowSpyConfig).expect("encode spy config");

    let ws_id = WorkspaceId::generate();
    let document = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("PublishOnly"),
            layout: WorkspaceLayout::Split {
                orientation: SplitOrientation::Horizontal,
                ratio: SplitRatio::new(0.75).expect("ratio"),
                head: Box::new(WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: watch_pane_id.clone(),
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new_static("kytrix.watch_list"),
                            config: Some(encoded_cfg),
                        },
                        follow_group: Some(group_1),
                    },
                }),
                tail: Box::new(WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: spy_pane_id,
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new_static("kytrix.test_follow_spy"),
                            config: Some(spy_cfg),
                        },
                        follow_group: Some(group_1),
                    },
                }),
            },
        }],
        widget_defaults: Default::default(),
    };

    let spy_shared = Arc::new(FollowSpyShared::new());
    let spy_for_setup = Arc::clone(&spy_shared);
    let btc_s = btc.clone();
    let eth_s = eth.clone();
    let sol_s = sol.clone();

    let mut harness = WidgetTestHarness::for_workspace(
        registry,
        document,
        LogicalSize::new(px(1280.0), px(800.0)),
        HeadlessBackend::WgpuAuto,
        move |_rt, services, _host| {
            let rig = Arc::new(FakeMarketRig::new());
            rig.set_fetch_ok(
                btc_s.key.clone(),
                make_ticker(
                    btc_s.key.clone(),
                    Some(1),
                    "60000",
                    "65000",
                    "1000",
                    Some("65000000"),
                ),
            );
            rig.set_fetch_ok(
                eth_s.key.clone(),
                make_ticker(
                    eth_s.key.clone(),
                    Some(1),
                    "3000",
                    "3200",
                    "4000",
                    Some("12800000"),
                ),
            );
            rig.set_fetch_ok(
                sol_s.key.clone(),
                make_ticker(
                    sol_s.key.clone(),
                    Some(1),
                    "140",
                    "150",
                    "8000",
                    Some("1200000"),
                ),
            );
            rig.load_binance(vec![btc_s, eth_s, sol_s]);
            register_rig(services, &rig);
            services.insert(spy_for_setup);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|s| s.contains("65,000"))
    });

    harness.click_text("BTC/USDT");
    harness.pump_frames(2, 16.6);
    assert_eq!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&watch_pane_id)
            .expect("wl")
            .highlighted_key(),
        Some(btc_key.clone())
    );
    assert_eq!(
        spy_shared.received.lock().last(),
        Some(&InstrumentSelection::new(btc_key.clone()))
    );

    *spy_shared.outbound.lock() = Some(InstrumentSelection::new(sol_key.clone()));
    harness.pump_frames(3, 16.6);
    assert_eq!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&watch_pane_id)
            .expect("wl")
            .highlighted_key(),
        Some(btc_key.clone())
    );

    let direct_outcome = {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("window");
        harness
            .manager
            .stage_mut()
            .with_pane_widget(
                &watch_pane_id,
                window,
                reactive,
                &harness.host,
                |any, ctx| {
                    let widget = any
                        .downcast_mut::<WatchListWidget>()
                        .expect("watch list widget");
                    widget.on_follow_instrument(&InstrumentSelection::new(eth_key.clone()), ctx)
                },
            )
            .expect("with_pane_widget")
    };
    assert_eq!(direct_outcome, FollowOutcome::Ignored);
    assert_eq!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&watch_pane_id)
            .expect("wl")
            .highlighted_key(),
        Some(btc_key)
    );

    harness.key_tap(KeyCode::ArrowDown, Modifiers::empty());
    harness.pump_frames(2, 16.6);
    assert_eq!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&watch_pane_id)
            .expect("wl")
            .highlighted_key(),
        Some(eth_key.clone())
    );
    assert_eq!(
        spy_shared.received.lock().last(),
        Some(&InstrumentSelection::new(eth_key))
    );

    harness.key_tap(KeyCode::ArrowDown, Modifiers::empty());
    harness.pump_frames(2, 16.6);
    assert_eq!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&watch_pane_id)
            .expect("wl")
            .highlighted_key(),
        Some(sol_key.clone())
    );
    assert_eq!(
        spy_shared.received.lock().last(),
        Some(&InstrumentSelection::new(sol_key))
    );
}

#[test]
fn sorting_three_state_hover_freeze_and_500ms_throttle() {
    let rig_slot: Arc<Mutex<Option<Arc<FakeMarketRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let btc = spot_entry(&route, "BTC", "USDT", "BTCUSDT");
    let eth = spot_entry(&route, "ETH", "USDT", "ETHUSDT");
    let sol = spot_entry(&route, "SOL", "USDT", "SOLUSDT");
    let btc_key = btc.key.clone();
    let eth_key = eth.key.clone();
    let sol_key = sol.key.clone();
    let btc_s = btc.clone();
    let eth_s = eth.clone();
    let sol_s = sol.clone();

    let mut harness = WidgetTestHarness::for_widget::<WatchListWidget>(
        WatchListConfig::from_entries(vec![btc_key.clone(), eth_key.clone(), sol_key.clone()]),
        move |_rt, services, _host| {
            let rig = Arc::new(FakeMarketRig::new());
            rig.set_fetch_ok(
                btc_s.key.clone(),
                make_ticker(
                    btc_s.key.clone(),
                    Some(1),
                    "100",
                    "105",
                    "1000",
                    Some("105000"),
                ),
            );
            rig.set_fetch_ok(
                eth_s.key.clone(),
                make_ticker(
                    eth_s.key.clone(),
                    Some(1),
                    "100",
                    "110",
                    "1000",
                    Some("110000"),
                ),
            );
            rig.set_fetch_ok(
                sol_s.key.clone(),
                make_ticker(
                    sol_s.key.clone(),
                    Some(1),
                    "100",
                    "101",
                    "1000",
                    Some("101000"),
                ),
            );
            rig.load_binance(vec![btc_s, eth_s, sol_s]);
            register_rig(services, &rig);
            *rig_init.lock() = Some(rig);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|s| s.contains("+10.00%"))
    });

    let pct_hdr = harness
        .manager
        .stage()
        .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
        .expect("wl")
        .header_col_node(WatchColumn::ChangePercent);

    harness.click_node(pct_hdr);
    harness.pump_frames(2, 16.6);
    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
            .expect("wl");
        assert_eq!(
            wl.active_sort(),
            Some(WatchListSort::new(
                WatchListSortColumn::ChangePercent,
                SortDirection::Desc
            ))
        );
        assert_eq!(
            wl.projected_keys(),
            vec![eth_key.clone(), btc_key.clone(), sol_key.clone()]
        );
    }

    let table_rect = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
            .expect("wl");
        harness.rect_of(wl.table_slot_node())
    };
    harness.hover(
        table_rect.origin.x.value() + 60.0,
        table_rect.origin.y.value() + 12.0,
    );
    harness.pump_frames(2, 16.6);

    let rig = rig_slot.lock().clone().expect("rig");
    rig.push_ticker(
        &sol_key,
        make_ticker(
            sol_key.clone(),
            Some(2),
            "100",
            "125",
            "1500",
            Some("187500"),
        ),
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|s| s.contains("+25.00%"))
    });
    harness.pump_frames(40, 20.0);

    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
            .expect("wl");
        assert_eq!(
            wl.projected_keys(),
            vec![eth_key.clone(), btc_key.clone(), sol_key.clone()]
        );
    }

    harness.hover(5.0, 5.0);
    harness.pump_frames(3, 16.6);
    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
            .expect("wl");
        assert_eq!(
            wl.projected_keys(),
            vec![sol_key.clone(), eth_key.clone(), btc_key.clone()]
        );
    }

    rig.push_ticker(
        &btc_key,
        make_ticker(
            btc_key.clone(),
            Some(3),
            "100",
            "150",
            "1800",
            Some("270000"),
        ),
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|s| s.contains("+50.00%"))
    });
    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
            .expect("wl");
        assert_eq!(
            wl.projected_keys(),
            vec![sol_key.clone(), eth_key.clone(), btc_key.clone()]
        );
    }
    harness.pump_frames(32, 20.0);
    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
            .expect("wl");
        assert_eq!(
            wl.projected_keys(),
            vec![btc_key.clone(), sol_key.clone(), eth_key.clone()]
        );
    }

    harness.click_node(pct_hdr);
    harness.pump_frames(2, 16.6);
    assert_eq!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
            .expect("wl")
            .active_sort(),
        Some(WatchListSort::new(
            WatchListSortColumn::ChangePercent,
            SortDirection::Asc
        ))
    );

    harness.click_node(pct_hdr);
    harness.pump_frames(2, 16.6);
    assert_eq!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
            .expect("wl")
            .active_sort(),
        None
    );
    assert_eq!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
            .expect("wl")
            .projected_keys(),
        vec![btc_key, eth_key, sol_key]
    );
}

#[test]
fn pinning_inline_search_filters_and_drag_reorder() {
    let binance_route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let hl_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
    let btc = spot_entry(&binance_route, "BTC", "USDT", "BTCUSDT");
    let eth = spot_entry(&binance_route, "ETH", "USDT", "ETHUSDT");
    let hype = perp_entry(&hl_route, "HYPE", "USDC", "USDC", "HYPE");
    let btc_key = btc.key.clone();
    let eth_key = eth.key.clone();
    let hype_key = hype.key.clone();
    let btc_s = btc.clone();
    let eth_s = eth.clone();
    let hype_s = hype.clone();

    let mut harness = WidgetTestHarness::for_widget::<WatchListWidget>(
        WatchListConfig::from_entries(vec![btc_key.clone(), eth_key.clone(), hype_key.clone()]),
        move |_rt, services, _host| {
            let rig = Arc::new(FakeMarketRig::new());
            rig.set_fetch_ok(
                btc_s.key.clone(),
                make_ticker(
                    btc_s.key.clone(),
                    Some(1),
                    "100",
                    "110",
                    "1000",
                    Some("110000"),
                ),
            );
            rig.set_fetch_ok(
                eth_s.key.clone(),
                make_ticker(
                    eth_s.key.clone(),
                    Some(1),
                    "100",
                    "95",
                    "1000",
                    Some("95000"),
                ),
            );
            rig.set_fetch_ok(
                hype_s.key.clone(),
                make_ticker(
                    hype_s.key.clone(),
                    Some(1),
                    "100",
                    "102",
                    "1000",
                    Some("102000"),
                ),
            );
            rig.load_binance(vec![btc_s, eth_s]);
            rig.load_hyperliquid(vec![hype_s]);
            register_rig(services, &rig);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts()
            .iter()
            .any(|s| s.contains("HYPE/USDC:USDC"))
    });

    let row2_rect = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
            .expect("wl");
        harness.rect_of(wl.row_node(2).expect("row 2"))
    };
    let row0_rect = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
            .expect("wl");
        harness.rect_of(wl.row_node(0).expect("row 0"))
    };
    harness.hover(
        row2_rect.origin.x.value() + 60.0,
        row2_rect.origin.y.value() + row2_rect.size.height.value() * 0.5,
    );
    harness.pump_frames(2, 16.6);
    let drag_x = row2_rect.origin.x.value() + 8.0;
    let drag_from_y = row2_rect.origin.y.value() + row2_rect.size.height.value() * 0.5;
    let drag_to_y = row0_rect.origin.y.value() + 4.0;
    harness.drag((drag_x, drag_from_y), (drag_x, drag_to_y), 6);
    harness.pump_frames(3, 16.6);
    assert_eq!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
            .expect("wl")
            .projected_keys(),
        vec![hype_key.clone(), btc_key.clone(), eth_key.clone()]
    );

    harness.hover(
        row2_rect.origin.x.value() + 60.0,
        row2_rect.origin.y.value() + row2_rect.size.height.value() * 0.5,
    );
    harness.pump_frames(2, 16.6);
    let pin_screen_x = row2_rect.origin.x.value() + row2_rect.size.width.value() - 37.0;
    let pin_screen_y = row2_rect.origin.y.value() + row2_rect.size.height.value() * 0.5;
    harness.click(pin_screen_x, pin_screen_y);
    harness.pump_frames(2, 16.6);
    assert_eq!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
            .expect("wl")
            .projected_keys()[0],
        eth_key
    );

    let pct_hdr = harness
        .manager
        .stage()
        .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
        .expect("wl")
        .header_col_node(WatchColumn::ChangePercent);
    harness.click_node(pct_hdr);
    harness.pump_frames(2, 16.6);
    assert_eq!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
            .expect("wl")
            .projected_keys(),
        vec![eth_key.clone(), btc_key.clone(), hype_key.clone()]
    );

    let up_btn = harness
        .manager
        .stage()
        .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
        .expect("wl")
        .polarity_btn_node(FilterPolarity::UpOnly);
    harness.click_node(up_btn);
    harness.pump_frames(2, 16.6);
    assert_eq!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
            .expect("wl")
            .projected_keys(),
        vec![btc_key.clone(), hype_key.clone()]
    );

    let all_btn = harness
        .manager
        .stage()
        .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
        .expect("wl")
        .polarity_btn_node(FilterPolarity::All);
    harness.click_node(all_btn);
    harness.pump_frames(2, 16.6);

    let search_node = harness
        .manager
        .stage()
        .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
        .expect("wl")
        .search_text_node();
    harness.click_node(search_node);
    harness.type_text("hype");
    harness.pump_frames(2, 16.6);
    assert_eq!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
            .expect("wl")
            .projected_keys(),
        vec![hype_key.clone()]
    );
    harness.key_tap(KeyCode::Escape, Modifiers::empty());
    harness.pump_frames(2, 16.6);
    assert_eq!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
            .expect("wl")
            .projected_keys()
            .len(),
        3
    );

    let venue_btn = harness
        .manager
        .stage()
        .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
        .expect("wl")
        .venue_filter_btn_node();
    harness.click_node(venue_btn);
    harness.pump_frames(2, 16.6);
    harness.click_a11y(accesskit::Role::MenuItem, "Hyperliquid");
    harness.pump_frames(2, 16.6);
    assert_eq!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
            .expect("wl")
            .projected_keys(),
        vec![hype_key]
    );
}

#[test]
fn pro_telemetry_hover_card_sparkline_range_bar_and_breadth_footer() {
    let rig_slot: Arc<Mutex<Option<Arc<FakeMarketRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let binance_route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let hl_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
    let btc = spot_entry(&binance_route, "BTC", "USDT", "BTCUSDT");
    let hype = perp_entry(&hl_route, "HYPE", "USDC", "USDC", "HYPE");
    let btc_key = btc.key.clone();
    let hype_key = hype.key.clone();
    let btc_s = btc.clone();
    let hype_s = hype.clone();

    let mut harness = WidgetTestHarness::for_widget::<WatchListWidget>(
        WatchListConfig::from_entries(vec![btc_key.clone(), hype_key.clone()]),
        move |_rt, services, _host| {
            let rig = Arc::new(FakeMarketRig::new());
            rig.set_fetch_ok(
                btc_s.key.clone(),
                make_ticker_full(
                    btc_s.key.clone(),
                    Some(1),
                    "60000",
                    Some("66000"),
                    Some("58000"),
                    "64000",
                    "1000",
                    Some("64000000"),
                    Some("64010"),
                    Some("63990"),
                    1_700_000_000_000,
                ),
            );
            rig.set_fetch_ok(
                hype_s.key.clone(),
                make_ticker_full(
                    hype_s.key.clone(),
                    Some(1),
                    "25.00",
                    None,
                    None,
                    "24.00",
                    "50000",
                    Some("1200000"),
                    Some("24.02"),
                    Some("23.98"),
                    1_700_000_000_000,
                ),
            );
            rig.load_binance(vec![btc_s]);
            rig.load_hyperliquid(vec![hype_s]);
            register_rig(services, &rig);
            *rig_init.lock() = Some(rig);
        },
    );

    harness.resize(980.0, 620.0);
    harness.pump_until(Duration::from_secs(3), |h| {
        let t = h.visible_texts();
        t.iter().any(|s| s.contains("64,000")) && t.iter().any(|s| s.contains("24.00"))
    });

    let rig = rig_slot.lock().clone().expect("rig");
    assert_eq!(rig.candle_request_count(), 0);
    for (i, (price, formatted)) in [
        ("64100", "64,100.00"),
        ("64250", "64,250.00"),
        ("64050", "64,050.00"),
        ("64400", "64,400.00"),
    ]
    .iter()
    .enumerate()
    {
        rig.push_ticker(
            &btc_key,
            make_ticker_full(
                btc_key.clone(),
                Some(2 + i as i64),
                "60000",
                Some("66000"),
                Some("58000"),
                price,
                "1050",
                Some("67000000"),
                Some("64410"),
                Some("64390"),
                1_700_000_000_000 + (i as i64 + 1) * 1000,
            ),
        );
        harness.pump_until(Duration::from_secs(2), |h| {
            h.visible_texts().iter().any(|s| s.contains(formatted))
        });
    }
    assert_eq!(rig.candle_request_count(), 0);

    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
            .expect("wl");
        assert_eq!(wl.active_width_tier(), WidthTier::UltraWide);
        assert!(wl.sparkline_len(&btc_key) >= 4);
        let b = wl.breadth();
        assert_eq!(b.up, 1);
        assert_eq!(b.down, 1);
        assert_eq!(b.active_count, 2);
        assert_eq!(b.unique_count, 2);
        assert!(wl.flash_triggers_total() >= 4);
    }

    let row0_rect = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
            .expect("wl");
        harness.rect_of(wl.row_node(0).expect("row 0"))
    };
    harness.hover(
        row0_rect.origin.x.value() + 80.0,
        row0_rect.origin.y.value() + row0_rect.size.height.value() * 0.5,
    );
    harness.pump_frames(3, 16.6);
    assert!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
            .expect("wl")
            .hover_card_visible()
    );
    assert_contains_text(harness.window(), "64,410.00");
    assert_contains_text(harness.window(), "64,390.00");
    assert_contains_text(harness.window(), "13.79%");
    assert_contains_text(harness.window(), "Live");
    assert_not_blank(&harness.readback());
}

#[test]
fn row_context_menu_copy_move_remove_and_stream_resilience() {
    let rig_slot: Arc<Mutex<Option<Arc<FakeMarketRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let btc = spot_entry(&route, "BTC", "USDT", "BTCUSDT");
    let eth = spot_entry(&route, "ETH", "USDT", "ETHUSDT");
    let btc_key = btc.key.clone();
    let eth_key = eth.key.clone();
    let btc_s = btc.clone();
    let eth_s = eth.clone();

    let cfg = WatchListConfig {
        lists: vec![
            WatchListGroupConfig {
                id: SmolStr::new_static("main"),
                name: SmolStr::new_static("Main"),
                entries: vec![btc_key.clone(), eth_key.clone()],
                pinned: Vec::new(),
                sort: None,
            },
            WatchListGroupConfig {
                id: SmolStr::new_static("archive"),
                name: SmolStr::new_static("Archive"),
                entries: Vec::new(),
                pinned: Vec::new(),
                sort: None,
            },
        ],
        active_list_id: SmolStr::new_static("main"),
    };

    let mut harness =
        WidgetTestHarness::for_widget::<WatchListWidget>(cfg, move |_rt, services, _host| {
            let rig = Arc::new(FakeMarketRig::new());
            rig.set_fetch_err(btc_s.key.clone(), MarketError::ServiceClosed);
            rig.set_subscribe_prefill(
                btc_s.key.clone(),
                make_ticker(
                    btc_s.key.clone(),
                    Some(50),
                    "60000",
                    "68000",
                    "900",
                    Some("61200000"),
                ),
            );
            rig.set_fetch_ok(
                eth_s.key.clone(),
                make_ticker(
                    eth_s.key.clone(),
                    Some(1),
                    "3000",
                    "3200",
                    "5000",
                    Some("16000000"),
                ),
            );
            rig.load_binance(vec![btc_s, eth_s]);
            register_rig(services, &rig);
            *rig_init.lock() = Some(rig);
        });

    harness.pump_until(Duration::from_secs(3), |h| {
        let t = h.visible_texts();
        t.iter().any(|s| s.contains("68,000")) && t.iter().any(|s| s.contains("3,200"))
    });

    let rig = rig_slot.lock().clone().expect("rig");
    let fetches_before_gap = rig.fetch_count(&btc_key);
    rig.set_fetch_ok(
        btc_key.clone(),
        make_ticker(
            btc_key.clone(),
            Some(60),
            "60000",
            "69500",
            "950",
            Some("66025000"),
        ),
    );
    rig.push_gap(&btc_key);
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|s| s.contains("69,500"))
    });
    assert!(rig.fetch_count(&btc_key) > fetches_before_gap);

    rig.push_status(&eth_key, StreamState::Reconnecting { attempt: 2 });
    harness.pump_frames(3, 16.6);
    let row1_rect = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
            .expect("wl");
        harness.rect_of(wl.row_node(1).expect("row 1"))
    };
    harness.hover(
        row1_rect.origin.x.value() + 80.0,
        row1_rect.origin.y.value() + row1_rect.size.height.value() * 0.5,
    );
    harness.pump_frames(2, 16.6);
    assert_contains_text(harness.window(), "Reconnecting #2");

    let sub_before = rig.subscribe_count(&eth_key);
    rig.close_stream(&eth_key, StreamCloseReason::ServiceClosed);
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|s| s.contains("Retry (1)"))
    });
    assert_contains_text(harness.window(), "3,200");

    rig.clear_subscribe_err(&eth_key);
    rig.set_fetch_ok(
        eth_key.clone(),
        make_ticker(
            eth_key.clone(),
            Some(5),
            "3000",
            "3450",
            "5200",
            Some("17940000"),
        ),
    );
    let retry_all_btn = harness
        .manager
        .stage()
        .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
        .expect("wl")
        .retry_all_btn_node();
    harness.click_node(retry_all_btn);
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|s| s.contains("3,450"))
    });
    assert!(rig.subscribe_count(&eth_key) > sub_before);

    let row0_rect = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
            .expect("wl");
        harness.rect_of(wl.row_node(0).expect("row 0"))
    };
    right_click(
        &mut harness,
        row0_rect.origin.x.value() + 80.0,
        row0_rect.origin.y.value() + row0_rect.size.height.value() * 0.5,
    );
    harness.click_a11y(accesskit::Role::MenuItem, "Copy symbol");
    harness.pump_frames(2, 16.6);
    assert_eq!(
        harness.spy.clipboard().last().map(|s| s.as_str()),
        Some("BTC/USDT")
    );

    right_click(
        &mut harness,
        row0_rect.origin.x.value() + 80.0,
        row0_rect.origin.y.value() + row0_rect.size.height.value() * 0.5,
    );
    harness.click_a11y(accesskit::Role::MenuItem, "Move to · Archive");
    harness.pump_frames(2, 16.6);
    assert_not_contains_text(harness.window(), "BTC/USDT");

    let tab1 = harness
        .manager
        .stage()
        .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
        .expect("wl")
        .tab_node(1)
        .expect("tab 1");
    harness.click_node(tab1);
    harness.pump_frames(2, 16.6);
    assert_contains_text(harness.window(), "BTC/USDT");

    let row0_rect = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
            .expect("wl");
        harness.rect_of(wl.row_node(0).expect("row 0"))
    };
    right_click(
        &mut harness,
        row0_rect.origin.x.value() + 80.0,
        row0_rect.origin.y.value() + row0_rect.size.height.value() * 0.5,
    );
    harness.click_a11y(accesskit::Role::MenuItem, "Remove from all lists");
    harness.pump_frames(2, 16.6);
    assert_not_contains_text(harness.window(), "BTC/USDT");
}

#[test]
fn capacity_limit_at_100_entries_virtual_scroll_and_duplicate_guard() {
    let binance_route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let all_entries: Vec<ListingInfo> = (0..=MAX_WATCH_LIST_ENTRIES)
        .map(|i| {
            let sym = format!("T{i}USDT");
            spot_entry(&binance_route, &format!("T{i}"), "USDT", &sym)
        })
        .collect();
    let initial_keys: Vec<ListingKey> = all_entries[..MAX_WATCH_LIST_ENTRIES]
        .iter()
        .map(|e| e.key.clone())
        .collect();
    let dup_key = initial_keys[0].clone();
    let extra_key = all_entries[MAX_WATCH_LIST_ENTRIES].key.clone();

    let entries_setup = all_entries.clone();
    let mut harness = WidgetTestHarness::for_widget::<WatchListWidget>(
        WatchListConfig::from_entries(initial_keys),
        move |_rt, services, _host| {
            let rig = Arc::new(FakeMarketRig::new());
            for (idx, entry) in entries_setup.iter().enumerate() {
                let price = format!("{}", 100 + idx);
                rig.set_fetch_ok(
                    entry.key.clone(),
                    make_ticker(
                        entry.key.clone(),
                        Some(1),
                        "100",
                        &price,
                        "50",
                        Some("5000"),
                    ),
                );
            }
            rig.load_binance(entries_setup);
            register_rig(services, &rig);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("T0/USDT"))
    });
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Grid,
        "Followed instruments",
    );

    harness.wheel_px(640.0, 400.0, 0.0, 600.0, Modifiers::empty());
    harness.pump_frames(3, 16.6);
    assert!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
            .expect("wl")
            .scroll_row_offset()
            > 0
    );
    assert_not_contains_text(harness.window(), "T0/USDT");

    harness.wheel_px(640.0, 400.0, 0.0, -600.0, Modifiers::empty());
    harness.pump_frames(3, 16.6);
    assert_eq!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
            .expect("wl")
            .scroll_row_offset(),
        0
    );

    harness
        .spy
        .queue_picker_selection(InstrumentSelection::new(dup_key));
    harness.click_a11y(accesskit::Role::Button, "Add instrument");
    assert_contains_text(
        harness.window(),
        "The instrument is already in the watch list",
    );

    harness
        .spy
        .queue_picker_selection(InstrumentSelection::new(extra_key));
    harness.click_a11y(accesskit::Role::Button, "Add instrument");
    assert_contains_text(
        harness.window(),
        "The watch list already follows 100 instruments",
    );

    let dismiss = harness
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::Button)
                && n.a11y_label.as_deref() == Some("Close")
        })
        .expect("dismiss close button");
    harness.click(
        dismiss.x + dismiss.width * 0.5,
        dismiss.y + dismiss.height * 0.5,
    );
    assert_not_contains_text(
        harness.window(),
        "The watch list already follows 100 instruments",
    );
}

#[test]
fn workspace_switch_warm_cache_locale_timezone_reduce_motion_and_a11y_gates() {
    let binance_route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let lb_route = VenueRoute::new_static(VenueId::Longbridge, LONGBRIDGE_US);
    let btc = spot_entry(&binance_route, "BTC", "USDT", "BTCUSDT");
    let aapl = us_entry(&lb_route, "AAPL.US", "Apple Inc.");
    let btc_key = btc.key.clone();
    let aapl_key = aapl.key.clone();

    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<WatchListWidget>()
        .expect("register watch_list");

    let ws_a = WorkspaceId::generate();
    let ws_b = WorkspaceId::generate();
    let pane_a = PaneId::generate();
    let encoded_cfg = VersionedWidgetConfig::encode(&WatchListConfig::from_entries(vec![
        btc_key.clone(),
        aapl_key.clone(),
    ]))
    .expect("encode config");

    let document = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_a.clone()),
        entries: vec![
            WorkspaceEntry {
                id: ws_a.clone(),
                name: SmolStr::new_static("Markets"),
                layout: WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: pane_a.clone(),
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new_static("kytrix.watch_list"),
                            config: Some(encoded_cfg),
                        },
                        follow_group: None,
                    },
                },
            },
            WorkspaceEntry {
                id: ws_b.clone(),
                name: SmolStr::new_static("Blank"),
                layout: WorkspaceLayout::single_empty_pane(),
            },
        ],
        widget_defaults: Default::default(),
    };

    let rig_slot: Arc<Mutex<Option<Arc<FakeMarketRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let btc_s = btc.clone();
    let aapl_s = aapl.clone();

    let mut harness = WidgetTestHarness::for_workspace(
        registry,
        document,
        LogicalSize::new(px(1280.0), px(800.0)),
        HeadlessBackend::WgpuAuto,
        move |_rt, services, _host| {
            let rig = Arc::new(FakeMarketRig::new());
            rig.set_fetch_ok(
                btc_s.key.clone(),
                make_ticker(
                    btc_s.key.clone(),
                    Some(1),
                    "60000",
                    "65000",
                    "1200",
                    Some("78000000"),
                ),
            );
            rig.set_fetch_ok(
                aapl_s.key.clone(),
                make_ticker(
                    aapl_s.key.clone(),
                    Some(1),
                    "180.00",
                    "185.50",
                    "9500",
                    Some("1762250"),
                ),
            );
            rig.load_binance(vec![btc_s]);
            rig.load_longbridge(vec![aapl_s]);
            register_rig(services, &rig);
            *rig_init.lock() = Some(rig);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        let texts = h.visible_texts();
        texts.iter().any(|t| t.contains("65,000")) && texts.iter().any(|t| t.contains("185.50"))
    });

    let rig = rig_slot.lock().clone().expect("rig");
    rig.push_ticker(
        &btc_key,
        make_ticker(
            btc_key.clone(),
            Some(2),
            "60000",
            "65500",
            "1250",
            Some("81875000"),
        ),
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("65,500"))
    });

    {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("window");
        assert!(harness.manager.switch_workspace(
            &ws_b,
            window,
            reactive,
            &harness.registry,
            &harness.host,
        ));
    }
    harness.pump_frame(16.6);
    assert_not_contains_text(harness.window(), "65,500");

    rig.set_fetch_err(btc_key.clone(), MarketError::ServiceClosed);
    rig.set_fetch_err(aapl_key.clone(), MarketError::ServiceClosed);

    {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("window");
        assert!(harness.manager.switch_workspace(
            &ws_a,
            window,
            reactive,
            &harness.registry,
            &harness.host,
        ));
    }
    harness.pump_frame(16.6);

    assert_contains_text(harness.window(), "65,500");
    assert_contains_text(harness.window(), "185.50");
    assert!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&pane_a)
            .expect("wl")
            .sparkline_len(&btc_key)
            >= 2
    );

    rig.set_fetch_ok(
        btc_key.clone(),
        make_ticker(
            btc_key.clone(),
            Some(3),
            "60000",
            "65500",
            "1250",
            Some("81875000"),
        ),
    );
    rig.set_fetch_ok(
        aapl_key.clone(),
        make_ticker(
            aapl_key,
            Some(3),
            "180.00",
            "185.50",
            "9500",
            Some("1762250"),
        ),
    );
    harness.pump_until_idle(120);

    harness.set_language(Locale::ZhCn);
    assert_contains_text(harness.window(), "涨跌幅");
    assert_contains_text(harness.window(), "走势");
    harness.set_language(Locale::En);

    harness.set_time_zone(UtcOffset::from_hms(8, 0, 0).expect("utc+8"));
    harness.set_reduce_motion(true);
    rig.push_ticker(
        &btc_key,
        make_ticker(
            btc_key.clone(),
            Some(4),
            "60000",
            "66200",
            "1300",
            Some("86060000"),
        ),
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("66,200"))
    });
    assert!(harness.pump_until_idle(15).idle);

    harness.run_standard_ui_gates();

    let pane_node = harness
        .manager
        .stage()
        .pane_container(&pane_a)
        .expect("pane container");
    let pane_rect = harness.rect_of(pane_node);
    let before = harness.readback();
    assert_region_non_uniform(&before, pane_rect);

    harness.click_text("BTC/USDT");
    harness.pump_frames(2, 16.6);
    let after = harness.readback();
    assert_region_changed(&before, &after, pane_rect, 0.0005);

    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Add instrument");
    assert!(find_node_by_a11y(harness.window(), accesskit::Role::Row, "row 0").is_some());
    assert!(find_node_by_text(harness.window(), "BTC/USDT").is_some());
    assert!(harness.pump_until_idle(120).idle);
}

#[test]
fn hover_card_12_single_line_rows_no_overflow_and_left_anchored_range() {
    let rig = Arc::new(FakeMarketRig::new());
    let mut perp = perp_entry(&rig.binance_perp, "BTC", "USDT", "USDT", "BTCUSDT");
    perp.quantity_kind = QuantityKind::Contracts;
    let mut micro_spot = spot_entry(&rig.binance_spot, "SHIB", "USDT", "SHIBUSDT");
    micro_spot.price_tick = dec("0.00000001");
    let perp_key = perp.key.clone();
    let micro_key = micro_spot.key.clone();

    rig.load_binance(vec![perp, micro_spot]);
    rig.set_fetch_ok(
        perp_key.clone(),
        make_ticker_full(
            perp_key.clone(),
            Some(1),
            "48444.0",
            Some("49000.0"),
            Some("47000.0"),
            "47400.0",
            "9840000",
            Some("4650000000"),
            Some("47405.5"),
            Some("47401.2"),
            1_700_000_123_000,
        ),
    );
    rig.set_fetch_ok(
        micro_key.clone(),
        make_ticker_full(
            micro_key.clone(),
            Some(1),
            "0.00001200",
            Some("0.00001350"),
            Some("0.00001150"),
            "0.00001285",
            "520000000",
            Some("6682000"),
            None,
            None,
            1_700_000_123_000,
        ),
    );

    let cfg = WatchListConfig::from_entries(vec![perp_key, micro_key]);
    let rig_setup = Arc::clone(&rig);
    let mut harness =
        WidgetTestHarness::for_widget::<WatchListWidget>(cfg, move |_, services, _| {
            register_rig(services, &rig_setup);
        });
    harness.headless.resize_window(
        harness.win,
        LogicalSize::new(px(960.0), px(520.0)),
        ScaleFactor::ONE,
    );
    harness.pump_frames(2, 16.6);
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("47,400"))
    });
    harness.pump_until_idle(80);

    let (vol0_node, not0_node) = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
            .expect("wl");
        (
            wl.row_volume_node(0).expect("row 0 vol"),
            wl.row_notional_node(0).expect("row 0 notional"),
        )
    };
    let vol0_text = harness
        .window()
        .text_content(vol0_node)
        .expect("vol text")
        .text
        .clone();
    let not0_text = harness
        .window()
        .text_content(not0_node)
        .expect("notional text")
        .text
        .clone();
    assert_eq!(vol0_text.as_str(), "9.84M");
    assert_eq!(not0_text.as_str(), "4.65B");
    for forbidden in ["Contracts", "合约", "USDT", "BTC"] {
        assert!(!vol0_text.contains(forbidden));
        assert!(!not0_text.contains(forbidden));
    }

    for locale in [Locale::ZhCn, Locale::En] {
        harness.set_language(locale);
        for dpr in [1.0_f32, 1.25, 1.5, 2.0] {
            harness.headless.resize_window(
                harness.win,
                LogicalSize::new(px(960.0), px(520.0)),
                ScaleFactor::new(dpr),
            );
            harness.pump_frames(3, 16.6);
            let row0_rect = {
                let wl = harness
                    .manager
                    .stage()
                    .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
                    .expect("wl");
                harness.rect_of(wl.row_node(0).expect("row 0"))
            };
            harness.hover(
                row0_rect.origin.x.value() + 120.0,
                row0_rect.origin.y.value() + row0_rect.size.height.value() * 0.5,
            );
            harness.pump_frames(3, 16.6);

            let (card_node, label_nodes, value_nodes, range_fill) = {
                let wl = harness
                    .manager
                    .stage()
                    .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
                    .expect("wl");
                assert!(wl.hover_card_visible(), "locale={locale:?} dpr={dpr}");
                (
                    wl.hover_card_node(),
                    *wl.hover_card_label_nodes(),
                    *wl.hover_card_value_nodes(),
                    wl.hover_card_range_fill_node(),
                )
            };

            let card_rect = harness.rect_of(card_node);
            let card_top = card_rect.origin.y.value();
            let card_bottom = card_top + card_rect.size.height.value();
            let mut prev_y = -1.0_f32;
            for (idx, lbl_node) in label_nodes.iter().enumerate() {
                let r = harness.rect_of(*lbl_node);
                assert!(
                    r.origin.y.value() > prev_y,
                    "label {idx} not strictly below previous row at locale={locale:?} dpr={dpr}"
                );
                assert!(
                    r.origin.y.value() >= card_top + 1.0
                        && r.origin.y.value() + r.size.height.value() <= card_bottom - 1.0,
                    "label {idx} overflowed card at locale={locale:?} dpr={dpr}: row={r:?} card={card_rect:?}"
                );
                prev_y = r.origin.y.value();
            }
            for (idx, val_node) in value_nodes.iter().enumerate() {
                let r = harness.rect_of(*val_node);
                assert!(
                    r.origin.y.value() >= card_top + 1.0
                        && r.origin.y.value() + r.size.height.value() <= card_bottom - 1.0,
                    "value {idx} overflowed card at locale={locale:?} dpr={dpr}: row={r:?} card={card_rect:?}"
                );
            }

            let win = harness.window();
            let expected_labels = match locale {
                Locale::ZhCn => ("最高价", "最低价", "标记价", "指数价"),
                Locale::En => ("High", "Low", "Mark Price", "Index Price"),
            };
            assert_eq!(
                win.text_content(label_nodes[2]).unwrap().text.as_str(),
                expected_labels.0
            );
            assert_eq!(
                win.text_content(label_nodes[3]).unwrap().text.as_str(),
                expected_labels.1
            );
            assert_eq!(
                win.text_content(label_nodes[8]).unwrap().text.as_str(),
                expected_labels.2
            );
            assert_eq!(
                win.text_content(label_nodes[9]).unwrap().text.as_str(),
                expected_labels.3
            );

            assert_eq!(
                win.text_content(value_nodes[2]).unwrap().text.as_str(),
                "49,000.00"
            );
            assert_eq!(
                win.text_content(value_nodes[3]).unwrap().text.as_str(),
                "47,000.00"
            );
            assert_eq!(
                win.text_content(value_nodes[7]).unwrap().text.as_str(),
                "47,405.50"
            );
            assert_eq!(
                win.text_content(value_nodes[8]).unwrap().text.as_str(),
                "47,401.20"
            );

            let card_vol = win.text_content(value_nodes[5]).unwrap().text.as_str();
            let card_not = win.text_content(value_nodes[6]).unwrap().text.as_str();
            match locale {
                Locale::ZhCn => assert_eq!(card_vol, "9.84M 合约"),
                Locale::En => assert_eq!(card_vol, "9.84M Contracts"),
            }
            assert_eq!(card_not, "4.65B USDT");

            let fill_motion = win.node_motion(range_fill);
            let expected_fill_w = RANGE_TRACK_WIDTH_PX * 0.2;
            let expected_tx = expected_fill_w - RANGE_TRACK_WIDTH_PX;
            assert!((fill_motion.scale.x - 1.0).abs() <= 1e-4);
            assert!((fill_motion.opacity.unwrap_or(0.0) - 1.0).abs() <= 1e-4);
            assert!(
                (fill_motion.translate.x - expected_tx).abs() <= 0.5,
                "expected left-anchored fill tx={expected_tx}, got {}",
                fill_motion.translate.x
            );
        }
    }

    let row1_rect = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
            .expect("wl");
        harness.rect_of(wl.row_node(1).expect("row 1"))
    };
    harness.hover(
        row1_rect.origin.x.value() + 120.0,
        row1_rect.origin.y.value() + row1_rect.size.height.value() * 0.5,
    );
    harness.pump_frames(3, 16.6);
    let value_nodes = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
            .expect("wl");
        *wl.hover_card_value_nodes()
    };
    assert_eq!(
        harness
            .window()
            .text_content(value_nodes[2])
            .unwrap()
            .text
            .as_str(),
        "0.00001350"
    );
    assert_eq!(
        harness
            .window()
            .text_content(value_nodes[3])
            .unwrap()
            .text
            .as_str(),
        "0.00001150"
    );
    assert_eq!(
        harness
            .window()
            .text_content(value_nodes[7])
            .unwrap()
            .text
            .as_str(),
        "--"
    );
    assert_eq!(
        harness
            .window()
            .text_content(value_nodes[8])
            .unwrap()
            .text
            .as_str(),
        "--"
    );
    assert_not_blank(&harness.readback());
    assert_no_visible_text_overlap(harness.window());
}

#[test]
fn pane_resize_and_origin_shift_realigns_all_row_overlays_immediately() {
    let rig = Arc::new(FakeMarketRig::new());
    let btc = spot_entry(&rig.binance_spot, "BTC", "USDT", "BTCUSDT");
    let eth = spot_entry(&rig.binance_spot, "ETH", "USDT", "ETHUSDT");
    let btc_key = btc.key.clone();
    let eth_key = eth.key.clone();

    rig.load_binance(vec![btc, eth]);
    rig.set_fetch_ok(
        btc_key.clone(),
        make_ticker(
            btc_key.clone(),
            Some(1),
            "48000",
            "47300",
            "1200",
            Some("56760000"),
        ),
    );
    rig.set_fetch_ok(
        eth_key.clone(),
        make_ticker(
            eth_key.clone(),
            Some(1),
            "1500",
            "1475",
            "9800",
            Some("14455000"),
        ),
    );

    let spy_shared = Arc::new(FollowSpyShared::new());
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<WatchListWidget>()
        .expect("register watch_list");
    registry
        .register_widget::<FollowSpyWidget>()
        .expect("register spy");

    let left_pane_id = PaneId::generate();
    let watch_pane_id = PaneId::generate();
    let watch_cfg = WatchListConfig::from_entries(vec![btc_key.clone(), eth_key.clone()]);
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(WorkspaceId::new("resize-test")),
        entries: vec![WorkspaceEntry {
            id: WorkspaceId::new("resize-test"),
            name: SmolStr::new_static("ResizeSplit"),
            layout: WorkspaceLayout::Split {
                orientation: SplitOrientation::Horizontal,
                ratio: SplitRatio::new(0.32).expect("split ratio"),
                head: Box::new(WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: left_pane_id,
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new(FollowSpyWidget::DESCRIPTOR.id.as_str()),
                            config: Some(
                                VersionedWidgetConfig::encode(&FollowSpyConfig).expect("spy cfg"),
                            ),
                        },
                        follow_group: None,
                    },
                }),
                tail: Box::new(WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: watch_pane_id.clone(),
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new(WatchListWidget::DESCRIPTOR.id.as_str()),
                            config: Some(
                                VersionedWidgetConfig::encode(&watch_cfg).expect("wl cfg"),
                            ),
                        },
                        follow_group: None,
                    },
                }),
            },
        }],
        widget_defaults: Default::default(),
    };

    let rig_setup = Arc::clone(&rig);
    let spy_setup = Arc::clone(&spy_shared);
    let mut harness = WidgetTestHarness::for_workspace(
        registry,
        doc,
        LogicalSize::new(px(1280.0), px(640.0)),
        HeadlessBackend::WgpuAuto,
        move |_, services, _| {
            services.insert::<dyn CatalogReader>(Arc::clone(&rig_setup) as Arc<dyn CatalogReader>);
            services
                .insert::<dyn MarketDataSource>(Arc::clone(&rig_setup) as Arc<dyn MarketDataSource>);
            services.insert::<FollowSpyShared>(Arc::clone(&spy_setup));
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("BTC/USDT"))
    });
    harness.pump_until_idle(80);

    let initial_slot = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&watch_pane_id)
            .expect("wl");
        assert_eq!(wl.active_width_tier(), WidthTier::UltraWide);
        harness.rect_of(wl.table_slot_node())
    };
    assert!(initial_slot.origin.x.value() > 300.0);

    harness.click(
        initial_slot.origin.x.value() + 120.0,
        initial_slot.origin.y.value() + 14.0,
    );
    harness.hover(
        initial_slot.origin.x.value() + 120.0,
        initial_slot.origin.y.value() + 14.0,
    );
    rig.push_ticker(
        &eth_key,
        make_ticker(
            eth_key.clone(),
            Some(2),
            "1500",
            "1460",
            "10500",
            Some("15330000"),
        ),
    );
    harness.pump_frames(2, 16.6);

    let assert_overlays_aligned = |h: &WidgetTestHarness, phase: &str| {
        let wl = h
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&watch_pane_id)
            .expect("wl");
        let slot = h.rect_of(wl.table_slot_node());
        for (name, node) in [
            ("selected_veil", wl.selected_veil_node()),
            ("hover_veil", wl.hover_veil_node()),
            ("hover_edge", wl.hover_edge_node()),
            ("flash_bar_0", wl.row_flash_node(0).expect("flash 0")),
            ("flash_bar_1", wl.row_flash_node(1).expect("flash 1")),
        ] {
            let r = h.rect_of(node);
            assert!(
                (r.origin.x.value() - slot.origin.x.value()).abs() <= 0.5
                    && (r.size.width.value() - slot.size.width.value()).abs() <= 0.5,
                "{phase}: {name} misaligned rect={r:?} vs slot={slot:?}"
            );
        }
        let accent = h.rect_of(wl.selected_accent_node());
        assert!(
            (accent.origin.x.value() - slot.origin.x.value()).abs() <= 0.5,
            "{phase}: selected_accent misaligned rect={accent:?} vs slot={slot:?}"
        );
        let cluster = h.rect_of(wl.hover_action_cluster_node());
        let expected_right = slot.origin.x.value() + slot.size.width.value() - 4.0;
        let actual_right = cluster.origin.x.value() + cluster.size.width.value();
        assert!(
            (actual_right - expected_right).abs() <= 0.5,
            "{phase}: hover_actions right edge misaligned actual={actual_right} expected={expected_right}"
        );
    };

    assert_overlays_aligned(&harness, "initial-split");

    harness.headless.resize_window(
        harness.win,
        LogicalSize::new(px(1440.0), px(640.0)),
        ScaleFactor::ONE,
    );
    harness.pump_frame(16.6);
    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&watch_pane_id)
            .expect("wl");
        assert_eq!(wl.active_width_tier(), WidthTier::UltraWide);
    }
    assert_overlays_aligned(&harness, "same-tier-horizontal-resize-single-frame");

    {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("window");
        assert!(harness.manager.stage_mut().toggle_maximize(
            &watch_pane_id,
            window,
            reactive,
            &harness.host,
        ));
    }
    harness.pump_frame(16.6);
    let max_slot = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&watch_pane_id)
            .expect("wl");
        harness.rect_of(wl.table_slot_node())
    };
    assert!(max_slot.origin.x.value() < 40.0);
    assert!(max_slot.size.width.value() > initial_slot.size.width.value() + 200.0);
    assert_overlays_aligned(&harness, "maximized-single-frame");

    harness.hover(
        max_slot.origin.x.value() + 80.0,
        max_slot.origin.y.value() + 14.0,
    );
    harness.pump_frames(2, 16.6);
    assert!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&watch_pane_id)
            .expect("wl")
            .hover_card_visible()
    );

    {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("window");
        assert!(harness.manager.stage_mut().toggle_maximize(
            &watch_pane_id,
            window,
            reactive,
            &harness.host,
        ));
    }
    harness.pump_frames(3, 16.6);
    assert_overlays_aligned(&harness, "restored-split");
    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&watch_pane_id)
            .expect("wl");
        assert!(!wl.hover_card_visible());
        let hover_op = harness
            .window()
            .node_motion(wl.hover_veil_node())
            .opacity
            .unwrap_or(0.0);
        assert!(hover_op <= 0.01);
    }
}

#[test]
fn pinned_entry_uses_pin_slash_in_hover_and_context_menu_and_no_kind_badges() {
    let rig = Arc::new(FakeMarketRig::new());
    let btc = spot_entry(&rig.binance_spot, "BTC", "USDT", "BTCUSDT");
    let eth_perp = perp_entry(&rig.binance_perp, "ETH", "USDT", "USDT", "ETHUSDT");
    let aapl = us_entry(&rig.longbridge_us, "AAPL.US", "Apple Inc.");
    let btc_key = btc.key.clone();
    let eth_key = eth_perp.key.clone();
    let aapl_key = aapl.key.clone();

    rig.load_binance(vec![btc, eth_perp]);
    rig.load_longbridge(vec![aapl]);
    rig.set_fetch_ok(
        btc_key.clone(),
        make_ticker(
            btc_key.clone(),
            Some(1),
            "60000",
            "61000",
            "100",
            Some("6100000"),
        ),
    );
    rig.set_fetch_ok(
        eth_key.clone(),
        make_ticker(
            eth_key.clone(),
            Some(1),
            "3000",
            "3100",
            "500",
            Some("1550000"),
        ),
    );
    rig.set_fetch_ok(
        aapl_key.clone(),
        make_ticker(
            aapl_key.clone(),
            Some(1),
            "180",
            "185",
            "900",
            Some("166500"),
        ),
    );

    let cfg = WatchListConfig::from_entries(vec![btc_key, eth_key, aapl_key]);
    let rig_setup = Arc::clone(&rig);
    let mut harness =
        WidgetTestHarness::for_widget::<WatchListWidget>(cfg, move |_, services, _| {
            register_rig(services, &rig_setup);
        });
    harness.headless.resize_window(
        harness.win,
        LogicalSize::new(px(1000.0), px(520.0)),
        ScaleFactor::ONE,
    );
    harness.pump_frames(2, 16.6);
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("BTC/USDT"))
    });
    harness.pump_until_idle(80);

    for text in harness.visible_texts() {
        assert_ne!(text.as_str(), "SPOT");
        assert_ne!(text.as_str(), "PERP");
        assert_ne!(text.as_str(), "US");
        assert_ne!(text.as_str(), "OUT");
    }

    let (row0_rect, pin_btn, pin_icon) = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
            .expect("wl");
        (
            harness.rect_of(wl.row_node(0).expect("row 0")),
            wl.hover_pin_btn_node(),
            wl.hover_pin_icon_node(),
        )
    };
    let row0_cx = row0_rect.origin.x.value() + 120.0;
    let row0_cy = row0_rect.origin.y.value() + row0_rect.size.height.value() * 0.5;
    harness.hover(row0_cx, row0_cy);
    harness.pump_frames(2, 16.6);

    let theme = harness.host.current_theme(harness.headless.reactive());
    let unpinned_img = harness
        .window()
        .image_content(pin_icon)
        .expect("unpinned hover icon");
    assert_eq!(unpinned_img.resource_id, IconName::Pin.resource_id());
    assert_eq!(unpinned_img.tint, theme.palette.text_secondary);

    right_click(&mut harness, row0_cx, row0_cy);
    let pin_item = find_node_by_a11y(harness.window(), accesskit::Role::MenuItem, "Pin")
        .expect("pin menu item");
    let pin_item_icon = harness
        .window()
        .children(pin_item.id)
        .into_iter()
        .find_map(|c| harness.window().image_content(c).map(|img| img.resource_id))
        .expect("pin menu icon");
    assert_eq!(pin_item_icon, IconName::Pin.resource_id());
    harness.key_tap(KeyCode::Escape, Modifiers::empty());
    harness.pump_frames(2, 16.6);

    harness.hover(row0_cx, row0_cy);
    harness.pump_frames(2, 16.6);
    harness.click_node(pin_btn);
    harness.pump_frames(3, 16.6);
    harness.hover(row0_cx, row0_cy);
    harness.pump_frames(2, 16.6);

    let pinned_img = harness
        .window()
        .image_content(pin_icon)
        .expect("pinned hover icon");
    assert_eq!(pinned_img.resource_id, IconName::PinSlash.resource_id());
    assert_eq!(pinned_img.tint, theme.palette.accent);

    right_click(&mut harness, row0_cx, row0_cy);
    let unpin_item = find_node_by_a11y(harness.window(), accesskit::Role::MenuItem, "Unpin")
        .expect("unpin menu item");
    let unpin_item_icon = harness
        .window()
        .children(unpin_item.id)
        .into_iter()
        .find_map(|c| harness.window().image_content(c).map(|img| img.resource_id))
        .expect("unpin menu icon");
    assert_eq!(unpin_item_icon, IconName::PinSlash.resource_id());
}

#[test]
fn sortable_header_hover_styling_and_instrument_pin_gutter_alignment() {
    let rig = Arc::new(FakeMarketRig::new());
    let btc = spot_entry(&rig.binance_spot, "BTC", "USDT", "BTCUSDT");
    let eth = spot_entry(&rig.binance_spot, "ETH", "USDT", "ETHUSDT");
    let btc_key = btc.key.clone();
    let eth_key = eth.key.clone();

    rig.load_binance(vec![btc, eth]);
    rig.set_fetch_ok(
        btc_key.clone(),
        make_ticker(
            btc_key.clone(),
            Some(1),
            "60000",
            "61000",
            "100",
            Some("6100000"),
        ),
    );
    rig.set_fetch_ok(
        eth_key.clone(),
        make_ticker(
            eth_key.clone(),
            Some(1),
            "3000",
            "2950",
            "500",
            Some("1475000"),
        ),
    );

    let mut cfg = WatchListConfig::from_entries(vec![btc_key.clone(), eth_key]);
    cfg.lists[0].pinned.push(btc_key);
    let rig_setup = Arc::clone(&rig);
    let mut harness =
        WidgetTestHarness::for_widget::<WatchListWidget>(cfg, move |_, services, _| {
            register_rig(services, &rig_setup);
        });
    harness.headless.resize_window(
        harness.win,
        LogicalSize::new(px(960.0), px(520.0)),
        ScaleFactor::ONE,
    );
    harness.pump_frames(2, 16.6);
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("BTC/USDT"))
    });
    harness.pump_until_idle(80);

    for dpr in [1.0_f32, 1.25, 1.5, 2.0] {
        for width in [380.0_f32, 560.0, 740.0, 960.0] {
            harness.headless.resize_window(
                harness.win,
                LogicalSize::new(px(width), px(520.0)),
                ScaleFactor::new(dpr),
            );
            harness.pump_frames(3, 16.6);
            let wl = harness
                .manager
                .stage()
                .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
                .expect("wl");
            let hdr_label_rect = harness.rect_of(wl.header_label_node(WatchColumn::Instrument));
            let pin_rect = harness.rect_of(wl.row_pin_icon_node(0).expect("row 0 pin"));
            let venue_rect = harness.rect_of(wl.row_venue_icon_node(0).expect("row 0 venue"));
            assert!(
                (hdr_label_rect.origin.x.value() - venue_rect.origin.x.value()).abs() <= 1.0,
                "width={width} dpr={dpr}: header label x={} != venue icon x={}",
                hdr_label_rect.origin.x.value(),
                venue_rect.origin.x.value()
            );
            assert!(
                pin_rect.origin.x.value() + pin_rect.size.width.value()
                    < venue_rect.origin.x.value(),
                "width={width} dpr={dpr}: pin_rect={pin_rect:?} overlaps venue_rect={venue_rect:?}"
            );
        }
    }

    harness.headless.resize_window(
        harness.win,
        LogicalSize::new(px(960.0), px(520.0)),
        ScaleFactor::ONE,
    );
    harness.pump_until_idle(60);

    let theme = harness.host.current_theme(harness.headless.reactive());
    let sortable_cols = [
        WatchColumn::Instrument,
        WatchColumn::Price,
        WatchColumn::Change,
        WatchColumn::ChangePercent,
        WatchColumn::Volume,
        WatchColumn::Notional,
    ];
    let nonsortable_cols = [WatchColumn::Sparkline, WatchColumn::RangeBar];

    for col in sortable_cols {
        let (hdr_root, hdr_lbl) = {
            let wl = harness
                .manager
                .stage()
                .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
                .expect("wl");
            (wl.header_col_node(col), wl.header_label_node(col))
        };
        let st = harness
            .window()
            .state_style(hdr_root)
            .expect("sortable header state style");
        assert_eq!(st.rest.fill, Some(Color::TRANSPARENT));
        assert_eq!(
            st.hover.as_ref().and_then(|h| h.fill),
            Some(theme.palette.hover_veil)
        );
        assert_eq!(
            harness
                .window()
                .text_content(hdr_lbl)
                .unwrap()
                .style_override
                .as_ref()
                .unwrap()
                .color,
            theme.palette.text_muted
        );

        let r = harness.rect_of(hdr_root);
        let nodes_before = harness.dom_nodes().len();
        let before_img = harness.readback();
        harness.headless.inject_input(
            harness.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(
                    px(r.origin.x.value() + r.size.width.value() * 0.5),
                    px(r.origin.y.value() + r.size.height.value() * 0.5),
                ),
                modifiers: Modifiers::empty(),
            },
        );
        let out = harness.pump_frame(16.6);
        assert!(!out.did_layout, "header hover triggered layout on {col:?}");
        assert_eq!(harness.dom_nodes().len(), nodes_before);
        harness.pump_frames(6, 16.6);
        assert_eq!(
            harness
                .window()
                .text_content(hdr_lbl)
                .unwrap()
                .style_override
                .as_ref()
                .unwrap()
                .color,
            theme.palette.text_primary
        );
        let after_img = harness.readback();
        assert_region_changed(&before_img, &after_img, r, 0.0005);
    }

    for col in nonsortable_cols {
        let (hdr_root, hdr_lbl) = {
            let wl = harness
                .manager
                .stage()
                .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
                .expect("wl");
            (wl.header_col_node(col), wl.header_label_node(col))
        };
        assert!(harness.window().state_style(hdr_root).is_none());
        let r = harness.rect_of(hdr_root);
        harness.hover(
            r.origin.x.value() + r.size.width.value() * 0.5,
            r.origin.y.value() + r.size.height.value() * 0.5,
        );
        harness.pump_frames(2, 16.6);
        assert_eq!(
            harness
                .window()
                .text_content(hdr_lbl)
                .unwrap()
                .style_override
                .as_ref()
                .unwrap()
                .color,
            theme.palette.text_muted
        );
    }

    let (price_hdr, price_lbl, vol_lbl) = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchListWidget>(&harness.primary_pane)
            .expect("wl");
        (
            wl.header_col_node(WatchColumn::Price),
            wl.header_label_node(WatchColumn::Price),
            wl.header_label_node(WatchColumn::Volume),
        )
    };
    harness.click_node(price_hdr);
    harness.pump_frames(2, 16.6);
    harness.hover(4.0, 4.0);
    harness.pump_frames(2, 16.6);
    assert_eq!(
        harness
            .window()
            .text_content(price_lbl)
            .unwrap()
            .style_override
            .as_ref()
            .unwrap()
            .color,
        theme.palette.text_primary
    );
    assert_eq!(
        harness
            .window()
            .text_content(vol_lbl)
            .unwrap()
            .style_override
            .as_ref()
            .unwrap()
            .color,
        theme.palette.text_muted
    );
}
