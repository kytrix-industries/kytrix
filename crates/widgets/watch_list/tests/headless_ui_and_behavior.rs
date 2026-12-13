use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use ahash::AHashMap;
use data_core::{
    BoxFuture, DataStream, Decimal, StreamCloseReason, StreamProducer, UnixMillis,
    data_stream_channel, parse_decimal,
};
use i18n::Locale;
use market_model::{
    Adjustment, BINANCE_SPOT, Candle, CandleQuery, CapabilityId, CapabilitySet, CatalogReader,
    CatalogSnapshot, ForceOrder, InstrumentKind, InstrumentSelection, LONGBRIDGE_US, ListingInfo,
    ListingKey, ListingStatus, LongShortRatioPoint, MarketDataSource, MarketError, MarketTrade,
    OpenInterestPoint, OrderBookSnapshot, OrderBookUpdate, PredictionEventDetail,
    PredictionEventRef, PredictionEventsPage, PredictionEventsQuery, PredictionLegRef,
    PredictionOrderBook, PredictionOrderBookUpdate, PredictionRange, PredictionSeries,
    QuantityKind, ScopeDescriptor, StatsQuery, TakerVolumePoint, Ticker, TimeFrame, VenueId,
    VenueRoute, test_support::FakeMarketHub,
};
use parking_lot::Mutex;
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use tokio::sync::watch;
use ui::{
    event::Modifiers,
    headless::HeadlessBackend,
    kit::icon::IconName,
    math::{LogicalSize, px},
};
use watch_list::{MAX_WATCH_LIST_ENTRIES, WatchListConfig, WatchListWidget};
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
    binance_route: VenueRoute,
    longbridge_route: VenueRoute,
    scopes: Mutex<Vec<ScopeDescriptor>>,
    listings: Mutex<Vec<ListingInfo>>,
    fetch_answers: Mutex<AHashMap<ListingKey, Result<Ticker, MarketError>>>,
    subscribe_errors: Mutex<AHashMap<ListingKey, MarketError>>,
    subscribe_prefill: Mutex<AHashMap<ListingKey, Ticker>>,
    producers: Mutex<AHashMap<ListingKey, Vec<StreamProducer<Ticker>>>>,
    subscribe_counts: Mutex<AHashMap<ListingKey, usize>>,
}

