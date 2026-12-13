use std::{sync::Arc, time::Duration};

use ahash::AHashMap;
use data_core::{
    BoxFuture, DataStream, Decimal, StreamCloseReason, StreamProducer, UnixMillis,
    data_stream_channel, parse_decimal,
};
use force_order::{
    ForceOrderConfig, ForceOrderEntry, ForceOrderPrecision, ForceOrderStore, ForceOrderWidget,
    MAX_FORCE_ORDERS,
    format::{format_force_order_amount, format_force_order_price, format_force_order_time},
    model::ForceOrderListingMeta,
};
use i18n::Locale;
use market_model::{
    Adjustment, BINANCE_SPOT, BINANCE_USD_M_PERP, Candle, CandleQuery, CapabilityId, CapabilitySet,
    CatalogReader, CatalogSnapshot, ForceOrder, InstrumentKind, ListingInfo, ListingKey,
    ListingStatus, LongShortRatioPoint, MarketDataSource, MarketError, MarketTrade, OKX_SWAP,
    OpenInterestPoint, OrderBookSnapshot, OrderBookUpdate, PositionSide, PredictionEventDetail,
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
    theme::MarketColorScheme,
};
use widget::{
    prelude::*,
    test_support::{
        WidgetTestHarness, assert_contained_within, assert_contains_text, assert_has_a11y_role,
        assert_no_visible_text_overlap, assert_non_zero_area, assert_not_blank,
        assert_not_contains_text, assert_region_changed, assert_region_non_uniform,
        find_node_by_a11y, find_node_by_text,
    },
};

const PERP_CAPS: CapabilitySet = CapabilitySet::EMPTY
    .with(CapabilityId::ForceOrder)
    .with(CapabilityId::Tickers)
    .with(CapabilityId::AllTickers);

const SPOT_CAPS: CapabilitySet = CapabilitySet::EMPTY
    .with(CapabilityId::Tickers)
    .with(CapabilityId::AllTickers);

struct FakeForceOrderRig {
    hub: FakeMarketHub,
    binance_perp_route: VenueRoute,
    binance_spot_route: VenueRoute,
    okx_swap_route: VenueRoute,
    scopes: Mutex<Vec<ScopeDescriptor>>,
    listings: Mutex<Vec<ListingInfo>>,
    subscribe_errors: Mutex<AHashMap<VenueRoute, MarketError>>,
    producers: Mutex<AHashMap<VenueRoute, Vec<StreamProducer<ForceOrder>>>>,
    subscribe_counts: Mutex<AHashMap<VenueRoute, usize>>,
}

impl FakeForceOrderRig {
    fn new() -> Self {
        Self {
            hub: FakeMarketHub::new(),
            binance_perp_route: VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP),
            binance_spot_route: VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT),
            okx_swap_route: VenueRoute::new_static(VenueId::Okx, OKX_SWAP),
            scopes: Mutex::new(Vec::new()),
            listings: Mutex::new(Vec::new()),
            subscribe_errors: Mutex::new(AHashMap::new()),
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
                route: self.binance_perp_route.clone(),
                capabilities: PERP_CAPS,
                has_catalog: true,
            }],
            entries,
        );
    }

    fn load_binance_mixed_perp_and_spot(
        &self,
        perp_entries: Vec<ListingInfo>,
        spot_entries: Vec<ListingInfo>,
    ) {
        let mut combined = perp_entries;
        combined.extend(spot_entries);
        self.upsert_venue(
            VenueId::Binance,
            vec![
                ScopeDescriptor {
                    route: self.binance_perp_route.clone(),
                    capabilities: PERP_CAPS,
                    has_catalog: true,
                },
                ScopeDescriptor {
                    route: self.binance_spot_route.clone(),
                    capabilities: SPOT_CAPS,
                    has_catalog: true,
                },
            ],
            combined,
        );
    }

    fn load_okx(&self, entries: Vec<ListingInfo>) {
        self.upsert_venue(
            VenueId::Okx,
            vec![ScopeDescriptor {
                route: self.okx_swap_route.clone(),
                capabilities: PERP_CAPS,
                has_catalog: true,
            }],
            entries,
        );
    }

    fn set_subscribe_err(&self, route: VenueRoute, error: MarketError) {
        self.subscribe_errors.lock().insert(route, error);
    }

    fn clear_subscribe_err(&self, route: &VenueRoute) {
        self.subscribe_errors.lock().remove(route);
    }

    fn has_channel(&self, route: &VenueRoute) -> bool {
        self.producers
            .lock()
            .get(route)
            .is_some_and(|list| !list.is_empty())
    }

    fn subscribe_count(&self, route: &VenueRoute) -> usize {
        self.subscribe_counts
            .lock()
            .get(route)
            .copied()
            .unwrap_or(0)
    }

    fn push_force_order(
        &self,
        route: &VenueRoute,
        listing: &ListingKey,
        position_side: PositionSide,
        price: &str,
        quantity: &str,
        timestamp: i64,
    ) {
        let guard = self.producers.lock();
        let senders = guard.get(route).expect("active force order subscription");
        let last = senders.last().expect("active force order producer");
        let _ = last.try_push(ForceOrder {
            listing: listing.clone(),
            position_side,
            price: parse_decimal(price).expect("valid price"),
            quantity: parse_decimal(quantity).expect("valid quantity"),
            timestamp: UnixMillis::new(timestamp).expect("valid timestamp"),
        });
    }

    fn close_stream(&self, route: &VenueRoute, reason: StreamCloseReason) {
        let producer = self
            .producers
            .lock()
            .get_mut(route)
            .and_then(Vec::pop)
            .expect("active force order producer to close");
        producer.close(reason);
    }
}