impl FakeMarketRig {
    fn new() -> Self {
        Self {
            hub: FakeMarketHub::new(),
            binance_route: VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT),
            longbridge_route: VenueRoute::new_static(VenueId::Longbridge, LONGBRIDGE_US),
            scopes: Mutex::new(Vec::new()),
            listings: Mutex::new(Vec::new()),
            fetch_answers: Mutex::new(AHashMap::new()),
            subscribe_errors: Mutex::new(AHashMap::new()),
            subscribe_prefill: Mutex::new(AHashMap::new()),
            producers: Mutex::new(AHashMap::new()),
            subscribe_counts: Mutex::new(AHashMap::new()),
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
            vec![ScopeDescriptor {
                route: self.binance_route.clone(),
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
                route: self.longbridge_route.clone(),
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
        price_tick: Decimal::ONE,
        qty_step: Decimal::ONE,
        contract_size: None,
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: TICKER_CAPS,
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
    Ticker {
        listing,
        timestamp: UnixMillis::ZERO,
        monotonic_id,
        open: parse_decimal(open).expect("open price"),
        high: None,
        low: None,
        last: parse_decimal(last).expect("last price"),
        volume: parse_decimal(volume).unwrap_or(Decimal::ZERO),
        quote_volume: quote_volume.map(|n| parse_decimal(n).expect("quote volume")),
        mark_price: None,
        index_price: None,
    }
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
    .with_instrument_role(InstrumentRole::PublishAndHighlight(
        InstrumentCapabilitySpec::new(CapabilityId::Tickers),
    ));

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
fn config_validation_rejects_duplicates_and_over_capacity() {
    let empty: WatchListConfig = serde_json::from_str("{}").expect("empty default config");
    assert!(empty.entries.is_empty());

    let route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let k1 = ListingKey::new(route.clone(), "BTCUSDT");
    let k2 = ListingKey::new(route.clone(), "ETHUSDT");

    let valid = WatchListConfig {
        entries: vec![k1.clone(), k2],
    };
    let encoded = VersionedWidgetConfig::encode(&valid).expect("encode config");
    assert_eq!(encoded.decode::<WatchListConfig>(), Some(valid));

    let duplicate_json = serde_json::json!({ "entries": [k1, k1] }).to_string();
    assert!(
        serde_json::from_str::<WatchListConfig>(&duplicate_json).is_err(),
        "duplicate entries must be rejected"
    );

    let exact_100: Vec<ListingKey> = (0..MAX_WATCH_LIST_ENTRIES)
        .map(|i| ListingKey::new(route.clone(), format!("SYM{i}USDT")))
        .collect();
    let exact_json = serde_json::json!({ "entries": exact_100 }).to_string();
    let decoded_100: WatchListConfig =
        serde_json::from_str(&exact_json).expect("100 entries must succeed");
    assert_eq!(decoded_100.entries.len(), MAX_WATCH_LIST_ENTRIES);

    let over_100: Vec<ListingKey> = (0..=MAX_WATCH_LIST_ENTRIES)
        .map(|i| ListingKey::new(route.clone(), format!("SYM{i}USDT")))
        .collect();
    let over_json = serde_json::json!({ "entries": over_100 }).to_string();
    assert!(
        serde_json::from_str::<WatchListConfig>(&over_json).is_err(),
        "101 entries must be rejected"
    );
}

#[test]
fn waiting_state_when_no_venue_loaded_transitions_to_ready_on_load() {
    let rig_slot: Arc<Mutex<Option<Arc<FakeMarketRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let mut harness = WidgetTestHarness::for_widget::<WatchListWidget>(
        WatchListConfig::default(),
        move |_rt, services, _host| {
            let rig = Arc::new(FakeMarketRig::new());
            register_rig(services, &rig);
            *rig_init.lock() = Some(rig);
        },
    );

    assert_contains_text(harness.window(), "This market has not been loaded yet");

    let rig = rig_slot.lock().clone().expect("rig");
    let btc = spot_entry(&rig.binance_route, "BTC", "USDT", "BTCUSDT");
    rig.load_binance(vec![btc]);
    harness.bump_catalog();

    harness.pump_until(Duration::from_secs(2), |h| {
        h.visible_texts().iter().any(|t| t.contains("24h Change"))
    });
    assert_contains_text(harness.window(), "No data");
    assert_no_visible_text_overlap(harness.window());
    let outcome = harness.pump_until_idle(120);
    assert!(outcome.idle);
}

#[test]
fn add_via_picker_live_updates_monotonic_rejection_coloring_and_duplicate_guard() {
    let rig_slot: Arc<Mutex<Option<Arc<FakeMarketRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let mut harness = WidgetTestHarness::for_widget::<WatchListWidget>(
        WatchListConfig::default(),
        move |_rt, services, _host| {
            let rig = Arc::new(FakeMarketRig::new());
            let btc = spot_entry(&rig.binance_route, "BTC", "USDT", "BTCUSDT");
            let eth = spot_entry(&rig.binance_route, "ETH", "USDT", "ETHUSDT");
            let btc_key = btc.key.clone();
            rig.set_fetch_ok(
                btc_key.clone(),
                make_ticker(
                    btc_key,
                    Some(10),
                    "60000",
                    "65000",
                    "1250",
                    Some("81250000"),
                ),
            );
            rig.load_binance(vec![btc, eth]);
            register_rig(services, &rig);
            *rig_init.lock() = Some(rig);
        },
    );

    let rig = rig_slot.lock().clone().expect("rig");
    let btc_key = ListingKey::new(rig.binance_route.clone(), "BTCUSDT");

    harness
        .spy
        .queue_picker_selection(InstrumentSelection::new(btc_key.clone()));
    harness.click_a11y(accesskit::Role::Button, "Add instrument");

    let requests = harness.spy.picker_requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].capability.required_capability,
        CapabilityId::Tickers
    );

    let saved = decode_saved_watch_list_config(&harness);
    assert_eq!(saved.entries, vec![btc_key.clone()]);

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("65,000"))
    });
    assert_contains_text(harness.window(), "BTC/USDT");
    assert_contains_text(harness.window(), "+5,000");
    assert_contains_text(harness.window(), "+8.33%");
    assert_contains_text(harness.window(), "1.25K BTC");
    assert_contains_text(harness.window(), "81.25M USDT");

    let theme = harness.host.current_theme(harness.headless.reactive());
    let up_node = find_node_by_text(harness.window(), "65,000").expect("up price node");
    let up_color = harness
        .window()
        .text_content(up_node.id)
        .and_then(|c| c.style_override.as_ref())
        .map(|s| s.color)
        .expect("up price style");
    assert_eq!(up_color, theme.palette.market_up);

    rig.push_ticker(
        &btc_key,
        make_ticker(
            btc_key.clone(),
            Some(20),
            "60000",
            "66000",
            "1500",
            Some("99000000"),
        ),
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("66,000"))
    });

    rig.push_ticker(
        &btc_key,
        make_ticker(
            btc_key.clone(),
            Some(15),
            "60000",
            "42000",
            "100",
            Some("4200000"),
        ),
    );
    harness.pump_frames(10, 16.6);
    assert_not_contains_text(harness.window(), "42,000");
    assert_contains_text(harness.window(), "66,000");

    rig.push_ticker(
        &btc_key,
        make_ticker(
            btc_key.clone(),
            Some(25),
            "60000",
            "58000",
            "2000",
            Some("116000000"),
        ),
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("58,000"))
    });
    assert_contains_text(harness.window(), "-2,000");
    assert_contains_text(harness.window(), "-3.33%");

    let down_node = find_node_by_text(harness.window(), "58,000").expect("down price node");
    let down_color = harness
        .window()
        .text_content(down_node.id)
        .and_then(|c| c.style_override.as_ref())
        .map(|s| s.color)
        .expect("down price style");
    assert_eq!(down_color, theme.palette.market_down);

    rig.push_ticker(
        &btc_key,
        make_ticker(
            btc_key.clone(),
            Some(30),
            "60000",
            "60000",
            "2100",
            Some("126000000"),
        ),
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("60,000"))
    });
    let flat_node = find_node_by_text(harness.window(), "60,000").expect("flat price node");
    let flat_color = harness
        .window()
        .text_content(flat_node.id)
        .and_then(|c| c.style_override.as_ref())
        .map(|s| s.color)
        .expect("flat price style");
    assert_eq!(flat_color, theme.palette.text_primary);

    harness
        .spy
        .queue_picker_selection(InstrumentSelection::new(btc_key));
    harness.click_a11y(accesskit::Role::Button, "Add instrument");
    assert_contains_text(
        harness.window(),
        "The instrument is already in the watch list",
    );
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Alert,
        "already in the watch list",
    );

    assert_no_visible_text_overlap(harness.window());
    let outcome = harness.pump_until_idle(120);
    assert!(outcome.idle);
}

#[test]
fn capacity_limit_at_100_entries_and_virtual_scroll() {
    let binance_route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let all_entries: Vec<ListingInfo> = (0..=MAX_WATCH_LIST_ENTRIES)
        .map(|i| {
            let sym = format!("T{i}USDT");
            spot_entry(&binance_route, "BTC", "USDT", &sym)
        })
        .collect();
    let initial_keys: Vec<ListingKey> = all_entries[..MAX_WATCH_LIST_ENTRIES]
        .iter()
        .map(|e| e.key.clone())
        .collect();
    let extra_key = all_entries[MAX_WATCH_LIST_ENTRIES].key.clone();

    let entries_for_setup = all_entries.clone();
    let mut harness = WidgetTestHarness::for_widget::<WatchListWidget>(
        WatchListConfig {
            entries: initial_keys,
        },
        move |_rt, services, _host| {
            let rig = Arc::new(FakeMarketRig::new());
            for (idx, entry) in entries_for_setup.iter().enumerate() {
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
            rig.load_binance(entries_for_setup);
            register_rig(services, &rig);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("100 USDT"))
    });

    assert_has_a11y_role(harness.window(), accesskit::Role::Grid, "data grid");
    assert_has_a11y_role(harness.window(), accesskit::Role::Row, "row 0");

    harness.wheel_px(640.0, 400.0, 0.0, 600.0, Modifiers::empty());
    harness.pump_frames(3, 16.6);
    assert!(find_node_by_a11y(harness.window(), accesskit::Role::Row, "row 0").is_none());
    assert_not_blank(&harness.readback());

    harness.wheel_px(640.0, 400.0, 0.0, -600.0, Modifiers::empty());
    harness.pump_frames(3, 16.6);
    assert_has_a11y_role(harness.window(), accesskit::Role::Row, "row 0");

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
    let outcome = harness.pump_until_idle(120);
    assert!(outcome.idle);
}