impl CatalogReader for FakeForceOrderRig {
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

impl MarketDataSource for FakeForceOrderRig {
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
        *self
            .subscribe_counts
            .lock()
            .entry(route.clone())
            .or_insert(0) += 1;
        if let Some(err) = self.subscribe_errors.lock().get(&route).cloned() {
            return Box::pin(async move { Err(err) });
        }
        let (prod, stream) = data_stream_channel(512);
        self.producers.lock().entry(route).or_default().push(prod);
        Box::pin(async move { Ok(stream) })
    }

    fn ticker(&self, listing: ListingKey) -> BoxFuture<'_, Result<Ticker, MarketError>> {
        self.hub.ticker(listing)
    }

    fn all_tickers(&self, route: VenueRoute) -> BoxFuture<'_, Result<Vec<Ticker>, MarketError>> {
        self.hub.all_tickers(route)
    }

    fn subscribe_ticker(
        &self,
        listing: ListingKey,
    ) -> BoxFuture<'_, Result<DataStream<Ticker>, MarketError>> {
        self.hub.subscribe_ticker(listing)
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

fn register_rig(services: &ServiceMap, rig: &Arc<FakeForceOrderRig>) {
    services.insert::<dyn CatalogReader>(Arc::clone(rig) as Arc<dyn CatalogReader>);
    services.insert::<dyn MarketDataSource>(Arc::clone(rig) as Arc<dyn MarketDataSource>);
}

fn listing_info(
    route: &VenueRoute,
    kind: InstrumentKind,
    base: &str,
    quote: &str,
    symbol: &str,
    ticks: (&str, &str),
    capabilities: CapabilitySet,
) -> ListingInfo {
    ListingInfo {
        key: ListingKey::new(route.clone(), symbol),
        kind,
        status: ListingStatus::Trading,
        base: SmolStr::new(base),
        quote: SmolStr::new(quote),
        settle: (kind == InstrumentKind::Perpetual).then(|| SmolStr::new(quote)),
        display_name: format_smolstr!("{base}/{quote}"),
        native_symbol: SmolStr::new(symbol),
        price_tick: parse_decimal(ticks.0).expect("price tick"),
        qty_step: parse_decimal(ticks.1).expect("qty step"),
        contract_size: None,
        quantity_kind: QuantityKind::BaseUnits,
        capabilities,
    }
}

fn binance_perp_entry(
    route: &VenueRoute,
    base: &str,
    quote: &str,
    symbol: &str,
    price_tick: &str,
    qty_step: &str,
) -> ListingInfo {
    listing_info(
        route,
        InstrumentKind::Perpetual,
        base,
        quote,
        symbol,
        (price_tick, qty_step),
        PERP_CAPS,
    )
}

fn okx_swap_entry(
    route: &VenueRoute,
    base: &str,
    quote: &str,
    symbol: &str,
    price_tick: &str,
    qty_step: &str,
) -> ListingInfo {
    listing_info(
        route,
        InstrumentKind::Perpetual,
        base,
        quote,
        symbol,
        (price_tick, qty_step),
        PERP_CAPS,
    )
}