#[test]
fn dual_market_table_split_unloaded_span_notice_and_catalog_pruning() {
    let binance_route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let longbridge_route = VenueRoute::new_static(VenueId::Longbridge, LONGBRIDGE_US);
    let btc = spot_entry(&binance_route, "BTC", "USDT", "BTCUSDT");
    let eth = spot_entry(&binance_route, "ETH", "USDT", "ETHUSDT");
    let us_eur = spot_entry(&longbridge_route, "EUR", "USD", "EURUSD");

    let btc_key = btc.key.clone();
    let eth_key = eth.key.clone();
    let us_key = us_eur.key.clone();

    let rig_slot: Arc<Mutex<Option<Arc<FakeMarketRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let btc_setup = btc.clone();
    let eth_setup = eth.clone();
    let us_key_setup = us_key.clone();

    let mut harness = WidgetTestHarness::for_widget::<WatchListWidget>(
        WatchListConfig {
            entries: vec![btc_key.clone(), eth_key, us_key.clone()],
        },
        move |_rt, services, _host| {
            let rig = Arc::new(FakeMarketRig::new());
            rig.set_fetch_ok(
                btc_setup.key.clone(),
                make_ticker(
                    btc_setup.key.clone(),
                    Some(1),
                    "60000",
                    "64000",
                    "500",
                    Some("32000000"),
                ),
            );
            rig.set_fetch_ok(
                eth_setup.key.clone(),
                make_ticker(
                    eth_setup.key.clone(),
                    Some(1),
                    "3000",
                    "3150",
                    "2000",
                    Some("6300000"),
                ),
            );
            rig.set_fetch_ok(
                us_key_setup.clone(),
                make_ticker(
                    us_key_setup,
                    Some(1),
                    "180.00",
                    "185.50",
                    "12000",
                    Some("2226000"),
                ),
            );
            rig.load_binance(vec![btc_setup, eth_setup]);
            register_rig(services, &rig);
            *rig_init.lock() = Some(rig);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        let texts = h.visible_texts();
        texts.iter().any(|t| t.contains("64,000")) && texts.iter().any(|t| t.contains("3,150"))
    });

    assert_contains_text(harness.window(), "24h Change");
    assert_contains_text(harness.window(), "24h Traded Notional");
    assert_contains_text(harness.window(), "Session Change");
    assert_contains_text(harness.window(), "Session Traded Notional");
    assert_contains_text(harness.window(), "Longbridge is not loaded");
    assert_no_visible_text_overlap(harness.window());

    let rig = rig_slot.lock().clone().expect("rig");
    rig.load_longbridge(vec![us_eur]);
    harness.bump_catalog();

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("185.5"))
    });
    assert_contains_text(harness.window(), "EUR/USD");
    assert_contains_text(harness.window(), "Longbridge · US");
    assert_not_contains_text(harness.window(), "Longbridge is not loaded");
    assert_no_visible_text_overlap(harness.window());

    let mut delisted_eth = eth;
    delisted_eth.status = ListingStatus::Expired;
    rig.load_binance(vec![btc, delisted_eth]);
    harness.bump_catalog();

    harness.pump_until(Duration::from_secs(3), |h| {
        !h.visible_texts().iter().any(|t| t.contains("ETH/USDT"))
    });
    assert_contains_text(harness.window(), "BTC/USDT");
    assert_contains_text(harness.window(), "EUR/USD");
    let saved = decode_saved_watch_list_config(&harness);
    assert_eq!(saved.entries, vec![btc_key, us_key]);

    assert_no_visible_text_overlap(harness.window());
    let outcome = harness.pump_until_idle(120);
    assert!(outcome.idle);
}