#[test]
fn config_round_trip_descriptor_and_store_formatting_rules() {
    let cfg = ForceOrderConfig;
    let encoded = VersionedWidgetConfig::encode(&cfg).expect("encode config");
    assert_eq!(encoded.schema_version, WidgetConfigSchemaVersion::V1);
    assert_eq!(encoded.decode::<ForceOrderConfig>(), Some(cfg.clone()));
    assert_eq!(decode_or_default::<ForceOrderConfig>(None), cfg);
    assert_eq!(decode_or_default::<ForceOrderConfig>(Some(encoded)), cfg);

    let desc = ForceOrderWidget::DESCRIPTOR;
    assert_eq!(desc.id.as_str(), "kytrix.force_order");
    assert_eq!(desc.display_name_key, "widget.names.force_order");
    assert_eq!(
        desc.description_key,
        Some("widget.descriptions.force_order")
    );
    assert_eq!(desc.category, WidgetCategory::Market);
    assert_eq!(desc.icon, IconName::Flame);
    assert_eq!(desc.instrument_role, InstrumentRole::None);

    let route = VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP);
    let listing = ListingKey::new(route, "BTCUSDT");
    let precision = ForceOrderPrecision {
        price_tick: parse_decimal("0.01").expect("tick"),
        qty_step: parse_decimal("0.001").expect("step"),
    };
    let make_entry = |ts: i64, price: u64, qty: u64, side: PositionSide, prec| ForceOrderEntry {
        order: ForceOrder {
            listing: listing.clone(),
            price: Decimal::from(price),
            quantity: Decimal::from(qty),
            position_side: side,
            timestamp: UnixMillis::new(ts).expect("ts"),
        },
        meta: ForceOrderListingMeta {
            label: Some(SmolStr::new_static("BTC/USDT")),
            precision: prec,
        },
    };

    let mut store = ForceOrderStore::new(2);
    store.insert(make_entry(
        100,
        64000,
        2,
        PositionSide::Long,
        Some(precision),
    ));
    store.insert(make_entry(
        300,
        64500,
        5,
        PositionSide::Short,
        Some(precision),
    ));
    store.insert(make_entry(
        200,
        64200,
        3,
        PositionSide::Long,
        Some(precision),
    ));
    assert_eq!(store.len(), 2);
    assert_eq!(
        store
            .get_newest_first(0)
            .expect("row 0")
            .order
            .timestamp
            .as_i64(),
        300
    );
    assert_eq!(
        store
            .get_newest_first(1)
            .expect("row 1")
            .order
            .timestamp
            .as_i64(),
        200
    );

    let stale = store.insert(make_entry(50, 61000, 1, PositionSide::Short, None));
    assert_eq!(
        stale,
        force_order::model::ForceOrderInsertOutcome::DroppedOlder
    );

    let top = store.get_newest_first(0).expect("top");
    assert_eq!(
        format_force_order_price(&top.order, top.meta.precision),
        "64500.00"
    );
    assert_eq!(
        format_force_order_amount(&top.order, top.meta.precision),
        "5.000"
    );
    assert_eq!(format_force_order_price(&top.order, None), "64500");
    assert_eq!(format_force_order_amount(&top.order, None), "5");

    assert_eq!(
        format_force_order_time(
            UnixMillis::new(1_700_000_000_123).expect("ts"),
            UtcOffset::UTC
        ),
        "22:13:20.123"
    );
    assert_eq!(
        format_force_order_time(
            UnixMillis::new(1_700_000_000_123).expect("ts"),
            UtcOffset::from_hms(8, 0, 0).expect("utc+8")
        ),
        "06:13:20.123"
    );
    let max_ts = i64::try_from(
        time::Date::MAX
            .with_hms(23, 0, 0)
            .expect("date max")
            .assume_utc()
            .unix_timestamp_nanos()
            / 1_000_000,
    )
    .expect("millis");
    assert_eq!(
        format_force_order_time(
            UnixMillis::new(max_ts).expect("max ts"),
            UtcOffset::from_hms(14, 0, 0).expect("utc+14")
        ),
        "--:--:--.---"
    );
}