#[test]
fn per_row_error_isolation_retry_and_remove() {
    let binance_route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let btc = spot_entry(&binance_route, "BTC", "USDT", "BTCUSDT");
    let eth = spot_entry(&binance_route, "ETH", "USDT", "ETHUSDT");
    let btc_key = btc.key.clone();
    let eth_key = eth.key.clone();

    let rig_slot: Arc<Mutex<Option<Arc<FakeMarketRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let btc_setup = btc.clone();
    let eth_setup = eth.clone();

    let mut harness = WidgetTestHarness::for_widget::<WatchListWidget>(
        WatchListConfig {
            entries: vec![btc_key.clone(), eth_key.clone()],
        },
        move |_rt, services, _host| {
            let rig = Arc::new(FakeMarketRig::new());
            rig.set_fetch_ok(
                btc_setup.key.clone(),
                make_ticker(
                    btc_setup.key.clone(),
                    Some(1),
                    "60000",
                    "65000",
                    "1000",
                    Some("65000000"),
                ),
            );
            rig.set_fetch_ok(
                eth_setup.key.clone(),
                make_ticker(
                    eth_setup.key.clone(),
                    Some(1),
                    "3000",
                    "3200",
                    "5000",
                    Some("16000000"),
                ),
            );
            rig.load_binance(vec![btc_setup, eth_setup]);
            register_rig(services, &rig);
            *rig_init.lock() = Some(rig);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        let texts = h.visible_texts();
        texts.iter().any(|t| t.contains("65,000")) && texts.iter().any(|t| t.contains("3,200"))
    });

    let rig = rig_slot.lock().clone().expect("rig");
    let sub_before = rig.subscribe_count(&eth_key);
    rig.close_stream(&eth_key, StreamCloseReason::ServiceClosed);

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Ticker unavailable"))
    });
    assert_contains_text(harness.window(), "3,200");
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Retry ETH/USDT");

    rig.push_ticker(
        &btc_key,
        make_ticker(
            btc_key.clone(),
            Some(2),
            "60000",
            "67500",
            "1100",
            Some("74250000"),
        ),
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("67,500"))
    });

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
    harness.click_a11y(accesskit::Role::Button, "Retry ETH/USDT");

    harness.pump_until(Duration::from_secs(3), |h| {
        let texts = h.visible_texts();
        texts.iter().any(|t| t.contains("3,450"))
            && !texts.iter().any(|t| t.contains("Ticker unavailable"))
    });
    assert!(rig.subscribe_count(&eth_key) > sub_before);

    harness.click_a11y(accesskit::Role::Button, "Remove ETH/USDT");
    assert_not_contains_text(harness.window(), "ETH/USDT");
    assert_contains_text(harness.window(), "BTC/USDT");
    let saved = decode_saved_watch_list_config(&harness);
    assert_eq!(saved.entries, vec![btc_key]);

    assert_no_visible_text_overlap(harness.window());
    let outcome = harness.pump_until_idle(120);
    assert!(outcome.idle);
}