#[test]
fn waiting_dynamic_load_multiplexed_two_venues_cap_and_non_perpetual_filtering() {
    let rig_slot: Arc<Mutex<Option<Arc<FakeForceOrderRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);

    let mut harness = WidgetTestHarness::for_widget::<ForceOrderWidget>(
        ForceOrderConfig,
        move |_rt, services, _host| {
            let rig = Arc::new(FakeForceOrderRig::new());
            register_rig(services, &rig);
            *rig_init.lock() = Some(rig);
        },
    );

    assert_contains_text(
        harness.window(),
        "metadata of a supported market participant",
    );
    assert_contains_text(harness.window(), "Binance, OKX");
    assert_not_blank(&harness.readback());
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(60).idle);

    let rig = rig_slot.lock().clone().expect("rig");
    let btc_perp = binance_perp_entry(
        &rig.binance_perp_route,
        "BTC",
        "USDT",
        "BTCUSDT",
        "0.01",
        "0.001",
    );
    let non_perp_on_perp_route = listing_info(
        &rig.binance_perp_route,
        InstrumentKind::Spot,
        "SOL",
        "USDT",
        "SOLUSDT",
        ("0.01", "0.001"),
        PERP_CAPS,
    );
    let spot_only_entry = listing_info(
        &rig.binance_spot_route,
        InstrumentKind::Spot,
        "BTC",
        "USDT",
        "BTCUSDT",
        ("0.01", "0.001"),
        SPOT_CAPS,
    );
    let btc_perp_key = btc_perp.key.clone();
    let non_perp_key = non_perp_on_perp_route.key.clone();

    rig.load_binance_mixed_perp_and_spot(
        vec![btc_perp, non_perp_on_perp_route],
        vec![spot_only_entry],
    );
    harness.bump_catalog();

    harness.pump_until(Duration::from_secs(3), |h| {
        rig.has_channel(&rig.binance_perp_route)
            && h.visible_texts().iter().any(|t| t.contains("No data"))
    });
    assert_eq!(rig.subscribe_count(&rig.binance_spot_route), 0);
    assert_contains_text(harness.window(), "Route");
    assert_contains_text(harness.window(), "Pair");
    assert_contains_text(harness.window(), "Price");
    assert_contains_text(harness.window(), "Amount");
    assert_contains_text(harness.window(), "Time");

    let pane_node = harness
        .manager
        .stage()
        .pane_container(&harness.primary_pane)
        .expect("pane container");
    assert_non_zero_area(harness.window(), pane_node);
    let pane_rect = harness.rect_of(pane_node);
    let before_orders = harness.readback();

    rig.push_force_order(
        &rig.binance_perp_route,
        &non_perp_key,
        PositionSide::Long,
        "199.99",
        "77.777",
        1_700_000_000_050,
    );
    harness.pump_frames(8, 16.6);
    assert_not_contains_text(harness.window(), "199.99");
    assert_contains_text(harness.window(), "No data");

    let eth_okx = okx_swap_entry(
        &rig.okx_swap_route,
        "ETH",
        "USDT",
        "ETH-USDT-SWAP",
        "0.01",
        "0.01",
    );
    let eth_okx_key = eth_okx.key.clone();
    rig.load_okx(vec![eth_okx]);
    harness.bump_catalog();

    harness.pump_until(Duration::from_secs(3), |_| {
        rig.has_channel(&rig.okx_swap_route)
    });

    rig.push_force_order(
        &rig.binance_perp_route,
        &btc_perp_key,
        PositionSide::Long,
        "65432.10",
        "1.250",
        1_700_000_001_000,
    );
    rig.push_force_order(
        &rig.okx_swap_route,
        &eth_okx_key,
        PositionSide::Short,
        "3456.70",
        "12.50",
        1_700_000_002_000,
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        let texts = h.visible_texts();
        texts.iter().any(|t| t.contains("65432.10")) && texts.iter().any(|t| t.contains("3456.70"))
    });

    assert_contains_text(harness.window(), "Binance · Perp");
    assert_contains_text(harness.window(), "OKX · Swap");
    assert_contains_text(harness.window(), "1.250");
    assert_contains_text(harness.window(), "12.50");
    assert_not_contains_text(harness.window(), "No data");

    let newest_node = find_node_by_text(harness.window(), "3456.70").expect("newest node");
    let older_node = find_node_by_text(harness.window(), "65432.10").expect("older node");
    assert!(
        newest_node.y < older_node.y,
        "newest order must render above older order: {} vs {}",
        newest_node.y,
        older_node.y
    );

    let grid_node = find_node_by_a11y(
        harness.window(),
        accesskit::Role::Grid,
        "Live force orders from Binance, OKX",
    )
    .expect("grid a11y node");
    assert_non_zero_area(harness.window(), grid_node.id);
    assert_contained_within(harness.window(), grid_node.id, pane_node, 2.0);
    assert_contained_within(harness.window(), newest_node.id, pane_node, 2.0);
    assert_has_a11y_role(harness.window(), accesskit::Role::Row, "row 0");
    assert_has_a11y_role(harness.window(), accesskit::Role::Row, "row 1");

    let after_orders = harness.readback();
    assert_region_changed(&before_orders, &after_orders, pane_rect, 0.001);
    assert_region_non_uniform(&after_orders, pane_rect);

    for i in 1..=(MAX_FORCE_ORDERS + 10) {
        let ts = 1_700_000_010_000 + (i as i64) * 100;
        let price = format!("{}.00", 70000 + i);
        if i % 2 == 0 {
            rig.push_force_order(
                &rig.binance_perp_route,
                &btc_perp_key,
                PositionSide::Long,
                &price,
                "0.500",
                ts,
            );
        } else {
            rig.push_force_order(
                &rig.okx_swap_route,
                &eth_okx_key,
                PositionSide::Short,
                &price,
                "2.00",
                ts,
            );
        }
    }

    let newest_expected = format!("{}.00", 70000 + MAX_FORCE_ORDERS + 10);
    harness.pump_until(Duration::from_secs(4), |h| {
        h.visible_texts().iter().any(|t| t == &newest_expected)
    });

    let updated_grid_node = find_node_by_a11y(
        harness.window(),
        accesskit::Role::Grid,
        "Live force orders from Binance, OKX",
    )
    .expect("updated grid a11y node");
    let grid_rect = harness.rect_of(updated_grid_node.id);
    let cx = grid_rect.origin.x.value() + grid_rect.size.width.value() * 0.5;
    let cy = grid_rect.origin.y.value() + grid_rect.size.height.value() * 0.5;
    harness.wheel_px(cx, cy, 0.0, 20_000.0, Modifiers::empty());
    harness.pump_frames(3, 16.6);

    let oldest_kept = format!("{}.00", 70000 + 11);
    let dropped_oldest = format!("{}.00", 70000 + 10);
    assert_contains_text(harness.window(), &oldest_kept);
    assert_not_contains_text(harness.window(), &dropped_oldest);
    assert_not_contains_text(harness.window(), "65432.10");

    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(120).idle);
}

#[test]
fn stream_error_resilience_total_failure_retry_and_partial_venue_isolation() {
    let rig_slot: Arc<Mutex<Option<Arc<FakeForceOrderRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let btc_key_slot: Arc<Mutex<Option<ListingKey>>> = Arc::new(Mutex::new(None));
    let btc_key_init = Arc::clone(&btc_key_slot);

    let mut harness = WidgetTestHarness::for_widget::<ForceOrderWidget>(
        ForceOrderConfig,
        move |_rt, services, _host| {
            let rig = Arc::new(FakeForceOrderRig::new());
            let btc = binance_perp_entry(
                &rig.binance_perp_route,
                "BTC",
                "USDT",
                "BTCUSDT",
                "0.01",
                "0.001",
            );
            *btc_key_init.lock() = Some(btc.key.clone());
            rig.set_subscribe_err(rig.binance_perp_route.clone(), MarketError::ServiceClosed);
            rig.load_binance(vec![btc]);
            register_rig(services, &rig);
            *rig_init.lock() = Some(rig);
        },
    );

    let rig = rig_slot.lock().clone().expect("rig");
    let btc_key = btc_key_slot.lock().clone().expect("btc key");

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Binance · Perp") && t.contains("service is closed"))
    });
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Retry");
    assert_no_visible_text_overlap(harness.window());

    let sub_before_retry = rig.subscribe_count(&rig.binance_perp_route);
    rig.clear_subscribe_err(&rig.binance_perp_route);
    harness.click_a11y(accesskit::Role::Button, "Retry");

    harness.pump_until(Duration::from_secs(3), |h| {
        rig.subscribe_count(&rig.binance_perp_route) > sub_before_retry
            && h.visible_texts().iter().any(|t| t.contains("No data"))
    });

    rig.push_force_order(
        &rig.binance_perp_route,
        &btc_key,
        PositionSide::Long,
        "61000.00",
        "0.750",
        1_700_000_100_000,
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("61000.00"))
    });

    let eth = okx_swap_entry(
        &rig.okx_swap_route,
        "ETH",
        "USDT",
        "ETH-USDT-SWAP",
        "0.01",
        "0.01",
    );
    let eth_key = eth.key.clone();
    rig.load_okx(vec![eth]);
    harness.bump_catalog();
    harness.pump_until(Duration::from_secs(3), |_| {
        rig.has_channel(&rig.okx_swap_route)
    });

    rig.push_force_order(
        &rig.okx_swap_route,
        &eth_key,
        PositionSide::Short,
        "3100.50",
        "4.00",
        1_700_000_101_000,
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("3100.50"))
    });

    let binance_subs_before_partial = rig.subscribe_count(&rig.binance_perp_route);
    let okx_subs_before_partial = rig.subscribe_count(&rig.okx_swap_route);
    rig.close_stream(&rig.okx_swap_route, StreamCloseReason::ServiceClosed);

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("OKX · Swap") && t.contains("service is closed"))
    });
    assert_has_a11y_role(harness.window(), accesskit::Role::Alert, "OKX · Swap");
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Retry");
    assert_contains_text(harness.window(), "61000.00");
    assert_contains_text(harness.window(), "3100.50");

    rig.push_force_order(
        &rig.binance_perp_route,
        &btc_key,
        PositionSide::Long,
        "62222.25",
        "1.500",
        1_700_000_102_000,
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("62222.25"))
    });
    assert_no_visible_text_overlap(harness.window());

    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(3), |h| {
        rig.subscribe_count(&rig.okx_swap_route) > okx_subs_before_partial
            && !h
                .visible_texts()
                .iter()
                .any(|t| t.contains("service is closed"))
    });
    assert_eq!(
        rig.subscribe_count(&rig.binance_perp_route),
        binance_subs_before_partial
    );

    rig.push_force_order(
        &rig.okx_swap_route,
        &eth_key,
        PositionSide::Short,
        "3222.75",
        "6.50",
        1_700_000_103_000,
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("3222.75"))
    });

    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(120).idle);
}