#[test]
fn follow_group_1_publish_and_highlight_end_to_end() {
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
    let encoded_cfg = VersionedWidgetConfig::encode(&WatchListConfig {
        entries: vec![btc_key.clone(), eth_key.clone()],
    })
    .expect("encode watch_list config");
    let spy_cfg = VersionedWidgetConfig::encode(&FollowSpyConfig).expect("encode spy config");

    let ws_id = WorkspaceId::generate();
    let document = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("Follow Workspace"),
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
    let btc_setup = btc.clone();
    let eth_setup = eth.clone();

    let mut harness = WidgetTestHarness::for_workspace(
        registry,
        document,
        LogicalSize::new(px(1280.0), px(800.0)),
        HeadlessBackend::WgpuAuto,
        move |_rt, services, _host| {
            let rig = Arc::new(FakeMarketRig::new());
            rig.set_fetch_ok(
                btc_setup.key.clone(),
                make_ticker(
                    btc_setup.key.clone(),
                    Some(1),
                    "60000",
                    "65000",
                    "1000",
                    Some("65000000"),
                ),
            );
            rig.set_fetch_ok(
                eth_setup.key.clone(),
                make_ticker(
                    eth_setup.key.clone(),
                    Some(1),
                    "3000",
                    "3200",
                    "4000",
                    Some("12800000"),
                ),
            );
            rig.load_binance(vec![btc_setup, eth_setup, sol]);
            register_rig(services, &rig);
            services.insert(spy_for_setup);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        let texts = h.visible_texts();
        texts.iter().any(|t| t.contains("65,000")) && texts.iter().any(|t| t.contains("3,200"))
    });
    harness.pump_until_idle(120);

    let pane_node = harness
        .manager
        .stage()
        .pane_container(&watch_pane_id)
        .expect("watch pane container");
    let pane_rect = harness.rect_of(pane_node);
    let before_click = harness.readback();

    harness.click_text("BTC/USDT");
    harness.pump_frames(2, 16.6);

    assert_eq!(
        harness
            .manager
            .stage()
            .follow_hub()
            .current_selection(group_1),
        Some(&InstrumentSelection::new(btc_key.clone()))
    );
    assert_eq!(
        spy_shared.received.lock().as_slice(),
        &[InstrumentSelection::new(btc_key)]
    );

    let after_btc_click = harness.readback();
    assert_region_changed(&before_click, &after_btc_click, pane_rect, 0.001);

    *spy_shared.outbound.lock() = Some(InstrumentSelection::new(eth_key.clone()));
    harness.pump_frames(3, 16.6);
    assert_eq!(
        harness
            .manager
            .stage()
            .follow_hub()
            .current_selection(group_1),
        Some(&InstrumentSelection::new(eth_key))
    );
    let after_eth_follow = harness.readback();
    assert_region_changed(&after_btc_click, &after_eth_follow, pane_rect, 0.001);

    let outcome_unlisted = {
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
                    widget.on_follow_instrument(&InstrumentSelection::new(sol_key), ctx)
                },
            )
            .expect("with_pane_widget")
    };
    assert_eq!(outcome_unlisted, FollowOutcome::Ignored);

    let outcome = harness.pump_until_idle(120);
    assert!(outcome.idle);
}