#[test]
fn virtualized_wheel_scrolling_pointer_hover_and_row_selection() {
    let rig_slot: Arc<Mutex<Option<Arc<FakeForceOrderRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let btc_key_slot: Arc<Mutex<Option<ListingKey>>> = Arc::new(Mutex::new(None));
    let btc_key_init = Arc::clone(&btc_key_slot);

    let mut harness = WidgetTestHarness::for_widget::<ForceOrderWidget>(
        ForceOrderConfig,
        move |_rt, services, _host| {
            let rig = Arc::new(FakeForceOrderRig::new());
            let btc = binance_perp_entry(
                &rig.binance_perp_route,
                "BTC",
                "USDT",
                "BTCUSDT",
                "0.01",
                "0.001",
            );
            *btc_key_init.lock() = Some(btc.key.clone());
            rig.load_binance(vec![btc]);
            register_rig(services, &rig);
            *rig_init.lock() = Some(rig);
        },
    );

    let rig = rig_slot.lock().clone().expect("rig");
    let btc_key = btc_key_slot.lock().clone().expect("btc key");

    harness.pump_until(Duration::from_secs(3), |_| {
        rig.has_channel(&rig.binance_perp_route)
    });

    for i in 1..=60 {
        let price = format!("{}.00", 50000 + i);
        rig.push_force_order(
            &rig.binance_perp_route,
            &btc_key,
            if i % 2 == 0 {
                PositionSide::Long
            } else {
                PositionSide::Short
            },
            &price,
            "1.000",
            1_700_000_200_000 + (i as i64) * 500,
        );
    }

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "50060.00")
    });
    assert_not_contains_text(harness.window(), "50001.00");
    assert!(harness.pump_until_idle(120).idle);

    let grid_node = find_node_by_a11y(
        harness.window(),
        accesskit::Role::Grid,
        "Live force orders from Binance, OKX",
    )
    .expect("grid node");
    let grid_rect = harness.rect_of(grid_node.id);
    let cx = grid_rect.origin.x.value() + grid_rect.size.width.value() * 0.5;
    let cy = grid_rect.origin.y.value() + grid_rect.size.height.value() * 0.5;

    let before_scroll = harness.readback();
    harness.wheel_px(cx, cy, 0.0, 900.0, Modifiers::empty());
    harness.pump_frames(3, 16.6);
    assert_not_contains_text(harness.window(), "50060.00");
    let after_scroll = harness.readback();
    assert_region_changed(&before_scroll, &after_scroll, grid_rect, 0.005);

    harness.wheel_px(cx, cy, 0.0, -1500.0, Modifiers::empty());
    harness.pump_frames(3, 16.6);
    assert_contains_text(harness.window(), "50060.00");
    assert!(harness.pump_until_idle(120).idle);

    let row0 = find_node_by_a11y(harness.window(), accesskit::Role::Row, "row 0").expect("row 0");
    let row0_rect = harness.rect_of(row0.id);
    let row0_cx = row0_rect.origin.x.value() + row0_rect.size.width.value() * 0.5;
    let row0_cy = row0_rect.origin.y.value() + row0_rect.size.height.value() * 0.5;

    let before_hover = harness.readback();
    harness.hover(row0_cx, row0_cy);
    harness.pump_frames(2, 16.6);
    let after_hover = harness.readback();
    assert_region_changed(&before_hover, &after_hover, row0_rect, 0.01);

    harness.click(row0_cx, row0_cy);
    harness.pump_frames(2, 16.6);
    let after_select = harness.readback();
    assert_region_changed(&after_hover, &after_select, row0_rect, 0.01);

    harness.click(row0_cx, row0_cy);
    harness.pump_frames(2, 16.6);
    let after_deselect = harness.readback();
    assert_region_changed(&after_select, &after_deselect, row0_rect, 0.01);

    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(120).idle);
}

#[test]
fn timezone_market_color_scheme_warm_cache_and_standard_ui_gates() {
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<ForceOrderWidget>()
        .expect("register force_order");

    let ws_a = WorkspaceId::generate();
    let ws_b = WorkspaceId::generate();
    let pane_a = PaneId::generate();
    let encoded_cfg = VersionedWidgetConfig::encode(&ForceOrderConfig).expect("encode config");

    let document = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_a.clone()),
        entries: vec![
            WorkspaceEntry {
                id: ws_a.clone(),
                name: SmolStr::new_static("Liquidations"),
                layout: WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: pane_a.clone(),
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new_static("kytrix.force_order"),
                            config: Some(encoded_cfg),
                        },
                        follow_group: None,
                    },
                },
            },
            WorkspaceEntry {
                id: ws_b.clone(),
                name: SmolStr::new_static("Other"),
                layout: WorkspaceLayout::single_empty_pane(),
            },
        ],
        widget_defaults: Default::default(),
    };

    let rig_slot: Arc<Mutex<Option<Arc<FakeForceOrderRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let keys_slot: Arc<Mutex<Option<(ListingKey, ListingKey)>>> = Arc::new(Mutex::new(None));
    let keys_init = Arc::clone(&keys_slot);

    let mut harness = WidgetTestHarness::for_workspace(
        registry,
        document,
        LogicalSize::new(px(1280.0), px(800.0)),
        HeadlessBackend::WgpuAuto,
        move |_rt, services, _host| {
            let rig = Arc::new(FakeForceOrderRig::new());
            let btc = binance_perp_entry(
                &rig.binance_perp_route,
                "BTC",
                "USDT",
                "BTCUSDT",
                "0.01",
                "0.001",
            );
            let eth = okx_swap_entry(
                &rig.okx_swap_route,
                "ETH",
                "USDT",
                "ETH-USDT-SWAP",
                "0.01",
                "0.01",
            );
            *keys_init.lock() = Some((btc.key.clone(), eth.key.clone()));
            rig.load_binance(vec![btc]);
            rig.load_okx(vec![eth]);
            register_rig(services, &rig);
            *rig_init.lock() = Some(rig);
        },
    );

    let rig = rig_slot.lock().clone().expect("rig");
    let (btc_key, eth_key) = keys_slot.lock().clone().expect("listing keys");

    harness.pump_until(Duration::from_secs(3), |_| {
        rig.has_channel(&rig.binance_perp_route) && rig.has_channel(&rig.okx_swap_route)
    });

    rig.push_force_order(
        &rig.binance_perp_route,
        &btc_key,
        PositionSide::Long,
        "68000.50",
        "2.500",
        1_700_000_000_123,
    );
    rig.push_force_order(
        &rig.okx_swap_route,
        &eth_key,
        PositionSide::Short,
        "3600.25",
        "15.00",
        1_700_000_001_456,
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        let texts = h.visible_texts();
        texts.iter().any(|t| t == "22:13:20.123") && texts.iter().any(|t| t == "22:13:21.456")
    });
    assert!(harness.pump_until_idle(120).idle);

    harness.set_time_zone(UtcOffset::from_hms(8, 0, 0).expect("utc+8"));
    assert_contains_text(harness.window(), "06:13:20.123");
    assert_contains_text(harness.window(), "06:13:21.456");
    assert_not_contains_text(harness.window(), "22:13:20.123");
    harness.set_time_zone(UtcOffset::UTC);
    assert_contains_text(harness.window(), "22:13:20.123");

    let intl_theme = harness.host.current_theme(harness.headless.reactive());
    let btc_pair_node = find_node_by_text(harness.window(), "BTC").expect("btc pair node");
    let eth_pair_node = find_node_by_text(harness.window(), "ETH").expect("eth pair node");
    let text_color_of = |w: &ui::app::Window, id: ui::tree::NodeId| {
        w.text_content(id)
            .and_then(|c| c.style_override.as_ref())
            .map(|s| s.color)
            .expect("text style color")
    };
    assert_eq!(
        text_color_of(harness.window(), btc_pair_node.id),
        intl_theme.palette.market_up
    );
    assert_eq!(
        text_color_of(harness.window(), eth_pair_node.id),
        intl_theme.palette.market_down
    );

    let pane_node = harness
        .manager
        .stage()
        .pane_container(&pane_a)
        .expect("pane container");
    let pane_rect = harness.rect_of(pane_node);
    let before_scheme_swap = harness.readback();

    {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("window");
        let mut cfg = harness.host.theme.get_untracked(reactive).config;
        cfg.market_scheme = MarketColorScheme::Asia;
        harness.host.theme.set_config(reactive, cfg);
        harness
            .manager
            .refresh_theme_or_locale(window, reactive, &harness.host);
    }
    harness.pump_frame(16.6);

    let asia_theme = harness.host.current_theme(harness.headless.reactive());
    assert_ne!(asia_theme.palette.market_up, intl_theme.palette.market_up);
    let btc_asia = find_node_by_text(harness.window(), "BTC").expect("btc asia");
    let eth_asia = find_node_by_text(harness.window(), "ETH").expect("eth asia");
    assert_eq!(
        text_color_of(harness.window(), btc_asia.id),
        asia_theme.palette.market_up
    );
    assert_eq!(
        text_color_of(harness.window(), eth_asia.id),
        asia_theme.palette.market_down
    );
    let after_scheme_swap = harness.readback();
    assert_region_changed(&before_scheme_swap, &after_scheme_swap, pane_rect, 0.0005);

    {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("window");
        let mut cfg = harness.host.theme.get_untracked(reactive).config;
        cfg.market_scheme = MarketColorScheme::International;
        harness.host.theme.set_config(reactive, cfg);
        harness
            .manager
            .refresh_theme_or_locale(window, reactive, &harness.host);
    }
    harness.pump_frame(16.6);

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
    assert_not_contains_text(harness.window(), "68000.50");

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

    assert_contains_text(harness.window(), "68000.50");
    assert_contains_text(harness.window(), "3600.25");
    assert!(harness.pump_until_idle(120).idle);

    harness.set_language(Locale::ZhCn);
    assert_contains_text(harness.window(), "路由");
    assert_contains_text(harness.window(), "交易对");
    assert_contains_text(harness.window(), "价格");
    assert_contains_text(harness.window(), "数量");
    assert_contains_text(harness.window(), "时间");
    assert_contains_text(harness.window(), "币安");
    assert_contains_text(harness.window(), "欧易");
    assert_no_visible_text_overlap(harness.window());
    harness.set_language(Locale::En);

    harness.run_standard_ui_gates();

    let pane_node = harness
        .manager
        .stage()
        .pane_container(&pane_a)
        .expect("pane container");
    let pane_rect = harness.rect_of(pane_node);
    assert_region_non_uniform(&harness.readback(), pane_rect);

    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Grid,
        "Live force orders from Binance, OKX",
    );
    assert_has_a11y_role(harness.window(), accesskit::Role::Row, "row 0");

    harness.set_reduce_motion(true);
    rig.push_force_order(
        &rig.binance_perp_route,
        &btc_key,
        PositionSide::Long,
        "69000.00",
        "3.000",
        1_700_000_005_000,
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "69000.00")
    });
    assert!(harness.pump_until_idle(10).idle);

    harness.set_reduce_motion(false);
    rig.push_force_order(
        &rig.okx_swap_route,
        &eth_key,
        PositionSide::Short,
        "3700.00",
        "8.00",
        1_700_000_006_000,
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "3700.00")
    });
    assert!(harness.pump_until_idle(120).idle);
}