#[test]
fn workspace_switch_warm_cache_and_standard_ui_a11y_gates() {
    let binance_route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let longbridge_route = VenueRoute::new_static(VenueId::Longbridge, LONGBRIDGE_US);
    let btc = spot_entry(&binance_route, "BTC", "USDT", "BTCUSDT");
    let us_eur = spot_entry(&longbridge_route, "EUR", "USD", "EURUSD");
    let btc_key = btc.key.clone();
    let us_key = us_eur.key.clone();

    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<WatchListWidget>()
        .expect("register watch_list");

    let ws_a = WorkspaceId::generate();
    let ws_b = WorkspaceId::generate();
    let pane_a = PaneId::generate();
    let encoded_cfg = VersionedWidgetConfig::encode(&WatchListConfig {
        entries: vec![btc_key.clone(), us_key.clone()],
    })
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
    let btc_setup = btc.clone();
    let us_setup = us_eur.clone();

    let mut harness = WidgetTestHarness::for_workspace(
        registry,
        document,
        LogicalSize::new(px(1280.0), px(800.0)),
        HeadlessBackend::WgpuAuto,
        move |_rt, services, _host| {
            let rig = Arc::new(FakeMarketRig::new());
            rig.set_fetch_ok(
                btc_setup.key.clone(),
                make_ticker(
                    btc_setup.key.clone(),
                    Some(1),
                    "60000",
                    "65000",
                    "1200",
                    Some("78000000"),
                ),
            );
            rig.set_fetch_ok(
                us_setup.key.clone(),
                make_ticker(
                    us_setup.key.clone(),
                    Some(1),
                    "180.00",
                    "185.50",
                    "9500",
                    Some("1762250"),
                ),
            );
            rig.load_binance(vec![btc_setup]);
            rig.load_longbridge(vec![us_setup]);
            register_rig(services, &rig);
            *rig_init.lock() = Some(rig);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        let texts = h.visible_texts();
        texts.iter().any(|t| t.contains("65,000")) && texts.iter().any(|t| t.contains("185.5"))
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
    assert_not_contains_text(harness.window(), "65,000");

    let rig = rig_slot.lock().clone().expect("rig");
    rig.set_fetch_err(btc_key.clone(), MarketError::ServiceClosed);
    rig.set_fetch_err(us_key.clone(), MarketError::ServiceClosed);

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

    assert_contains_text(harness.window(), "65,000");
    assert_contains_text(harness.window(), "185.5");

    rig.set_fetch_ok(
        btc_key.clone(),
        make_ticker(btc_key, Some(2), "60000", "65000", "1200", Some("78000000")),
    );
    rig.set_fetch_ok(
        us_key.clone(),
        make_ticker(us_key, Some(2), "180.00", "185.50", "9500", Some("1762250")),
    );
    harness.pump_until_idle(120);

    harness.set_language(Locale::ZhCn);
    assert_contains_text(harness.window(), "24h 涨跌额");
    assert_contains_text(harness.window(), "当日涨跌额");
    harness.set_language(Locale::En);

    harness.set_time_zone(UtcOffset::from_hms(8, 0, 0).expect("utc+8"));

    harness.run_standard_ui_gates();

    let pane_node = harness
        .manager
        .stage()
        .pane_container(&pane_a)
        .expect("pane container");
    let pane_rect = harness.rect_of(pane_node);
    let img = harness.readback();
    assert_region_non_uniform(&img, pane_rect);

    assert_has_a11y_role(harness.window(), accesskit::Role::Grid, "data grid");
    assert_has_a11y_role(harness.window(), accesskit::Role::Row, "row 0");
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Add instrument");
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Remove BTC/USDT");

    let outcome = harness.pump_until_idle(120);
    assert!(outcome.idle);
}

#[test]
fn first_ws_ticker_wins_race_over_failing_fetch_and_respects_reduce_motion() {
    let binance_route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let btc = spot_entry(&binance_route, "BTC", "USDT", "BTCUSDT");
    let btc_key = btc.key.clone();
    let btc_setup = btc.clone();
    let btc_key_sub = btc_key.clone();

    let rig_slot: Arc<Mutex<Option<Arc<FakeMarketRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);

    let mut harness = WidgetTestHarness::for_widget::<WatchListWidget>(
        WatchListConfig {
            entries: vec![btc_key.clone()],
        },
        move |_rt, services, _host| {
            let rig = Arc::new(FakeMarketRig::new());
            rig.set_fetch_err(btc_key_sub.clone(), MarketError::ServiceClosed);
            rig.set_subscribe_prefill(
                btc_key_sub.clone(),
                make_ticker(
                    btc_key_sub,
                    Some(50),
                    "60000",
                    "68000",
                    "900",
                    Some("61200000"),
                ),
            );
            rig.load_binance(vec![btc_setup]);
            register_rig(services, &rig);
            *rig_init.lock() = Some(rig);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("68,000"))
    });
    assert_not_contains_text(harness.window(), "Ticker unavailable");

    let rig = rig_slot.lock().clone().expect("rig");
    harness.set_reduce_motion(true);
    rig.push_ticker(
        &btc_key,
        make_ticker(
            btc_key.clone(),
            Some(51),
            "60000",
            "69000",
            "950",
            Some("65550000"),
        ),
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("69,000"))
    });
    let outcome = harness.pump_until_idle(10);
    assert!(outcome.idle);
}
