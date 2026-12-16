use std::{sync::Arc, time::Duration};

use ahash::AHashMap;
use data_core::{
    BoxFuture, DataStream, Decimal, StreamCloseReason, StreamProducer, UnixMillis,
    data_stream_channel, parse_decimal,
};
use i18n::Locale;
use market_model::{
    Adjustment, BINANCE_SPOT, BINANCE_USD_M_PERP, Candle, CandleQuery, CapabilityId, CapabilitySet,
    CatalogReader, CatalogSnapshot, ForceOrder, HYPERLIQUID_CORE_PERP, Instrument, ListingInfo,
    ListingKey, ListingStatus, LongShortRatioPoint, MarketDataSource, MarketError, MarketTrade,
    OKX_SWAP, OpenInterestPoint, OrderBookSnapshot, OrderBookUpdate, PositionSide,
    PredictionEventDetail, PredictionEventRef, PredictionEventsPage, PredictionEventsQuery,
    PredictionLegRef, PredictionOrderBook, PredictionOrderBookUpdate, PredictionRange,
    PredictionSeries, QuantityKind, ScopeDescriptor, StatsQuery, TakerVolumePoint, Ticker,
    TimeFrame, VenueId, VenueRoute, test_support::FakeMarketHub,
};
use parking_lot::Mutex;
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use tokio::sync::watch;
use ui::{
    chart::ChartLayer,
    event::{InputKind, KeyCode, Modifiers, PointerButton},
    headless::HeadlessBackend,
    kit::icon::IconName,
    math::{CornerRadii, LogicalPoint, LogicalSize, px},
    text::shaper::TextAlign,
    theme::MarketColorScheme,
    tree::NodeId,
};
use widget::{
    prelude::*,
    test_support::{
        WidgetTestHarness, assert_contained_within, assert_contains_text, assert_has_a11y_role,
        assert_no_visible_text_overlap, assert_not_blank, assert_not_contains_text,
        find_node_by_a11y, find_node_by_text,
    },
};
use widget_liquidations::{
    AlertToneKind, AudioMinNotional, CascadeSoundThrottle, DefaultLiquidationsSoundPlayer,
    LiquidationTier, LiquidationsConfig, LiquidationsDisplayMode, LiquidationsEngine,
    LiquidationsSoundPlayer, LiquidationsSoundPlayerHandle, LiquidationsWidget, MAX_RAW_ORDERS,
    MinNotionalFilter, NORMAL_SOUND_THROTTLE, StatsTimeWindow, StreamLane, SymbolPickerModel,
    SymbolPickerSide, UnifiedWidthTier, WHALE_SOUND_THROTTLE,
    engine::{VenueMask, normalize_order_quantities},
    filter_control_height,
    format::{
        format_order_base_qty, format_order_price, format_time_ms, format_time_sec,
        format_usd_notional_compact, format_usd_notional_exact,
    },
};

const PERP_CAPS: CapabilitySet = CapabilitySet::EMPTY
    .with(CapabilityId::ForceOrder)
    .with(CapabilityId::Tickers)
    .with(CapabilityId::AllTickers);

const SPOT_CAPS: CapabilitySet = CapabilitySet::EMPTY
    .with(CapabilityId::Tickers)
    .with(CapabilityId::AllTickers);

fn dec(s: &str) -> Decimal {
    parse_decimal(s).expect("valid decimal")
}

fn ts(ms: i64) -> UnixMillis {
    UnixMillis::new(ms).expect("valid ts")
}

fn sym(s: &str) -> SmolStr {
    SmolStr::new(s)
}

#[derive(Default)]
struct SpySoundPlayer {
    played: Mutex<Vec<AlertToneKind>>,
}

impl SpySoundPlayer {
    fn snapshot(&self) -> Vec<AlertToneKind> {
        self.played.lock().clone()
    }

    fn clear(&self) {
        self.played.lock().clear();
    }
}

impl LiquidationsSoundPlayer for SpySoundPlayer {
    fn play(&self, tone: AlertToneKind) {
        self.played.lock().push(tone);
    }
}

struct FakeLiquidationsRig {
    hub: FakeMarketHub,
    binance_perp_route: VenueRoute,
    binance_spot_route: VenueRoute,
    okx_swap_route: VenueRoute,
    hyperliquid_perp_route: VenueRoute,
    scopes: Mutex<Vec<ScopeDescriptor>>,
    listings: Mutex<Vec<ListingInfo>>,
    subscribe_errors: Mutex<AHashMap<VenueRoute, MarketError>>,
    producers: Mutex<AHashMap<VenueRoute, Vec<StreamProducer<ForceOrder>>>>,
    subscribe_counts: Mutex<AHashMap<VenueRoute, usize>>,
}

impl FakeLiquidationsRig {
    fn new() -> Self {
        Self {
            hub: FakeMarketHub::new(),
            binance_perp_route: VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP),
            binance_spot_route: VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT),
            okx_swap_route: VenueRoute::new_static(VenueId::Okx, OKX_SWAP),
            hyperliquid_perp_route: VenueRoute::new_static(
                VenueId::Hyperliquid,
                HYPERLIQUID_CORE_PERP,
            ),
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

    fn load_hyperliquid(&self, entries: Vec<ListingInfo>) {
        self.upsert_venue(
            VenueId::Hyperliquid,
            vec![ScopeDescriptor {
                route: self.hyperliquid_perp_route.clone(),
                capabilities: SPOT_CAPS,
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
            price: dec(price),
            quantity: dec(quantity),
            timestamp: ts(timestamp),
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

impl CatalogReader for FakeLiquidationsRig {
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

impl MarketDataSource for FakeLiquidationsRig {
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
    fn ticker(&self, l: ListingKey) -> BoxFuture<'_, Result<Ticker, MarketError>> {
        self.hub.ticker(l)
    }
    fn all_tickers(&self, r: VenueRoute) -> BoxFuture<'_, Result<Vec<Ticker>, MarketError>> {
        self.hub.all_tickers(r)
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

fn binance_perp_listing(
    symbol: &str,
    base: &str,
    quote: &str,
    price_tick: &str,
    qty_step: &str,
) -> ListingInfo {
    binance_perp_listing_with_status(
        symbol,
        base,
        quote,
        price_tick,
        qty_step,
        ListingStatus::Trading,
    )
}

fn binance_perp_listing_with_status(
    symbol: &str,
    base: &str,
    quote: &str,
    price_tick: &str,
    qty_step: &str,
    status: ListingStatus,
) -> ListingInfo {
    let route = VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP);
    let instrument = Instrument::Perpetual {
        base: SmolStr::new(base),
        quote: SmolStr::new(quote),
        settle: SmolStr::new(quote),
    };
    ListingInfo {
        key: instrument.listing_key(route),
        instrument,
        status,
        description: None,
        native_symbol: SmolStr::new(symbol),
        price_tick: dec(price_tick),
        qty_step: dec(qty_step),
        contract_size: None,
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: PERP_CAPS,
    }
}

fn okx_linear_swap_listing(
    inst_id: &str,
    base: &str,
    quote: &str,
    price_tick: &str,
    qty_step: &str,
    ct_val: &str,
) -> ListingInfo {
    okx_linear_swap_listing_with_status(
        inst_id,
        base,
        quote,
        price_tick,
        qty_step,
        ct_val,
        ListingStatus::Trading,
    )
}

fn okx_linear_swap_listing_with_status(
    inst_id: &str,
    base: &str,
    quote: &str,
    price_tick: &str,
    qty_step: &str,
    ct_val: &str,
    status: ListingStatus,
) -> ListingInfo {
    let route = VenueRoute::new_static(VenueId::Okx, OKX_SWAP);
    let instrument = Instrument::Perpetual {
        base: SmolStr::new(base),
        quote: SmolStr::new(quote),
        settle: SmolStr::new(quote),
    };
    ListingInfo {
        key: instrument.listing_key(route),
        instrument,
        status,
        description: None,
        native_symbol: SmolStr::new(inst_id),
        price_tick: dec(price_tick),
        qty_step: dec(qty_step),
        contract_size: Some(dec(ct_val)),
        quantity_kind: QuantityKind::Contracts,
        capabilities: PERP_CAPS,
    }
}

fn okx_inverse_swap_listing(
    inst_id: &str,
    base: &str,
    quote: &str,
    price_tick: &str,
    qty_step: &str,
    ct_val: &str,
) -> ListingInfo {
    let route = VenueRoute::new_static(VenueId::Okx, OKX_SWAP);
    let instrument = Instrument::Perpetual {
        base: SmolStr::new(base),
        quote: SmolStr::new(quote),
        settle: SmolStr::new(base),
    };
    ListingInfo {
        key: instrument.listing_key(route),
        instrument,
        status: ListingStatus::Trading,
        description: None,
        native_symbol: SmolStr::new(inst_id),
        price_tick: dec(price_tick),
        qty_step: dec(qty_step),
        contract_size: Some(dec(ct_val)),
        quantity_kind: QuantityKind::Contracts,
        capabilities: PERP_CAPS,
    }
}

fn binance_spot_listing(symbol: &str, base: &str, quote: &str) -> ListingInfo {
    let route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let instrument = Instrument::Spot {
        base: SmolStr::new(base),
        quote: SmolStr::new(quote),
        disambiguator: None,
    };
    ListingInfo {
        key: instrument.listing_key(route),
        instrument,
        status: ListingStatus::Trading,
        description: None,
        native_symbol: SmolStr::new(symbol),
        price_tick: dec("0.01"),
        qty_step: dec("0.001"),
        contract_size: None,
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: SPOT_CAPS,
    }
}

fn hyperliquid_perp_listing(coin: &str) -> ListingInfo {
    let route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
    let instrument = Instrument::Perpetual {
        base: SmolStr::new(coin),
        quote: SmolStr::new_static("USDC"),
        settle: SmolStr::new_static("USDC"),
    };
    ListingInfo {
        key: instrument.listing_key(route),
        instrument,
        status: ListingStatus::Trading,
        description: None,
        native_symbol: SmolStr::new(coin),
        price_tick: dec("0.01"),
        qty_step: dec("0.001"),
        contract_size: None,
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: SPOT_CAPS,
    }
}

fn make_harness(
    rig: Arc<FakeLiquidationsRig>,
    sound: Option<Arc<SpySoundPlayer>>,
    config: LiquidationsConfig,
    size: (f32, f32),
) -> WidgetTestHarness {
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<LiquidationsWidget>()
        .expect("register force_order");
    let pane_id = PaneId::generate();
    let pane = PaneSpec {
        id: pane_id,
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new(LiquidationsWidget::DESCRIPTOR.id.as_str()),
            config: Some(VersionedWidgetConfig::encode(&config).expect("encode config")),
        },
        follow_group: None,
    };
    let ws_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("LiquidationsTest"),
            layout: WorkspaceLayout::Pane { pane },
        }],
        widget_defaults: Default::default(),
    };
    WidgetTestHarness::for_workspace(
        registry,
        doc,
        LogicalSize::new(px(size.0), px(size.1)),
        HeadlessBackend::Auto,
        move |_, services, _| {
            services.insert::<dyn CatalogReader>(Arc::clone(&rig) as Arc<dyn CatalogReader>);
            services.insert::<dyn MarketDataSource>(Arc::clone(&rig) as Arc<dyn MarketDataSource>);
            if let Some(spy) = &sound {
                services.insert(Arc::new(LiquidationsSoundPlayerHandle::from_arc(
                    Arc::clone(spy) as Arc<dyn LiquidationsSoundPlayer>,
                )));
            }
        },
    )
}

fn widget_ref(h: &WidgetTestHarness) -> &LiquidationsWidget {
    h.manager
        .stage()
        .pane_widget_ref::<LiquidationsWidget>(&h.primary_pane)
        .expect("force_order widget mounted")
}

fn right_click(h: &mut WidgetTestHarness, x: f32, y: f32) {
    let pos = LogicalPoint::new(px(x), px(y));
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: pos,
            modifiers: Modifiers::empty(),
        },
    );
    h.headless.inject_input(
        h.win,
        InputKind::PointerDown {
            position: pos,
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
        },
    );
    h.headless.inject_input(
        h.win,
        InputKind::PointerUp {
            position: pos,
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_frame(16.6);
}

fn open_filter_popover(h: &mut WidgetTestHarness) {
    let btn = widget_ref(h).filter_btn_node();
    h.click_node(btn);
    h.pump_until_idle(40);
    assert!(widget_ref(h).is_filter_popup_open());
}

fn open_symbol_picker_from_toolbar(h: &mut WidgetTestHarness) {
    open_filter_popover(h);
    let sel_btn = widget_ref(h)
        .filter_popover_select_symbols_btn()
        .expect("select symbols btn");
    h.click_node(sel_btn);
    h.pump_until_idle(40);
    assert!(widget_ref(h).symbol_picker().is_some());
    assert!(!widget_ref(h).is_filter_popup_open());
}

fn is_descendant(window: &ui::app::Window, mut node: NodeId, ancestor: NodeId) -> bool {
    loop {
        if node == ancestor {
            return true;
        }
        let Some(parent) = window.parent(node) else {
            return false;
        };
        node = parent;
    }
}

#[test]
fn engine_normalizes_base_linear_inverse_and_quote_quantities() {
    let mut engine = LiquidationsEngine::new();
    let bin_btc = binance_perp_listing("BTCUSDT", "BTC", "USDT", "0.1", "0.001");
    let okx_lin = okx_linear_swap_listing("BTC-USDT-SWAP", "BTC", "USDT", "0.1", "1", "0.01");
    let okx_inv = okx_inverse_swap_listing("BTC-USD-SWAP", "BTC", "USD", "0.1", "1", "100");
    let mut quote_info = binance_perp_listing("ETHUSDT", "ETH", "USDT", "0.01", "1");
    quote_info.quantity_kind = QuantityKind::QuoteNotional;

    let id_bin = engine.intern_listing(&bin_btc);
    let id_lin = engine.intern_listing(&okx_lin);
    let id_inv = engine.intern_listing(&okx_inv);
    let id_q = engine.intern_listing(&quote_info);

    let (b_qty, b_notional, _) =
        normalize_order_quantities(dec("50000"), dec("2.5"), engine.listing(id_bin).unwrap());
    assert_eq!(b_qty, dec("2.5"));
    assert_eq!(b_notional, dec("125000"));

    let (l_qty, l_notional, _) =
        normalize_order_quantities(dec("50000"), dec("250"), engine.listing(id_lin).unwrap());
    assert_eq!(l_qty, dec("2.50"));
    assert_eq!(l_notional, dec("125000.00"));

    let (i_qty, i_notional, _) =
        normalize_order_quantities(dec("50000"), dec("1250"), engine.listing(id_inv).unwrap());
    assert_eq!(i_notional, dec("125000"));
    assert_eq!(i_qty, dec("2.5"));

    let (q_qty, q_notional, _) =
        normalize_order_quantities(dec("2500"), dec("5000"), engine.listing(id_q).unwrap());
    assert_eq!(q_notional, dec("5000"));
    assert_eq!(q_qty, dec("2"));
}

#[test]
fn engine_preserves_raw_orders_without_aggregation_and_evicts_at_2k() {
    let mut engine = LiquidationsEngine::new();
    let bin_btc = binance_perp_listing("BTCUSDT", "BTC", "USDT", "0.1", "0.001");
    let _ = engine.intern_listing(&bin_btc);
    let mut flash = Vec::new();
    let mut audio = Vec::new();

    let identical: Vec<ForceOrder> = (0..5)
        .map(|_| ForceOrder {
            listing: bin_btc.key.clone(),
            position_side: PositionSide::Long,
            price: dec("60000.0"),
            quantity: dec("0.500"),
            timestamp: ts(1_700_000_000_000),
        })
        .collect();
    engine.ingest_live_batch(&identical, 0.0, &mut flash, &mut audio);
    assert_eq!(engine.raw_len(), 5);
    assert_eq!(engine.unified_rows().len(), 5);

    let batch: Vec<ForceOrder> = (1..=2_500_i64)
        .map(|i| ForceOrder {
            listing: bin_btc.key.clone(),
            position_side: if i % 2 == 0 {
                PositionSide::Short
            } else {
                PositionSide::Long
            },
            price: dec("60000.0"),
            quantity: dec("0.100"),
            timestamp: ts(1_700_000_000_000 + i * 10),
        })
        .collect();
    engine.ingest_live_batch(&batch, 1.0, &mut flash, &mut audio);
    assert_eq!(engine.raw_len(), MAX_RAW_ORDERS);
    assert_eq!(engine.unified_rows().len(), MAX_RAW_ORDERS);
    assert_eq!(
        engine.unified_rows().front().unwrap().timestamp,
        ts(1_700_000_000_000 + 2_500 * 10)
    );
    assert_eq!(
        engine.unified_rows().back().unwrap().timestamp,
        ts(1_700_000_000_000 + 501 * 10)
    );
}

#[test]
fn engine_hybrid_whale_tier_rules_and_rolling_window_stats_accuracy() {
    let mut engine = LiquidationsEngine::new();
    let bin_btc = binance_perp_listing("BTCUSDT", "BTC", "USDT", "0.1", "0.001");
    let okx_sol = okx_linear_swap_listing("SOL-USDT-SWAP", "SOL", "USDT", "0.01", "1", "1");
    let _ = engine.intern_listing(&bin_btc);
    let _ = engine.intern_listing(&okx_sol);

    let mut flash = Vec::new();
    let mut audio = Vec::new();
    let base_ts = 1_700_000_000_000_i64;

    let mut orders = Vec::new();
    for i in 0..20_i64 {
        orders.push(ForceOrder {
            listing: bin_btc.key.clone(),
            position_side: PositionSide::Long,
            price: dec("50000"),
            quantity: dec("0.200"),
            timestamp: ts(base_ts + i * 1_000),
        });
    }
    engine.ingest_live_batch(&orders, 0.0, &mut flash, &mut audio);
    let scale = engine.scale_metrics();
    assert!((scale.mean_notional - 10_000.0).abs() < 1.0);
    assert_eq!(scale.tier_for(45_000.0), LiquidationTier::Normal);
    assert_eq!(scale.tier_for(60_000.0), LiquidationTier::Large);
    assert_eq!(scale.tier_for(100_000.0), LiquidationTier::Large);
    assert_eq!(scale.tier_for(500_000.0), LiquidationTier::Whale);

    let mut engine2 = LiquidationsEngine::new();
    let _ = engine2.intern_listing(&bin_btc);
    let _ = engine2.intern_listing(&okx_sol);
    let t0 = 1_700_000_000_000_i64;
    let timed = vec![
        ForceOrder {
            listing: bin_btc.key.clone(),
            position_side: PositionSide::Short,
            price: dec("10000"),
            quantity: dec("1"),
            timestamp: ts(t0),
        },
        ForceOrder {
            listing: bin_btc.key.clone(),
            position_side: PositionSide::Long,
            price: dec("20000"),
            quantity: dec("1"),
            timestamp: ts(t0 + 60 * 60_000),
        },
        ForceOrder {
            listing: okx_sol.key.clone(),
            position_side: PositionSide::Short,
            price: dec("100"),
            quantity: dec("300"),
            timestamp: ts(t0 + 80 * 60_000),
        },
        ForceOrder {
            listing: bin_btc.key.clone(),
            position_side: PositionSide::Long,
            price: dec("40000"),
            quantity: dec("1"),
            timestamp: ts(t0 + 88 * 60_000),
        },
    ];
    engine2.ingest_live_batch(&timed, 10.0, &mut flash, &mut audio);

    let w5 = engine2.window_summary(StatsTimeWindow::Minute5);
    assert!((w5.short_usd - 0.0).abs() < 1e-3);
    assert!((w5.long_usd - 40_000.0).abs() < 1e-3);

    let w15 = engine2.window_summary(StatsTimeWindow::Minute15);
    assert!((w15.short_usd - 30_000.0).abs() < 1e-3);
    assert!((w15.long_usd - 40_000.0).abs() < 1e-3);

    let w1h = engine2.window_summary(StatsTimeWindow::Hour1);
    assert!((w1h.short_usd - 30_000.0).abs() < 1e-3);
    assert!((w1h.long_usd - 60_000.0).abs() < 1e-3);

    let wall = engine2.window_summary(StatsTimeWindow::All);
    assert!((wall.short_usd - 40_000.0).abs() < 1e-3);
    assert!((wall.long_usd - 60_000.0).abs() < 1e-3);

    engine2.apply_filters(&[VenueId::Binance], &[], MinNotionalFilter::All);
    let w15_only_bin = engine2.window_summary(StatsTimeWindow::Minute15);
    assert!((w15_only_bin.short_usd - 0.0).abs() < 1e-3);
    assert!((w15_only_bin.long_usd - 40_000.0).abs() < 1e-3);

    engine2.apply_filters(&[], &[sym("SOL/USDT:USDT")], MinNotionalFilter::All);
    let wall_sol = engine2.window_summary(StatsTimeWindow::All);
    assert!((wall_sol.short_usd - 30_000.0).abs() < 1e-3);
    assert!((wall_sol.long_usd - 0.0).abs() < 1e-3);

    let expired = engine2.advance_stats_clock(t0 + 96 * 60_000, StatsTimeWindow::Minute15);
    assert!(expired);
    let w15_after_expiry = engine2.window_summary(StatsTimeWindow::Minute15);
    assert!((w15_after_expiry.short_usd - 0.0).abs() < 1e-3);
}

#[test]
fn formatting_and_sound_throttle_helpers_behave_accurately() {
    assert_eq!(format_order_price(dec("68123.45"), Some(1)), "68123.5");
    assert_eq!(format_order_base_qty(dec("1.500"), Some(3)), "1.500");
    assert_eq!(format_usd_notional_compact(42.5), "$42.50");
    assert_eq!(format_usd_notional_compact(420.0), "$420");
    assert_eq!(format_usd_notional_compact(128_500.0), "$128.50K");
    assert_eq!(format_usd_notional_compact(2_450_000.0), "$2.45M");
    assert_eq!(format_usd_notional_exact(dec("128450.25")), "$128,450.25");

    let utc = UtcOffset::UTC;
    let t = ts(1_700_000_123_456);
    assert_eq!(format_time_sec(t, utc).len(), 8);
    assert_eq!(format_time_ms(t, utc).len(), 12);
    assert!(format_time_ms(t, utc).ends_with(".456"));

    let mut throttle = CascadeSoundThrottle::new();
    let t0 = std::time::Instant::now();
    assert!(throttle.allows(t0, AlertToneKind::ShortLiquidated));
    assert!(!throttle.allows(
        t0 + Duration::from_millis(100),
        AlertToneKind::ShortLiquidated
    ));
    assert!(throttle.allows(
        t0 + Duration::from_millis(100),
        AlertToneKind::LongLiquidated
    ));
    assert!(throttle.allows(t0 + Duration::from_millis(100), AlertToneKind::ShortWhale));
    assert!(!throttle.allows(t0 + Duration::from_millis(200), AlertToneKind::ShortWhale));
    assert!(throttle.allows(
        t0 + Duration::from_millis(100) + WHALE_SOUND_THROTTLE,
        AlertToneKind::ShortWhale
    ));
    assert!(throttle.allows(
        t0 + Duration::from_millis(100) + NORMAL_SOUND_THROTTLE,
        AlertToneKind::LongLiquidated
    ));

    let default_player = DefaultLiquidationsSoundPlayer::new();
    let _ = &default_player as &dyn LiquidationsSoundPlayer;
}

#[test]
fn config_roundtrip_and_descriptor_contract() {
    assert_eq!(
        LiquidationsWidget::DESCRIPTOR.instrument_role,
        InstrumentRole::None
    );
    assert_eq!(
        LiquidationsWidget::DESCRIPTOR.min_size,
        LogicalSize::new(px(320.0), px(220.0))
    );

    let default_cfg = LiquidationsConfig::default();
    assert_eq!(default_cfg.active_filter_count(), 0);
    assert!(!default_cfg.has_active_filters());

    let mut cfg = LiquidationsConfig {
        display_mode: LiquidationsDisplayMode::Split,
        selected_venues: vec![VenueId::Okx, VenueId::Binance, VenueId::Okx],
        selected_symbols: vec![
            sym(" ETH/USDT:USDT "),
            sym("   "),
            sym("BTC/USDT:USDT"),
            sym("ETH/USDT:USDT"),
            sym("SOL/USDC:USDC"),
            sym(" BTC/USDT:USDT"),
        ],
        min_notional: MinNotionalFilter::N50K,
        stats_window: StatsTimeWindow::Hour1,
        audio_enabled: true,
        audio_min_notional: AudioMinNotional::N500K,
    };
    cfg.normalize();
    assert_eq!(cfg.selected_venues, vec![VenueId::Binance, VenueId::Okx]);
    assert_eq!(
        cfg.selected_symbols,
        vec![
            sym("ETH/USDT:USDT"),
            sym("BTC/USDT:USDT"),
            sym("SOL/USDC:USDC"),
        ]
    );
    assert_eq!(cfg.active_filter_count(), 3);
    assert!(cfg.has_active_filters());

    let json = serde_json::to_string(&cfg).expect("serialize");
    let decoded: LiquidationsConfig = serde_json::from_str(&json).expect("deserialize");
    assert_eq!(decoded, cfg);

    let legacy_json =
        r#"{"excluded_venues":["okx"],"coin_filter":"BTC,ETH","min_notional":"n10_k"}"#;
    let legacy_decoded: LiquidationsConfig =
        serde_json::from_str(legacy_json).expect("deserialize legacy json");
    assert!(legacy_decoded.selected_venues.is_empty());
    assert!(legacy_decoded.selected_symbols.is_empty());
    assert_eq!(legacy_decoded.min_notional, MinNotionalFilter::N10K);
    assert_eq!(legacy_decoded.active_filter_count(), 1);
}

#[test]
fn catalog_perpetual_dedup_excludes_terminal_and_non_force_order() {
    let rig = Arc::new(FakeLiquidationsRig::new());
    let bin_btc_usdt = binance_perp_listing("BTCUSDT", "BTC", "USDT", "0.1", "0.001");
    let bin_btc_usdc = binance_perp_listing("BTCUSDC", "BTC", "USDC", "0.1", "0.001");
    let bin_expired = binance_perp_listing_with_status(
        "OLDUSDT",
        "OLD",
        "USDT",
        "0.1",
        "0.001",
        ListingStatus::Expired,
    );
    let bin_spot_doge = binance_spot_listing("DOGEUSDT", "DOGE", "USDT");
    let okx_btc_usdt = okx_linear_swap_listing("BTC-USDT-SWAP", "BTC", "USDT", "0.1", "1", "0.01");
    let okx_btc_usd = okx_inverse_swap_listing("BTC-USD-SWAP", "BTC", "USD", "0.1", "1", "100");
    let okx_settled = okx_linear_swap_listing_with_status(
        "SETTLED-USDT-SWAP",
        "SETTLED",
        "USDT",
        "0.1",
        "1",
        "1",
        ListingStatus::Settled,
    );
    let hl_hype = hyperliquid_perp_listing("HYPE");

    rig.load_binance_mixed_perp_and_spot(
        vec![bin_btc_usdt, bin_btc_usdc, bin_expired],
        vec![bin_spot_doge],
    );
    rig.load_okx(vec![okx_btc_usdt, okx_btc_usd, okx_settled]);
    rig.load_hyperliquid(vec![hl_hype]);

    let snap = rig.snapshot();
    let mut engine = LiquidationsEngine::new();
    let _ = engine.reconcile_catalog(&snap);

    assert_eq!(engine.available_venues(), &[VenueId::Binance, VenueId::Okx]);
    assert_eq!(
        engine.available_symbols_for_mask(VenueMask::ALL),
        vec![
            sym("BTC/USD:BTC"),
            sym("BTC/USDC:USDC"),
            sym("BTC/USDT:USDT"),
        ]
    );
    assert_eq!(
        engine.available_symbols_for_mask(VenueMask::from_selected(&[VenueId::Binance])),
        vec![sym("BTC/USDC:USDC"), sym("BTC/USDT:USDT")]
    );
    assert_eq!(
        engine.available_symbols_for_mask(VenueMask::from_selected(&[VenueId::Okx])),
        vec![sym("BTC/USD:BTC"), sym("BTC/USDT:USDT")]
    );
    assert!(engine.is_symbol_available_for_mask("BTC/USDT:USDT", VenueMask::ALL));
    assert!(!engine.is_symbol_available_for_mask("HYPE/USDC:USDC", VenueMask::ALL));
    assert!(!engine.is_symbol_available_for_mask("DOGE/USDT:USDT", VenueMask::ALL));
    assert!(!engine.is_symbol_available_for_mask("OLD/USDT:USDT", VenueMask::ALL));
    assert!(!engine.is_symbol_available_for_mask("SETTLED/USDT:USDT", VenueMask::ALL));
}

#[test]
fn symbol_picker_model_ordering_nucleo_silent_highlight_and_reconcile() {
    let available = vec![
        sym("SOL/USDT:USDT"),
        sym("BTC/USDT:USDT"),
        sym("BTC/USDC:USDC"),
        sym("ETH/USDT:USDT"),
        sym("BTC/USDT:USDT"),
    ];
    let initial = vec![
        sym(" ETH/USDT:USDT "),
        sym("   "),
        sym("OFFLINE/USDT:USDT"),
        sym("ETH/USDT:USDT"),
    ];
    let mut model = SymbolPickerModel::new(available, &initial);

    let visible_syms = |m: &SymbolPickerModel, side: SymbolPickerSide| -> Vec<SmolStr> {
        m.visible_ids(side)
            .iter()
            .map(|&id| m.entry(id).expect("entry").symbol.clone())
            .collect()
    };

    assert_eq!(
        visible_syms(&model, SymbolPickerSide::Selected),
        vec![sym("ETH/USDT:USDT"), sym("OFFLINE/USDT:USDT")]
    );
    assert_eq!(
        visible_syms(&model, SymbolPickerSide::Available),
        vec![
            sym("BTC/USDC:USDC"),
            sym("BTC/USDT:USDT"),
            sym("SOL/USDT:USDT"),
        ]
    );
    assert_eq!(model.highlighted(SymbolPickerSide::Selected), None);
    assert_eq!(model.highlighted(SymbolPickerSide::Available), None);
    assert!(!model.activate_highlighted(SymbolPickerSide::Available));
    assert!(!model.can_add_right_matches());

    assert!(model.set_query(SymbolPickerSide::Available, "btcusdt"));
    assert_eq!(model.highlighted(SymbolPickerSide::Available), None);
    assert!(model.can_add_right_matches());
    let right_fuzzy = visible_syms(&model, SymbolPickerSide::Available);
    assert_eq!(right_fuzzy.first(), Some(&sym("BTC/USDT:USDT")));

    assert!(model.set_query(SymbolPickerSide::Available, "btc usdc"));
    assert_eq!(
        visible_syms(&model, SymbolPickerSide::Available),
        vec![sym("BTC/USDC:USDC")]
    );

    assert_eq!(
        model.move_highlight(SymbolPickerSide::Available, 1),
        Some(0)
    );
    assert_eq!(
        model.move_highlight(SymbolPickerSide::Available, -1),
        Some(0)
    );
    assert!(model.activate_highlighted(SymbolPickerSide::Available));
    assert_eq!(model.highlighted(SymbolPickerSide::Available), None);
    assert_eq!(
        model.draft_selected(),
        vec![
            sym("BTC/USDC:USDC"),
            sym("ETH/USDT:USDT"),
            sym("OFFLINE/USDT:USDT"),
        ]
    );

    assert!(model.set_query(SymbolPickerSide::Available, "usdt"));
    assert!(model.can_add_right_matches());
    let top_match = visible_syms(&model, SymbolPickerSide::Available)[0].clone();
    assert!(model.add_all_right_matches());
    assert!(!model.can_add_right_matches());
    assert_eq!(model.draft_selected()[0], top_match);

    assert!(model.set_query(SymbolPickerSide::Selected, "offline"));
    assert!(model.set_query(SymbolPickerSide::Available, ""));
    let changed = model.reconcile_available(vec![
        sym("BTC/USDC:USDC"),
        sym("OFFLINE/USDT:USDT"),
        sym("SOL/USDT:USDT"),
    ]);
    assert!(changed);
    assert_eq!(model.query(SymbolPickerSide::Selected), "offline");
    assert_eq!(
        visible_syms(&model, SymbolPickerSide::Selected),
        vec![sym("OFFLINE/USDT:USDT")]
    );
    let off_id = model.visible_ids(SymbolPickerSide::Selected)[0];
    assert!(model.entry(off_id).expect("reconciled entry").available);
}

#[test]
fn right_alignment_unified_symbol_venue_icon_and_color_semantics() {
    let rig = Arc::new(FakeLiquidationsRig::new());
    let bin_btc = binance_perp_listing("BTCUSDT", "BTC", "USDT", "0.1", "0.001");
    let okx_btc_inv = okx_inverse_swap_listing("BTC-USD-SWAP", "BTC", "USD", "0.1", "1", "100");
    rig.load_binance(vec![bin_btc.clone()]);
    rig.load_okx(vec![okx_btc_inv.clone()]);

    let mut h = make_harness(
        Arc::clone(&rig),
        None,
        LiquidationsConfig::default(),
        (760.0, 520.0),
    );
    h.pump_until(Duration::from_secs(3), |_| {
        rig.has_channel(&rig.binance_perp_route) && rig.has_channel(&rig.okx_swap_route)
    });

    rig.push_force_order(
        &rig.binance_perp_route,
        &bin_btc.key,
        PositionSide::Short,
        "68000.0",
        "2.000",
        1_700_000_001_000,
    );
    rig.push_force_order(
        &rig.okx_swap_route,
        &okx_btc_inv.key,
        PositionSide::Long,
        "67500.0",
        "1350",
        1_700_000_002_000,
    );

    h.pump_until(Duration::from_secs(3), |harness| {
        let texts = harness.visible_texts();
        texts.iter().any(|t| t.contains("BTC/USDT:USDT"))
            && texts.iter().any(|t| t.contains("BTC/USD:BTC"))
    });
    h.pump_until_idle(60);

    let img = h.readback();
    assert_not_blank(&img);
    assert_no_visible_text_overlap(h.window());
    assert_not_contains_text(h.window(), "Binance · Perp");
    assert_not_contains_text(h.window(), "OKX · Swap");
    assert_contains_text(h.window(), "BTC/USDT:USDT");
    assert_contains_text(h.window(), "BTC/USD:BTC");
    assert_contains_text(h.window(), "$135.00K");
    assert_contains_text(h.window(), "$136.00K");

    let w = widget_ref(&h);
    assert_eq!(w.width_tier(), UnifiedWidthTier::Wide);
    let body_root = w.body_root_node();
    let (_, h_price, h_qty, h_notional, h_time) = w.single_header_nodes();
    let (_, c_price, c_qty, c_notional, c_time) = w.lane_row_cells(StreamLane::Primary, 0).unwrap();

    for (hdr, cell) in [
        (h_price, c_price),
        (h_qty, c_qty),
        (h_notional, c_notional),
        (h_time, c_time),
    ] {
        let hr = h.rect_of(hdr);
        let cr = h.rect_of(cell);
        assert_contained_within(h.window(), cell, body_root, 1.0);
        let h_right = hr.origin.x.value() + hr.size.width.value();
        let c_right = cr.origin.x.value() + cr.size.width.value();
        assert!(
            (h_right - c_right).abs() <= 1.0,
            "right edge mismatch: hdr={h_right} cell={c_right}"
        );
        let tc = h.window().text_content(cell).expect("cell text");
        assert_eq!(tc.style_override.as_ref().unwrap().align, TextAlign::End);
    }

    let icon0 = h
        .window()
        .image_content(w.lane_row_venue_icon(StreamLane::Primary, 0).unwrap())
        .unwrap();
    let icon1 = h
        .window()
        .image_content(w.lane_row_venue_icon(StreamLane::Primary, 1).unwrap())
        .unwrap();
    assert_eq!(icon0.resource_id, IconName::BrandOkx.resource_id());
    assert_eq!(icon1.resource_id, IconName::BrandBinance.resource_id());

    for scheme in [MarketColorScheme::International, MarketColorScheme::Asia] {
        h.set_market_scheme(scheme);
        h.pump_until_idle(40);
        let theme = {
            let (_, reactive) = h.headless.window_and_reactive_mut(h.win).unwrap();
            h.host.current_theme(reactive)
        };
        let w = widget_ref(&h);
        let (_, long_price_node, _, _, _) = w.lane_row_cells(StreamLane::Primary, 0).unwrap();
        let (_, short_price_node, _, _, _) = w.lane_row_cells(StreamLane::Primary, 1).unwrap();
        let long_col = h
            .window()
            .text_content(long_price_node)
            .unwrap()
            .style_override
            .as_ref()
            .unwrap()
            .color;
        let short_col = h
            .window()
            .text_content(short_price_node)
            .unwrap()
            .style_override
            .as_ref()
            .unwrap()
            .color;
        assert_eq!(short_col, theme.market_color(true));
        assert_eq!(long_col, theme.market_color(false));
    }

    h.resize(340.0, 480.0);
    h.pump_until_idle(40);
    assert_eq!(widget_ref(&h).width_tier(), UnifiedWidthTier::Narrow);
    assert_no_visible_text_overlap(h.window());
}

#[test]
fn display_modes_split_lanes_and_responsive_collapse() {
    let rig = Arc::new(FakeLiquidationsRig::new());
    let bin_btc = binance_perp_listing("BTCUSDT", "BTC", "USDT", "0.1", "0.001");
    let bin_eth = binance_perp_listing("ETHUSDT", "ETH", "USDT", "0.01", "0.01");
    rig.load_binance(vec![bin_btc.clone(), bin_eth.clone()]);

    let mut h = make_harness(
        Arc::clone(&rig),
        None,
        LiquidationsConfig::default(),
        (680.0, 500.0),
    );
    h.pump_until(Duration::from_secs(3), |_| {
        rig.has_channel(&rig.binance_perp_route)
    });

    rig.push_force_order(
        &rig.binance_perp_route,
        &bin_btc.key,
        PositionSide::Short,
        "68000.0",
        "1.000",
        1_700_000_001_000,
    );
    rig.push_force_order(
        &rig.binance_perp_route,
        &bin_eth.key,
        PositionSide::Long,
        "3200.00",
        "10.00",
        1_700_000_002_000,
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("ETH/USDT:USDT"))
    });
    h.pump_until_idle(80);

    let split_btn = widget_ref(&h).mode_button_node(LiquidationsDisplayMode::Split);
    h.click_node(split_btn);
    h.pump_until_idle(80);
    assert!(widget_ref(&h).split_show_time());
    let left_rect = h.rect_of(widget_ref(&h).lane_slot_node(StreamLane::SplitShort));
    let right_rect = h.rect_of(widget_ref(&h).lane_slot_node(StreamLane::SplitLong));
    assert!(left_rect.origin.x.value() < right_rect.origin.x.value());
    let (s_sym, _, _, _, _) = widget_ref(&h)
        .lane_row_cells(StreamLane::SplitShort, 0)
        .unwrap();
    let (l_sym, _, _, _, _) = widget_ref(&h)
        .lane_row_cells(StreamLane::SplitLong, 0)
        .unwrap();
    assert_eq!(
        h.window().text_content(s_sym).unwrap().text.as_str(),
        "BTC/USDT:USDT"
    );
    assert_eq!(
        h.window().text_content(l_sym).unwrap().text.as_str(),
        "ETH/USDT:USDT"
    );
    assert_no_visible_text_overlap(h.window());

    h.resize(360.0, 480.0);
    h.pump_until_idle(40);
    assert!(!widget_ref(&h).split_show_time());
    assert_no_visible_text_overlap(h.window());

    let shorts_btn = widget_ref(&h).mode_button_node(LiquidationsDisplayMode::ShortsOnly);
    h.click_node(shorts_btn);
    h.pump_until_idle(40);
    assert_contains_text(h.window(), "BTC/USDT:USDT");
    assert_not_contains_text(h.window(), "ETH/USDT:USDT");

    let longs_btn = widget_ref(&h).mode_button_node(LiquidationsDisplayMode::LongsOnly);
    h.click_node(longs_btn);
    h.pump_until_idle(40);
    assert_contains_text(h.window(), "ETH/USDT:USDT");
    assert_not_contains_text(h.window(), "BTC/USDT:USDT");

    let all_btn = widget_ref(&h).mode_button_node(LiquidationsDisplayMode::Unified);
    h.click_node(all_btn);
    h.pump_until_idle(40);
    assert_contains_text(h.window(), "BTC/USDT:USDT");
    assert_contains_text(h.window(), "ETH/USDT:USDT");
    assert_not_contains_text(h.window(), "BTCUSDT");
}

#[test]
fn toolbar_funnel_button_and_narrow_320_always_visible() {
    let rig = Arc::new(FakeLiquidationsRig::new());
    let bin_btc = binance_perp_listing("BTCUSDT", "BTC", "USDT", "0.1", "0.001");
    let bin_eth = binance_perp_listing("ETHUSDT", "ETH", "USDT", "0.01", "0.01");
    rig.load_binance(vec![bin_btc.clone(), bin_eth.clone()]);

    let mut h = make_harness(
        Arc::clone(&rig),
        None,
        LiquidationsConfig::default(),
        (560.0, 480.0),
    );
    h.pump_until(Duration::from_secs(3), |_| {
        rig.has_channel(&rig.binance_perp_route)
    });
    rig.push_force_order(
        &rig.binance_perp_route,
        &bin_btc.key,
        PositionSide::Short,
        "68000.0",
        "1.000",
        1_700_000_001_000,
    );
    rig.push_force_order(
        &rig.binance_perp_route,
        &bin_eth.key,
        PositionSide::Long,
        "3200.00",
        "10.00",
        1_700_000_002_000,
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("ETH/USDT:USDT"))
    });
    h.pump_until_idle(60);

    for locale in [Locale::En, Locale::ZhCn] {
        h.set_language(locale);
        h.resize(560.0, 480.0);
        h.pump_until_idle(60);

        let theme = {
            let (_, reactive) = h.headless.window_and_reactive_mut(h.win).unwrap();
            h.host.current_theme(reactive)
        };
        let w = widget_ref(&h);
        let header_slot = w.header_slot_node();
        let filter_bar = w.filter_bar_node();
        let seg_node = w.mode_segmented_node();
        let filter_btn = w.filter_btn_node();
        let count_node = w.filter_count_node();

        assert_eq!(h.window().children(header_slot), vec![w.audio_btn_node()]);
        assert_eq!(h.window().children(filter_bar).len(), 2);
        assert!(is_descendant(h.window(), seg_node, filter_bar));
        assert!(is_descendant(h.window(), filter_btn, filter_bar));
        assert!(!is_descendant(h.window(), seg_node, header_slot));
        assert_eq!(
            h.window().a11y_role(seg_node),
            Some(accesskit::Role::RadioGroup)
        );
        assert_eq!(
            h.window().a11y_role(filter_btn),
            Some(accesskit::Role::Button)
        );

        let expected_tip = match locale {
            Locale::En => "Filters",
            Locale::ZhCn => "筛选",
        };
        assert_eq!(h.window().tooltip(filter_btn), Some(expected_tip));
        assert_eq!(h.window().a11y_label(filter_btn), Some(expected_tip));
        let vis0 = h.window().visual_style(filter_btn).expect("filter btn vis");
        assert!(vis0.background.is_transparent());
        assert_eq!(vis0.border.width.value(), 0.0);
        assert!(
            h.window()
                .layout_style(count_node)
                .expect("count lay")
                .is_display_none()
        );

        let bar_r = h.rect_of(filter_bar);
        let seg_r = h.rect_of(seg_node);
        let btn_r = h.rect_of(filter_btn);
        let base_h = filter_control_height(&theme);
        assert!((seg_r.size.height.value() - base_h).abs() <= 1.0);
        assert!((btn_r.size.height.value() - base_h).abs() <= 1.0);
        assert!(seg_r.origin.x.value() + seg_r.size.width.value() < btn_r.origin.x.value());
        assert!(
            btn_r.origin.x.value() + btn_r.size.width.value()
                <= bar_r.origin.x.value() + bar_r.size.width.value() + 0.5
        );
        assert_no_visible_text_overlap(h.window());

        h.resize(320.0, 480.0);
        h.pump_until_idle(40);
        let w_narrow = widget_ref(&h);
        let bar_n = h.rect_of(w_narrow.filter_bar_node());
        let seg_n = h.rect_of(w_narrow.mode_segmented_node());
        let btn_n = h.rect_of(w_narrow.filter_btn_node());
        assert!(btn_n.size.width.value() >= 20.0);
        assert!(seg_n.origin.x.value() + seg_n.size.width.value() < btn_n.origin.x.value());
        assert!(
            btn_n.origin.x.value() + btn_n.size.width.value()
                <= bar_n.origin.x.value() + bar_n.size.width.value() + 0.5
        );
        assert_no_visible_text_overlap(h.window());

        h.click_node(w_narrow.filter_btn_node());
        h.pump_until_idle(40);
        assert!(widget_ref(&h).is_filter_popup_open());
        h.key_tap(KeyCode::Escape, Modifiers::empty());
        h.pump_until_idle(40);
        assert!(!widget_ref(&h).is_filter_popup_open());
    }

    h.set_language(Locale::En);
    h.resize(560.0, 480.0);
    h.pump_until_idle(40);

    open_filter_popover(&mut h);
    let venue_sel = widget_ref(&h)
        .filter_popover_venue_select()
        .expect("venue select");
    h.click_node(venue_sel.root());
    h.pump_until_idle(40);
    h.click_a11y(accesskit::Role::ListBoxOption, "Binance");
    h.pump_until_idle(40);
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);

    let theme = {
        let (_, reactive) = h.headless.window_and_reactive_mut(h.win).unwrap();
        h.host.current_theme(reactive)
    };
    let f_btn = widget_ref(&h).filter_btn_node();
    let f_cnt = widget_ref(&h).filter_count_node();
    let vis1 = h.window().visual_style(f_btn).expect("active vis");
    assert_eq!(vis1.background, theme.palette.accent_soft);
    assert_eq!(vis1.border.width, px(1.0));
    assert_eq!(vis1.border.color, theme.palette.accent_border);
    assert!(
        !h.window()
            .layout_style(f_cnt)
            .expect("count lay")
            .is_display_none()
    );
    assert_eq!(h.window().text_content(f_cnt).unwrap().text.as_str(), "1");
    assert_eq!(h.window().tooltip(f_btn), Some("Filters (1)"));

    let notional_sel = widget_ref(&h)
        .filter_popover_notional_select()
        .expect("notional select");
    h.click_node(notional_sel.root());
    h.pump_until_idle(40);
    h.click_a11y(accesskit::Role::ListBoxOption, "≥$10K");
    h.pump_until_idle(40);
    assert_eq!(h.window().text_content(f_cnt).unwrap().text.as_str(), "2");
    assert_eq!(h.window().tooltip(f_btn), Some("Filters (2)"));
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);

    let unified_btn = widget_ref(&h).mode_button_node(LiquidationsDisplayMode::Unified);
    let _ = h
        .headless
        .window_mut(h.win)
        .unwrap()
        .focus_node(unified_btn, true);
    h.key_tap(KeyCode::ArrowRight, Modifiers::empty());
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).config().display_mode,
        LiquidationsDisplayMode::Split
    );
    let split_btn = widget_ref(&h).mode_button_node(LiquidationsDisplayMode::Split);
    let seg_root = h.window().parent(split_btn).unwrap();
    let capsule = h.window().first_child(seg_root).unwrap();
    assert_eq!(
        h.window().visual_style(capsule).unwrap().background,
        theme.palette.control
    );
    let split_r = h.window().node_screen_rect(split_btn);
    assert_eq!(
        h.window().node_motion(capsule).rect_override(),
        Some([
            split_r.origin.x.0,
            split_r.origin.y.0,
            split_r.size.width.0,
            split_r.size.height.0,
        ])
    );
    let split_glyph = widget_ref(&h).mode_glyph_node(LiquidationsDisplayMode::Split);
    let uni_glyph = widget_ref(&h).mode_glyph_node(LiquidationsDisplayMode::Unified);
    assert_eq!(
        h.rect_of(split_glyph).size,
        LogicalSize::new(px(16.0), px(16.0))
    );
    let ChartLayer::Bars(split_bars) = &h.window().chart_content(split_glyph).unwrap().layers[0]
    else {
        panic!("expected Bars layer for split glyph");
    };
    let ChartLayer::Bars(uni_bars) = &h.window().chart_content(uni_glyph).unwrap().layers[0] else {
        panic!("expected Bars layer for unified glyph");
    };
    assert_eq!(split_bars.len(), 8);
    assert_eq!(uni_bars.len(), 8);
    assert_eq!(
        split_bars[0].body_color,
        theme.market_color(true).with_opacity(1.0)
    );
    assert_eq!(
        split_bars[1].body_color,
        theme.market_color(false).with_opacity(1.0)
    );
    assert_eq!(
        uni_bars[0].body_color,
        theme.market_color(true).with_opacity(0.65)
    );
    assert_eq!(uni_bars[1].body_color, theme.palette.text_dim);

    h.key_tap(KeyCode::End, Modifiers::empty());
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).config().display_mode,
        LiquidationsDisplayMode::LongsOnly
    );
    h.key_tap(KeyCode::Home, Modifiers::empty());
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).config().display_mode,
        LiquidationsDisplayMode::Unified
    );
}

#[test]
fn filter_popover_nested_multiselect_select_chips_and_reset() {
    let rig = Arc::new(FakeLiquidationsRig::new());
    let bin_btc = binance_perp_listing("BTCUSDT", "BTC", "USDT", "0.1", "0.001");
    let bin_eth = binance_perp_listing("ETHUSDT", "ETH", "USDT", "0.01", "0.01");
    let okx_sol = okx_linear_swap_listing("SOL-USDT-SWAP", "SOL", "USDT", "0.01", "1", "1");
    rig.load_binance(vec![bin_btc.clone(), bin_eth.clone()]);
    rig.load_okx(vec![okx_sol.clone()]);

    let mut h = make_harness(
        Arc::clone(&rig),
        None,
        LiquidationsConfig::default(),
        (600.0, 520.0),
    );
    h.pump_until(Duration::from_secs(3), |_| {
        rig.has_channel(&rig.binance_perp_route) && rig.has_channel(&rig.okx_swap_route)
    });
    let init_bin_subs = rig.subscribe_count(&rig.binance_perp_route);
    let init_okx_subs = rig.subscribe_count(&rig.okx_swap_route);

    rig.push_force_order(
        &rig.binance_perp_route,
        &bin_btc.key,
        PositionSide::Long,
        "60000.0",
        "1.000",
        1_700_000_001_000,
    );
    rig.push_force_order(
        &rig.binance_perp_route,
        &bin_eth.key,
        PositionSide::Short,
        "3000.00",
        "0.20",
        1_700_000_002_000,
    );
    rig.push_force_order(
        &rig.okx_swap_route,
        &okx_sol.key,
        PositionSide::Short,
        "150.00",
        "100",
        1_700_000_003_000,
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("SOL/USDT:USDT"))
    });
    h.pump_until_idle(60);

    open_filter_popover(&mut h);
    let pop_root = widget_ref(&h)
        .filter_popover_root_node()
        .expect("popover root");
    assert!((h.rect_of(pop_root).size.width.value() - 320.0).abs() <= 1.0);
    assert_contains_text(h.window(), "All venues");
    assert_contains_text(h.window(), "All perpetual symbols");
    let reset_btn = widget_ref(&h)
        .filter_popover_reset_btn()
        .expect("reset btn");
    assert!(
        h.window()
            .visual_style(reset_btn)
            .expect("reset vis")
            .opacity
            < 0.9
    );

    let venue_sel = widget_ref(&h)
        .filter_popover_venue_select()
        .expect("venue select");
    h.click_node(venue_sel.root());
    h.pump_until_idle(40);
    assert!(venue_sel.is_open());

    h.click_a11y(accesskit::Role::ListBoxOption, "Binance");
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).config().selected_venues,
        vec![VenueId::Binance]
    );
    assert_not_contains_text(h.window(), "SOL/USDT:USDT");
    assert_contains_text(h.window(), "BTC/USDT:USDT");
    assert!(venue_sel.is_open());

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    assert!(!venue_sel.is_open());
    assert!(widget_ref(&h).is_filter_popup_open());

    h.click_a11y(accesskit::Role::Button, "Clear selection");
    h.pump_until_idle(40);
    assert!(widget_ref(&h).config().selected_venues.is_empty());
    assert_contains_text(h.window(), "SOL/USDT:USDT");

    let notional_sel = widget_ref(&h)
        .filter_popover_notional_select()
        .expect("notional select");
    h.click_node(notional_sel.root());
    h.pump_until_idle(40);
    h.click_a11y(accesskit::Role::ListBoxOption, "≥$10K");
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).config().min_notional,
        MinNotionalFilter::N10K
    );
    assert_not_contains_text(h.window(), "ETH/USDT:USDT");

    let sel_symbols_btn = widget_ref(&h)
        .filter_popover_select_symbols_btn()
        .expect("select symbols btn");
    h.click_node(sel_symbols_btn);
    h.pump_until_idle(40);
    assert!(!widget_ref(&h).is_filter_popup_open());
    assert!(widget_ref(&h).symbol_picker().is_some());

    for sym_label in ["BTC/USDT:USDT", "ETH/USDT:USDT", "SOL/USDT:USDT"] {
        h.click_a11y(accesskit::Role::ListBoxOption, sym_label);
        h.pump_until_idle(20);
    }
    let confirm_btn = widget_ref(&h).symbol_picker().unwrap().confirm_btn_node();
    h.click_node(confirm_btn);
    h.pump_until_idle(60);
    assert!(widget_ref(&h).symbol_picker().is_none());
    assert_eq!(
        widget_ref(&h).config().selected_symbols,
        vec![
            sym("SOL/USDT:USDT"),
            sym("ETH/USDT:USDT"),
            sym("BTC/USDT:USDT"),
        ]
    );
    assert_eq!(widget_ref(&h).config().active_filter_count(), 2);

    open_filter_popover(&mut h);
    assert_contains_text(h.window(), "Perpetual symbols (3)");
    assert_contains_text(h.window(), "+1");
    let chip_nodes = widget_ref(&h).filter_popover_chip_nodes().expect("chips");
    let remove_nodes = widget_ref(&h)
        .filter_popover_chip_remove_nodes()
        .expect("chip remove");
    assert!(
        !h.window()
            .layout_style(chip_nodes[0])
            .unwrap()
            .is_display_none()
    );
    assert!(
        !h.window()
            .layout_style(chip_nodes[1])
            .unwrap()
            .is_display_none()
    );

    h.click_node(remove_nodes[0]);
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).config().selected_symbols,
        vec![sym("ETH/USDT:USDT"), sym("BTC/USDT:USDT")]
    );
    assert_contains_text(h.window(), "Perpetual symbols (2)");
    assert!(
        h.window()
            .layout_style(widget_ref(&h).filter_popover_overflow_node().unwrap())
            .unwrap()
            .is_display_none()
    );

    let reset_btn = widget_ref(&h)
        .filter_popover_reset_btn()
        .expect("reset btn");
    assert!(
        (h.window()
            .visual_style(reset_btn)
            .expect("reset vis")
            .opacity
            - 1.0)
            .abs()
            < 1e-4
    );
    h.click_node(reset_btn);
    h.pump_until_idle(80);
    assert_eq!(widget_ref(&h).config().active_filter_count(), 0);
    assert_contains_text(h.window(), "All perpetual symbols");
    assert_contains_text(h.window(), "ETH/USDT:USDT");
    assert_contains_text(h.window(), "SOL/USDT:USDT");

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    assert!(!widget_ref(&h).is_filter_popup_open());

    assert_eq!(rig.subscribe_count(&rig.binance_perp_route), init_bin_subs);
    assert_eq!(rig.subscribe_count(&rig.okx_swap_route), init_okx_subs);
}

#[test]
fn venue_linkage_prunes_symbols_while_async_load_preserves_offline() {
    let rig = Arc::new(FakeLiquidationsRig::new());
    let bin_btc = binance_perp_listing("BTCUSDT", "BTC", "USDT", "0.1", "0.001");
    let bin_sol_usdc = binance_perp_listing("SOLUSDC", "SOL", "USDC", "0.01", "0.1");
    let okx_eth = okx_linear_swap_listing("ETH-USDT-SWAP", "ETH", "USDT", "0.01", "1", "0.1");
    let okx_btc = okx_linear_swap_listing("BTC-USDT-SWAP", "BTC", "USDT", "0.1", "1", "0.01");

    rig.load_binance(vec![bin_btc.clone(), bin_sol_usdc.clone()]);

    let persisted = LiquidationsConfig {
        selected_symbols: vec![
            sym("ETH/USDT:USDT"),
            sym("BTC/USDT:USDT"),
            sym("SOL/USDC:USDC"),
        ],
        ..LiquidationsConfig::default()
    };
    let mut h = make_harness(Arc::clone(&rig), None, persisted, (640.0, 520.0));
    h.pump_until(Duration::from_secs(3), |_| {
        rig.has_channel(&rig.binance_perp_route)
    });
    h.pump_until_idle(40);

    assert_eq!(
        widget_ref(&h).config().selected_symbols,
        vec![
            sym("ETH/USDT:USDT"),
            sym("BTC/USDT:USDT"),
            sym("SOL/USDC:USDC"),
        ]
    );

    open_filter_popover(&mut h);
    let theme = {
        let (_, reactive) = h.headless.window_and_reactive_mut(h.win).unwrap();
        h.host.current_theme(reactive)
    };
    let chip_nodes = widget_ref(&h).filter_popover_chip_nodes().expect("chips");
    assert_eq!(
        h.window().visual_style(chip_nodes[0]).unwrap().border.color,
        theme.palette.warning_border
    );
    assert_eq!(
        h.window().visual_style(chip_nodes[1]).unwrap().border.color,
        theme.palette.border_subtle
    );
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);

    open_symbol_picker_from_toolbar(&mut h);
    assert_contains_text(h.window(), "Offline");
    let cancel_btn = widget_ref(&h).symbol_picker().unwrap().cancel_btn_node();
    h.click_node(cancel_btn);
    h.pump_until_idle(40);

    rig.load_okx(vec![okx_eth.clone(), okx_btc.clone()]);
    h.pump_until(Duration::from_secs(3), |_| {
        rig.has_channel(&rig.okx_swap_route)
    });
    h.pump_until_idle(40);

    open_filter_popover(&mut h);
    let chip_nodes_online = widget_ref(&h).filter_popover_chip_nodes().expect("chips");
    assert_eq!(
        h.window()
            .visual_style(chip_nodes_online[0])
            .unwrap()
            .border
            .color,
        theme.palette.border_subtle
    );

    let venue_sel = widget_ref(&h)
        .filter_popover_venue_select()
        .expect("venue select");
    h.click_node(venue_sel.root());
    h.pump_until_idle(40);
    h.click_a11y(accesskit::Role::ListBoxOption, "OKX");
    h.pump_until_idle(40);

    assert_eq!(widget_ref(&h).config().selected_venues, vec![VenueId::Okx]);
    assert_eq!(
        widget_ref(&h).config().selected_symbols,
        vec![sym("ETH/USDT:USDT"), sym("BTC/USDT:USDT")]
    );
    assert_contains_text(h.window(), "Perpetual symbols (2)");

    let remove_nodes = widget_ref(&h)
        .filter_popover_chip_remove_nodes()
        .expect("chip remove");
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(20);
    h.click_node(remove_nodes[0]);
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).config().selected_symbols,
        vec![sym("BTC/USDT:USDT")]
    );
}

#[test]
fn split_picker_modal_2k_virtualization_draft_commit_cancel_and_live_catalog() {
    let rig = Arc::new(FakeLiquidationsRig::new());
    let mut bin_entries = Vec::with_capacity(1_200);
    let mut okx_entries = Vec::with_capacity(1_000);
    for i in 0..1_200usize {
        let base = format_smolstr!("SYM{i:04}");
        let quote = if i % 4 == 0 { "USDC" } else { "USDT" };
        bin_entries.push(binance_perp_listing(
            &format_smolstr!("{base}{quote}"),
            &base,
            quote,
            "0.01",
            "0.001",
        ));
    }
    for i in 0..1_000usize {
        let base = format_smolstr!("OKX{i:04}");
        okx_entries.push(okx_linear_swap_listing(
            &format_smolstr!("{base}-USDT-SWAP"),
            &base,
            "USDT",
            "0.01",
            "1",
            "0.01",
        ));
    }
    rig.load_binance(bin_entries);
    rig.load_okx(okx_entries.clone());

    let mut h = make_harness(
        Arc::clone(&rig),
        None,
        LiquidationsConfig::default(),
        (960.0, 640.0),
    );
    h.pump_until(Duration::from_secs(3), |_| {
        rig.has_channel(&rig.binance_perp_route) && rig.has_channel(&rig.okx_swap_route)
    });
    h.pump_until_idle(40);

    open_symbol_picker_from_toolbar(&mut h);
    {
        let picker = widget_ref(&h).symbol_picker().expect("picker open");
        assert!((h.rect_of(picker.modal_root()).size.width.value() - 760.0).abs() <= 1.0);
        assert_eq!(picker.total_available_count(), 2_200);
        assert_eq!(picker.total_selected_count(), 0);
        assert_eq!(h.window().focused_node(), Some(picker.right_search_node()));
        assert_eq!(picker.left_highlighted(), None);
        assert_eq!(picker.right_highlighted(), None);
        assert!(h.window().children(picker.left_items_col()).len() <= 24);
        assert!(h.window().children(picker.right_items_col()).len() <= 24);
    }

    h.key_tap(KeyCode::Enter, Modifiers::empty());
    h.pump_until_idle(20);
    assert_eq!(
        widget_ref(&h)
            .symbol_picker()
            .unwrap()
            .total_selected_count(),
        0
    );

    h.type_text("sym001 usdc");
    h.pump_until_idle(40);
    {
        let picker = widget_ref(&h).symbol_picker().expect("picker open");
        assert_eq!(picker.right_highlighted(), None);
        assert!(picker.right_count() > 0 && picker.right_count() < 200);
    }

    h.key_tap(KeyCode::ArrowDown, Modifiers::empty());
    h.pump_until_idle(20);
    assert_eq!(
        widget_ref(&h).symbol_picker().unwrap().right_highlighted(),
        Some(0)
    );
    h.key_tap(KeyCode::ArrowUp, Modifiers::empty());
    h.pump_until_idle(20);
    let expected_last = widget_ref(&h).symbol_picker().unwrap().right_count() - 1;
    assert_eq!(
        widget_ref(&h).symbol_picker().unwrap().right_highlighted(),
        Some(expected_last)
    );
    h.key_tap(KeyCode::ArrowDown, Modifiers::empty());
    h.pump_until_idle(20);
    assert_eq!(
        widget_ref(&h).symbol_picker().unwrap().right_highlighted(),
        Some(0)
    );
    h.key_tap(KeyCode::Enter, Modifiers::empty());
    h.pump_until_idle(20);
    assert_eq!(
        widget_ref(&h)
            .symbol_picker()
            .unwrap()
            .total_selected_count(),
        1
    );
    assert_eq!(
        widget_ref(&h).symbol_picker().unwrap().right_highlighted(),
        None
    );

    let add_matches_btn = widget_ref(&h)
        .symbol_picker()
        .unwrap()
        .add_matches_btn_node();
    h.click_node(add_matches_btn);
    h.pump_until_idle(40);
    let added_total = widget_ref(&h)
        .symbol_picker()
        .unwrap()
        .total_selected_count();
    assert!(added_total > 1);

    let mut next_okx = okx_entries;
    next_okx.push(okx_linear_swap_listing(
        "NEWLIVE-USDT-SWAP",
        "NEWLIVE",
        "USDT",
        "0.01",
        "1",
        "0.01",
    ));
    rig.load_okx(next_okx);
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("NEWLIVE") || widget_ref(harness).symbol_picker().is_some())
    });
    h.pump_until_idle(40);
    {
        let picker = widget_ref(&h).symbol_picker().expect("picker open");
        assert_eq!(picker.total_selected_count(), added_total);
        assert_eq!(picker.total_available_count(), 2_201 - added_total);
    }

    let cancel_btn = widget_ref(&h).symbol_picker().unwrap().cancel_btn_node();
    h.click_node(cancel_btn);
    h.pump_until_idle(60);
    assert!(widget_ref(&h).symbol_picker().is_none());
    assert!(widget_ref(&h).config().selected_symbols.is_empty());

    open_symbol_picker_from_toolbar(&mut h);
    h.type_text("newlive");
    h.pump_until_idle(40);
    h.key_tap(KeyCode::ArrowDown, Modifiers::empty());
    h.key_tap(KeyCode::Enter, Modifiers::empty());
    h.pump_until_idle(20);
    assert_eq!(
        widget_ref(&h).symbol_picker().unwrap().draft_selected(),
        vec![sym("NEWLIVE/USDT:USDT")]
    );
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(60);
    assert!(widget_ref(&h).symbol_picker().is_none());
    assert!(widget_ref(&h).config().selected_symbols.is_empty());

    open_symbol_picker_from_toolbar(&mut h);
    h.type_text("newlive");
    h.pump_until_idle(40);
    h.key_tap(KeyCode::ArrowDown, Modifiers::empty());
    h.key_tap(KeyCode::Enter, Modifiers::empty());
    h.pump_until_idle(20);
    let subs_before_confirm_bin = rig.subscribe_count(&rig.binance_perp_route);
    let subs_before_confirm_okx = rig.subscribe_count(&rig.okx_swap_route);
    let confirm_btn = widget_ref(&h).symbol_picker().unwrap().confirm_btn_node();
    h.click_node(confirm_btn);
    h.pump_until_idle(80);
    assert!(widget_ref(&h).symbol_picker().is_none());
    assert_eq!(
        widget_ref(&h).config().selected_symbols,
        vec![sym("NEWLIVE/USDT:USDT")]
    );
    assert_eq!(
        rig.subscribe_count(&rig.binance_perp_route),
        subs_before_confirm_bin
    );
    assert_eq!(
        rig.subscribe_count(&rig.okx_swap_route),
        subs_before_confirm_okx
    );
}

#[test]
fn multi_venue_multi_coin_min_notional_filtering_and_no_reconnect() {
    let rig = Arc::new(FakeLiquidationsRig::new());
    let bin_btc = binance_perp_listing("BTCUSDT", "BTC", "USDT", "0.1", "0.001");
    let bin_eth = binance_perp_listing("ETHUSDT", "ETH", "USDT", "0.01", "0.01");
    let okx_sol = okx_linear_swap_listing("SOL-USDT-SWAP", "SOL", "USDT", "0.01", "1", "1");
    rig.load_binance(vec![bin_btc.clone(), bin_eth.clone()]);
    rig.load_okx(vec![okx_sol.clone()]);

    let mut h = make_harness(
        Arc::clone(&rig),
        None,
        LiquidationsConfig::default(),
        (520.0, 500.0),
    );
    h.pump_until(Duration::from_secs(3), |_| {
        rig.has_channel(&rig.binance_perp_route) && rig.has_channel(&rig.okx_swap_route)
    });
    let initial_bin_subs = rig.subscribe_count(&rig.binance_perp_route);
    let initial_okx_subs = rig.subscribe_count(&rig.okx_swap_route);

    rig.push_force_order(
        &rig.binance_perp_route,
        &bin_btc.key,
        PositionSide::Long,
        "60000.0",
        "1.000",
        1_700_000_001_000,
    );
    rig.push_force_order(
        &rig.binance_perp_route,
        &bin_eth.key,
        PositionSide::Short,
        "3000.00",
        "0.20",
        1_700_000_002_000,
    );
    rig.push_force_order(
        &rig.okx_swap_route,
        &okx_sol.key,
        PositionSide::Short,
        "150.00",
        "100",
        1_700_000_003_000,
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("SOL/USDT:USDT"))
    });
    h.pump_until_idle(80);

    open_filter_popover(&mut h);
    let venue_sel = widget_ref(&h)
        .filter_popover_venue_select()
        .expect("venue select");
    h.click_node(venue_sel.root());
    h.pump_until_idle(40);
    h.click_a11y(accesskit::Role::ListBoxOption, "Binance");
    h.pump_until_idle(40);
    assert_not_contains_text(h.window(), "SOL/USDT:USDT");
    assert_contains_text(h.window(), "BTC/USDT:USDT");
    assert_eq!(
        rig.subscribe_count(&rig.binance_perp_route),
        initial_bin_subs
    );
    assert_eq!(rig.subscribe_count(&rig.okx_swap_route), initial_okx_subs);

    rig.close_stream(&rig.okx_swap_route, StreamCloseReason::Disconnected);
    h.pump_frames(6, 16.6);
    assert_contains_text(h.window(), "BTC/USDT:USDT");

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    h.click_a11y(accesskit::Role::Button, "Clear selection");
    h.pump_until_idle(40);
    assert_contains_text(h.window(), "SOL/USDT:USDT");

    let notional_sel = widget_ref(&h)
        .filter_popover_notional_select()
        .expect("notional select");
    h.click_node(notional_sel.root());
    h.pump_frames(6, 16.6);
    h.click_a11y(accesskit::Role::ListBoxOption, "≥$10K");
    h.pump_frames(6, 16.6);
    assert_contains_text(h.window(), "BTC/USDT:USDT");
    assert_contains_text(h.window(), "SOL/USDT:USDT");
    assert_not_contains_text(h.window(), "ETH/USDT:USDT");
}

#[test]
fn row_context_menu_filter_symbol_and_venue_pruning() {
    let rig = Arc::new(FakeLiquidationsRig::new());
    let bin_btc = binance_perp_listing("BTCUSDT", "BTC", "USDT", "0.1", "0.001");
    let bin_sol_usdc = binance_perp_listing("SOLUSDC", "SOL", "USDC", "0.01", "0.1");
    let okx_eth = okx_linear_swap_listing("ETH-USDT-SWAP", "ETH", "USDT", "0.01", "1", "0.1");
    rig.load_binance(vec![bin_btc.clone(), bin_sol_usdc.clone()]);
    rig.load_okx(vec![okx_eth.clone()]);

    let mut h = make_harness(
        Arc::clone(&rig),
        None,
        LiquidationsConfig {
            selected_symbols: vec![sym("SOL/USDC:USDC"), sym("ETH/USDT:USDT")],
            ..LiquidationsConfig::default()
        },
        (560.0, 400.0),
    );
    h.pump_until(Duration::from_secs(3), |_| {
        rig.has_channel(&rig.binance_perp_route) && rig.has_channel(&rig.okx_swap_route)
    });

    rig.push_force_order(
        &rig.binance_perp_route,
        &bin_sol_usdc.key,
        PositionSide::Long,
        "150.00",
        "100.0",
        1_700_000_001_000,
    );
    rig.push_force_order(
        &rig.okx_swap_route,
        &okx_eth.key,
        PositionSide::Short,
        "3200.00",
        "500",
        1_700_000_002_000,
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("ETH/USDT:USDT"))
    });
    h.pump_until_idle(80);

    let slot_rect = h.rect_of(widget_ref(&h).lane_slot_node(StreamLane::Primary));
    let cx = slot_rect.origin.x.value() + slot_rect.size.width.value() * 0.5;
    let cy = slot_rect.origin.y.value() + 14.0;

    right_click(&mut h, cx, cy);
    h.pump_until_idle(60);
    h.click_text("Only venue: OKX");
    h.pump_until_idle(80);
    assert_eq!(widget_ref(&h).config().selected_venues, vec![VenueId::Okx]);
    assert_eq!(
        widget_ref(&h).config().selected_symbols,
        vec![sym("ETH/USDT:USDT")]
    );
    assert_not_contains_text(h.window(), "SOL/USDC:USDC");

    right_click(&mut h, cx, cy);
    h.pump_until_idle(60);
    h.click_text("Clear all filters");
    h.pump_until_idle(80);
    assert!(widget_ref(&h).config().selected_venues.is_empty());
    assert!(widget_ref(&h).config().selected_symbols.is_empty());
    assert_contains_text(h.window(), "SOL/USDC:USDC");

    rig.push_force_order(
        &rig.binance_perp_route,
        &bin_btc.key,
        PositionSide::Long,
        "68000.0",
        "1.000",
        1_700_000_003_000,
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("BTC/USDT:USDT"))
    });
    h.pump_until_idle(80);

    right_click(&mut h, cx, cy);
    h.pump_until_idle(60);
    h.click_text("Copy symbol");
    h.pump_until_idle(60);
    assert_eq!(
        h.spy.clipboard(),
        vec![SmolStr::new_static("BTC/USDT:USDT")]
    );

    right_click(&mut h, cx, cy);
    h.pump_until_idle(60);
    h.click_text("Filter symbol: BTC/USDT:USDT");
    h.pump_until_idle(80);
    assert_eq!(
        widget_ref(&h).config().selected_symbols,
        vec![sym("BTC/USDT:USDT")]
    );
    assert_not_contains_text(h.window(), "ETH/USDT:USDT");
}

#[test]
fn scroll_anchor_jump_pill_hover_card_context_menu_and_clipboard() {
    let rig = Arc::new(FakeLiquidationsRig::new());
    let bin_btc = binance_perp_listing("BTCUSDT", "BTC", "USDT", "0.1", "0.001");
    let okx_eth = okx_linear_swap_listing("ETH-USDT-SWAP", "ETH", "USDT", "0.01", "1", "0.1");
    rig.load_binance(vec![bin_btc.clone()]);
    rig.load_okx(vec![okx_eth.clone()]);

    let mut h = make_harness(
        Arc::clone(&rig),
        None,
        LiquidationsConfig::default(),
        (520.0, 360.0),
    );
    h.pump_until(Duration::from_secs(3), |_| {
        rig.has_channel(&rig.binance_perp_route) && rig.has_channel(&rig.okx_swap_route)
    });

    for i in 0..40_i64 {
        let is_okx = i % 2 == 0;
        if is_okx {
            rig.push_force_order(
                &rig.okx_swap_route,
                &okx_eth.key,
                PositionSide::Short,
                "3200.00",
                "400",
                1_700_000_000_000 + i * 100,
            );
        } else {
            rig.push_force_order(
                &rig.binance_perp_route,
                &bin_btc.key,
                PositionSide::Long,
                "65000.0",
                "1.000",
                1_700_000_000_000 + i * 100,
            );
        }
    }
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("BTC/USDT:USDT"))
    });
    h.pump_until_idle(60);

    let slot_rect = h.rect_of(widget_ref(&h).lane_slot_node(StreamLane::Primary));
    let cx = slot_rect.origin.x.value() + slot_rect.size.width.value() * 0.5;
    let cy = slot_rect.origin.y.value() + 14.0;

    h.hover(cx, cy);
    h.pump_until_idle(30);
    assert!(widget_ref(&h).hover_card_visible());
    let card_rect = h.rect_of(widget_ref(&h).hover_card_node().expect("hover card node"));
    let vp = h.window().viewport();
    assert!(card_rect.origin.x.value() >= 0.0);
    assert!(card_rect.origin.y.value() >= 0.0);
    assert!(card_rect.origin.x.value() + card_rect.size.width.value() <= vp.width.value() + 1.0);

    h.wheel_px(
        cx,
        slot_rect.origin.y.value() + 80.0,
        0.0,
        140.0,
        Modifiers::empty(),
    );
    h.pump_until_idle(60);
    let paused_before = widget_ref(&h).scroll_state(StreamLane::Primary);
    assert!(paused_before.is_paused());
    let anchor = paused_before.anchor_id.expect("anchor id");

    rig.push_force_order(
        &rig.binance_perp_route,
        &bin_btc.key,
        PositionSide::Long,
        "66000.0",
        "2.000",
        1_700_000_010_000,
    );
    rig.push_force_order(
        &rig.okx_swap_route,
        &okx_eth.key,
        PositionSide::Short,
        "3250.00",
        "1000",
        1_700_000_011_000,
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness)
            .scroll_state(StreamLane::Primary)
            .missed_live_count
            == 2
    });
    let paused_after = widget_ref(&h).scroll_state(StreamLane::Primary);
    assert_eq!(paused_after.anchor_id, Some(anchor));
    assert_eq!(paused_after.missed_live_count, 2);

    let jump_pill = widget_ref(&h).lane_jump_pill_node(StreamLane::Primary);
    let jump_theme = {
        let (_, reactive) = h.headless.window_and_reactive_mut(h.win).unwrap();
        h.host.current_theme(reactive)
    };
    let jump_vis = h.window().visual_style(jump_pill).expect("jump pill vis");
    assert_eq!(jump_vis.border.width, px(0.0));
    assert_eq!(
        jump_vis.corner_radius,
        CornerRadii::all(jump_theme.radius.base)
    );
    h.click_node(jump_pill);
    h.pump_until_idle(80);
    assert!(!widget_ref(&h).scroll_state(StreamLane::Primary).is_paused());

    h.click(cx, cy);
    h.pump_until_idle(40);
    assert!(widget_ref(&h).context_menu_target().is_none());
    h.hover(4.0, 4.0);
    h.pump_until_idle(30);
    assert!(
        widget_ref(&h)
            .lane_hover_slot(StreamLane::Primary)
            .is_none()
    );
    let (veil_node, edge_node) = widget_ref(&h).lane_hover_overlay_nodes(StreamLane::Primary);
    assert_eq!(
        h.window().node_motion(veil_node).opacity.unwrap_or(0.0),
        0.0
    );
    assert_eq!(
        h.window().node_motion(edge_node).opacity.unwrap_or(0.0),
        0.0
    );

    h.hover(cx, cy);
    h.pump_until_idle(30);
    assert!(widget_ref(&h).hover_card_visible());
    assert_eq!(widget_ref(&h).lane_hover_slot(StreamLane::Primary), Some(0));

    right_click(&mut h, cx, cy);
    h.pump_until_idle(40);
    assert!(widget_ref(&h).active_popup_root().is_some());
    assert!(!widget_ref(&h).hover_card_visible());
    assert!(widget_ref(&h).context_menu_target().is_some());
    assert_eq!(widget_ref(&h).lane_hover_slot(StreamLane::Primary), Some(0));
    assert_eq!(
        h.window().node_motion(veil_node).opacity.unwrap_or(0.0),
        1.0
    );
    assert_eq!(
        h.window().node_motion(edge_node).opacity.unwrap_or(0.0),
        1.0
    );

    h.hover(cx, slot_rect.origin.y.value() + 90.0);
    h.pump_until_idle(20);
    assert!(!widget_ref(&h).hover_card_visible());
    assert_eq!(widget_ref(&h).lane_hover_slot(StreamLane::Primary), Some(0));

    rig.push_force_order(
        &rig.binance_perp_route,
        &bin_btc.key,
        PositionSide::Long,
        "66100.0",
        "1.500",
        1_700_000_012_000,
    );
    rig.push_force_order(
        &rig.binance_perp_route,
        &bin_btc.key,
        PositionSide::Long,
        "66200.0",
        "1.500",
        1_700_000_013_000,
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).lane_hover_slot(StreamLane::Primary) == Some(2)
    });
    assert!(!widget_ref(&h).hover_card_visible());

    h.hover(4.0, 4.0);
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    assert!(widget_ref(&h).active_popup_root().is_none());
    assert!(widget_ref(&h).context_menu_target().is_none());
    assert!(
        widget_ref(&h)
            .lane_hover_slot(StreamLane::Primary)
            .is_none()
    );
    assert_eq!(
        h.window().node_motion(veil_node).opacity.unwrap_or(0.0),
        0.0
    );

    rig.push_force_order(
        &rig.okx_swap_route,
        &okx_eth.key,
        PositionSide::Short,
        "3260.00",
        "1000",
        1_700_000_014_000,
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        let (sym, _, _, _, _) = widget_ref(harness)
            .lane_row_cells(StreamLane::Primary, 0)
            .expect("row 0");
        harness
            .window()
            .text_content(sym)
            .is_some_and(|c| c.text.contains("ETH/USDT:USDT"))
    });
    h.pump_until_idle(30);

    right_click(&mut h, cx, cy);
    h.pump_until_idle(40);
    assert!(widget_ref(&h).active_popup_root().is_some());
    h.click_text("Copy symbol");
    h.pump_until_idle(40);
    assert!(widget_ref(&h).context_menu_target().is_none());
    assert_eq!(
        h.spy.clipboard(),
        vec![SmolStr::new_static("ETH/USDT:USDT")]
    );

    right_click(&mut h, cx, cy);
    h.pump_until_idle(40);
    h.click_text("Filter symbol: ETH/USDT:USDT");
    h.pump_frames(6, 16.6);
    assert!(widget_ref(&h).context_menu_target().is_none());
    assert_eq!(
        widget_ref(&h).config().selected_symbols,
        vec![sym("ETH/USDT:USDT")]
    );
    assert_not_contains_text(h.window(), "BTC/USDT:USDT");

    right_click(&mut h, cx, cy);
    h.pump_frames(6, 16.6);
    h.click_text("Clear all filters");
    h.pump_frames(6, 16.6);
    assert!(widget_ref(&h).context_menu_target().is_none());
    assert!(widget_ref(&h).config().selected_symbols.is_empty());
    assert_contains_text(h.window(), "BTC/USDT:USDT");

    right_click(&mut h, cx, cy);
    h.pump_frames(6, 16.6);
    h.click_text("Only venue: OKX");
    h.pump_frames(6, 16.6);
    assert!(widget_ref(&h).context_menu_target().is_none());
    assert_eq!(widget_ref(&h).config().selected_venues, vec![VenueId::Okx]);
    assert_not_contains_text(h.window(), "BTC/USDT:USDT");
    assert_contains_text(h.window(), "ETH/USDT:USDT");
}

#[test]
fn audio_alerts_respect_toggle_threshold_filters_and_side_tones() {
    let rig = Arc::new(FakeLiquidationsRig::new());
    let bin_btc = binance_perp_listing("BTCUSDT", "BTC", "USDT", "0.1", "0.001");
    let okx_sol = okx_linear_swap_listing("SOL-USDT-SWAP", "SOL", "USDT", "0.01", "1", "1");
    rig.load_binance(vec![bin_btc.clone()]);
    rig.load_okx(vec![okx_sol.clone()]);

    let sound = Arc::new(SpySoundPlayer::default());
    let mut h = make_harness(
        Arc::clone(&rig),
        Some(Arc::clone(&sound)),
        LiquidationsConfig::default(),
        (520.0, 480.0),
    );
    h.pump_until(Duration::from_secs(3), |_| {
        rig.has_channel(&rig.binance_perp_route) && rig.has_channel(&rig.okx_swap_route)
    });

    rig.push_force_order(
        &rig.binance_perp_route,
        &bin_btc.key,
        PositionSide::Short,
        "100000.0",
        "10.000",
        1_700_000_001_000,
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t.contains("$1.00M"))
    });
    h.pump_until_idle(80);
    assert!(sound.snapshot().is_empty());

    let header_children = h.window().children(widget_ref(&h).header_slot_node());
    let audio_btn = widget_ref(&h).audio_btn_node();
    let audio_icon = widget_ref(&h).audio_icon_node();
    assert_eq!(header_children, vec![audio_btn]);
    let dark_theme = {
        let (_, reactive) = h.headless.window_and_reactive_mut(h.win).unwrap();
        h.host.current_theme(reactive)
    };
    let disabled_btn_vis = h.window().visual_style(audio_btn).expect("audio btn vis");
    assert!(disabled_btn_vis.background.is_transparent());
    assert_eq!(disabled_btn_vis.border.width.value(), 0.0);
    let disabled_icon_img = h.window().image_content(audio_icon).expect("audio icon");
    assert_eq!(
        disabled_icon_img.resource_id,
        IconName::VolumeOff.resource_id()
    );
    assert_eq!(disabled_icon_img.tint, dark_theme.palette.text_secondary);

    h.click_node(audio_btn);
    h.pump_until_idle(40);
    h.click_text("Sound off");
    h.pump_until_idle(40);
    assert!(widget_ref(&h).config().audio_enabled);
    let enabled_btn_vis = h.window().visual_style(audio_btn).expect("audio btn vis");
    assert_eq!(enabled_btn_vis, disabled_btn_vis);
    let enabled_icon_img = h.window().image_content(audio_icon).expect("audio icon");
    assert_eq!(
        enabled_icon_img.resource_id,
        IconName::VolumeOn.resource_id()
    );
    assert_eq!(enabled_icon_img.tint, dark_theme.palette.text_secondary);
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);

    h.set_market_scheme(MarketColorScheme::Asia);
    h.pump_until_idle(40);
    let refreshed_theme = {
        let (_, reactive) = h.headless.window_and_reactive_mut(h.win).unwrap();
        h.host.current_theme(reactive)
    };
    let refreshed_audio_btn = widget_ref(&h).audio_btn_node();
    let refreshed_audio_icon = widget_ref(&h).audio_icon_node();
    let refreshed_vis = h.window().visual_style(refreshed_audio_btn).unwrap();
    assert!(refreshed_vis.background.is_transparent());
    assert_eq!(refreshed_vis.border.width.value(), 0.0);
    let refreshed_img = h.window().image_content(refreshed_audio_icon).unwrap();
    assert_eq!(refreshed_img.resource_id, IconName::VolumeOn.resource_id());
    assert_eq!(refreshed_img.tint, refreshed_theme.palette.text_secondary);

    h.set_market_scheme(MarketColorScheme::International);
    h.pump_until_idle(40);

    rig.push_force_order(
        &rig.binance_perp_route,
        &bin_btc.key,
        PositionSide::Short,
        "50000.0",
        "1.000",
        1_700_000_002_000,
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("$50.00K"))
    });
    assert!(sound.snapshot().is_empty());

    rig.push_force_order(
        &rig.binance_perp_route,
        &bin_btc.key,
        PositionSide::Short,
        "50000.0",
        "3.000",
        1_700_000_003_000,
    );
    h.pump_until(Duration::from_secs(3), |_| !sound.snapshot().is_empty());
    assert_eq!(sound.snapshot(), vec![AlertToneKind::ShortLiquidated]);

    rig.push_force_order(
        &rig.binance_perp_route,
        &bin_btc.key,
        PositionSide::Long,
        "100000.0",
        "6.000",
        1_700_000_004_000,
    );
    h.pump_until(Duration::from_secs(3), |_| sound.snapshot().len() == 2);
    assert_eq!(
        sound.snapshot(),
        vec![AlertToneKind::ShortLiquidated, AlertToneKind::LongWhale]
    );

    sound.clear();
    h.pump_until_idle(80);
    let audio_btn2 = widget_ref(&h).audio_btn_node();
    h.click_node(audio_btn2);
    h.pump_until_idle(40);
    h.click_text("≥$500K");
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).config().audio_min_notional,
        AudioMinNotional::N500K
    );
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);

    rig.push_force_order(
        &rig.binance_perp_route,
        &bin_btc.key,
        PositionSide::Short,
        "50000.0",
        "4.000",
        1_700_000_004_500,
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("$200.00K"))
    });
    assert!(sound.snapshot().is_empty());

    open_filter_popover(&mut h);
    let venue_sel = widget_ref(&h)
        .filter_popover_venue_select()
        .expect("venue select");
    h.click_node(venue_sel.root());
    h.pump_until_idle(40);
    h.click_a11y(accesskit::Role::ListBoxOption, "Binance");
    h.pump_until_idle(40);
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(20);
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);

    rig.push_force_order(
        &rig.okx_swap_route,
        &okx_sol.key,
        PositionSide::Short,
        "1000.00",
        "600",
        1_700_000_005_000,
    );
    std::thread::sleep(Duration::from_millis(30));
    h.pump_frames(6, 16.6);
    assert!(sound.snapshot().is_empty());
}

#[test]
fn unloaded_retry_spot_isolation_locale_timezone_and_warm_cache() {
    let rig = Arc::new(FakeLiquidationsRig::new());
    let mut h = make_harness(
        Arc::clone(&rig),
        None,
        LiquidationsConfig::default(),
        (520.0, 480.0),
    );
    h.pump_until_idle(80);
    assert_contains_text(h.window(), "Binance");

    rig.set_subscribe_err(
        rig.binance_perp_route.clone(),
        MarketError::Network {
            reason: SmolStr::new_static("dns failed"),
            retryable: true,
        },
    );
    let bin_btc = binance_perp_listing("BTCUSDT", "BTC", "USDT", "0.1", "0.001");
    rig.load_binance(vec![bin_btc.clone()]);
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("dns failed"))
    });

    rig.clear_subscribe_err(&rig.binance_perp_route);
    let retry_node = find_node_by_a11y(h.window(), accesskit::Role::Button, "Retry")
        .or_else(|| find_node_by_text(h.window(), "Retry"))
        .expect("retry button");
    h.click(
        retry_node.x + retry_node.width * 0.5,
        retry_node.y + retry_node.height * 0.5,
    );
    h.pump_until(Duration::from_secs(3), |_| {
        rig.has_channel(&rig.binance_perp_route)
    });

    let subs_before_spot = rig.subscribe_count(&rig.binance_perp_route);
    rig.load_binance_mixed_perp_and_spot(
        vec![bin_btc.clone()],
        vec![binance_spot_listing("BTCUSDT", "BTC", "USDT")],
    );
    h.pump_frames(6, 16.6);
    assert_eq!(
        rig.subscribe_count(&rig.binance_perp_route),
        subs_before_spot
    );

    rig.push_force_order(
        &rig.binance_perp_route,
        &bin_btc.key,
        PositionSide::Long,
        "61000.0",
        "1.000",
        1_700_000_000_000,
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("61000.0"))
    });
    assert_has_a11y_role(h.window(), accesskit::Role::Grid, "liquidations");

    h.set_language(Locale::ZhCn);
    h.pump_until_idle(80);
    assert_contains_text(h.window(), "价值");
    assert_contains_text(h.window(), "数量");
    h.run_standard_ui_gates();

    h.set_time_zone(UtcOffset::from_hms(8, 0, 0).expect("utc+8"));
    h.pump_until_idle(80);
    let expected_time =
        format_time_sec(ts(1_700_000_000_000), UtcOffset::from_hms(8, 0, 0).unwrap());
    assert_contains_text(h.window(), expected_time.as_str());

    let window_btn = widget_ref(&h).window_btn_node();
    h.click_node(window_btn);
    h.pump_until_idle(40);
    h.click_text("1h");
    h.pump_until_idle(40);
    assert_eq!(widget_ref(&h).config().stats_window, StatsTimeWindow::Hour1);

    h.set_reduce_motion(true);
    h.pump_until_idle(40);
    let triggers_before = widget_ref(&h).flash_triggers_total();
    rig.push_force_order(
        &rig.binance_perp_route,
        &bin_btc.key,
        PositionSide::Short,
        "62000.0",
        "1.000",
        1_700_000_010_000,
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("62000.0"))
    });
    assert_eq!(widget_ref(&h).flash_triggers_total(), triggers_before);
}

#[test]
fn theme_locale_switch_and_unmount_zero_orphan_overlays() {
    let rig = Arc::new(FakeLiquidationsRig::new());
    let bin_btc = binance_perp_listing("BTCUSDT", "BTC", "USDT", "0.1", "0.001");
    let okx_eth = okx_linear_swap_listing("ETH-USDT-SWAP", "ETH", "USDT", "0.01", "1", "0.1");
    rig.load_binance(vec![bin_btc]);
    rig.load_okx(vec![okx_eth]);

    let mut h = make_harness(
        Arc::clone(&rig),
        None,
        LiquidationsConfig::default(),
        (900.0, 620.0),
    );
    h.pump_until(Duration::from_secs(3), |_| {
        rig.has_channel(&rig.binance_perp_route) && rig.has_channel(&rig.okx_swap_route)
    });
    h.pump_until_idle(40);
    let base_nodes = h.dom_nodes().len();

    open_filter_popover(&mut h);
    let venue_sel = widget_ref(&h)
        .filter_popover_venue_select()
        .expect("venue select");
    h.click_node(venue_sel.root());
    h.pump_until_idle(40);
    assert!(venue_sel.is_open());

    h.set_market_scheme(MarketColorScheme::Asia);
    h.pump_until_idle(40);
    assert!(!h.window().has_open_popups());
    assert!(!widget_ref(&h).is_filter_popup_open());
    assert_eq!(h.dom_nodes().len(), base_nodes);

    open_filter_popover(&mut h);
    let venue_sel2 = widget_ref(&h)
        .filter_popover_venue_select()
        .expect("venue select");
    h.click_node(venue_sel2.root());
    h.pump_until_idle(40);
    assert!(venue_sel2.is_open());

    h.set_language(Locale::ZhCn);
    h.pump_until_idle(40);
    assert!(!h.window().has_open_popups());
    assert!(!widget_ref(&h).is_filter_popup_open());
    assert_eq!(h.dom_nodes().len(), base_nodes);

    open_symbol_picker_from_toolbar(&mut h);
    h.set_language(Locale::En);
    h.pump_until_idle(60);
    assert!(!h.window().has_open_popups());
    assert!(widget_ref(&h).symbol_picker().is_none());
    assert_eq!(h.dom_nodes().len(), base_nodes);

    open_filter_popover(&mut h);
    let pop_root = widget_ref(&h)
        .filter_popover_root_node()
        .expect("popover root");
    let venue_sel3 = widget_ref(&h)
        .filter_popover_venue_select()
        .expect("venue select");
    h.click_node(venue_sel3.root());
    h.pump_until_idle(40);
    assert!(h.window().has_open_popups());

    {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).unwrap();
        let _ = h
            .manager
            .add_workspace("Empty", window, reactive, &h.registry, &h.host)
            .expect("switch to empty workspace");
    }
    h.pump_until_idle(40);
    assert!(!h.window().has_open_popups());
    assert!(!h.window().is_alive(pop_root));
    assert!(h.window().children(h.window().portal_root()).is_empty());
}

#[test]
fn bottom_left_stats_window_standard_ghost_select_contract() {
    let rig = Arc::new(FakeLiquidationsRig::new());
    let bin_btc = binance_perp_listing("BTCUSDT", "BTC", "USDT", "0.1", "0.001");
    rig.load_binance(vec![bin_btc.clone()]);

    let mut h = make_harness(
        Arc::clone(&rig),
        None,
        LiquidationsConfig::default(),
        (520.0, 440.0),
    );
    h.pump_until(Duration::from_secs(3), |_| {
        rig.has_channel(&rig.binance_perp_route)
    });
    rig.push_force_order(
        &rig.binance_perp_route,
        &bin_btc.key,
        PositionSide::Short,
        "65000.0",
        "1.000",
        1_700_000_001_000,
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("65000.0"))
    });
    h.pump_until_idle(60);

    let summary_bar = widget_ref(&h).summary_bar_node();
    let window_btn = widget_ref(&h).window_btn_node();
    let (short_metric, _) = widget_ref(&h).summary_metric_nodes();
    assert!(is_descendant(h.window(), window_btn, summary_bar));
    let btn_r = h.rect_of(window_btn);
    let short_r = h.rect_of(short_metric);
    assert!(btn_r.origin.x.value() + btn_r.size.width.value() <= short_r.origin.x.value() + 0.5);

    assert_eq!(
        h.window().a11y_role(window_btn),
        Some(accesskit::Role::ComboBox)
    );
    assert_eq!(h.window().a11y_label(window_btn), Some("Statistics window"));
    let btn_vis = h.window().visual_style(window_btn).expect("select vis");
    assert!(btn_vis.background.is_transparent());
    assert_eq!(btn_vis.border.width.value(), 0.0);

    let children = h.window().children(window_btn);
    assert_eq!(children.len(), 2);
    assert!(h.window().text_content(children[0]).is_some());
    assert_eq!(
        h.window().image_content(children[1]).unwrap().resource_id,
        IconName::ChevronUp.resource_id()
    );

    let slot_rect = h.rect_of(widget_ref(&h).lane_slot_node(StreamLane::Primary));
    h.hover(
        slot_rect.origin.x.value() + slot_rect.size.width.value() * 0.5,
        slot_rect.origin.y.value() + 12.0,
    );
    h.pump_until_idle(30);
    assert!(widget_ref(&h).hover_card_visible());

    h.click_node(window_btn);
    h.pump_until_idle(40);
    assert!(!widget_ref(&h).hover_card_visible());
    assert!(h.window().has_open_popups());
    assert_eq!(
        h.window().image_content(children[1]).unwrap().resource_id,
        IconName::ChevronDown.resource_id()
    );
    let popup_root = h.window().top_popup_root().expect("select popup");
    assert_eq!(
        h.window().a11y_role(popup_root),
        Some(accesskit::Role::ListBox)
    );
    let pop_r = h.rect_of(popup_root);
    assert!(pop_r.origin.y.value() + pop_r.size.height.value() <= btn_r.origin.y.value() + 1.0);
    assert!((pop_r.origin.x.value() - btn_r.origin.x.value()).abs() <= 6.0);

    h.key_tap(KeyCode::ArrowDown, Modifiers::empty());
    h.pump_until_idle(20);
    assert_eq!(
        widget_ref(&h).config().stats_window,
        StatsTimeWindow::Minute15
    );
    h.key_tap(KeyCode::Enter, Modifiers::empty());
    h.pump_until_idle(40);
    assert_eq!(widget_ref(&h).config().stats_window, StatsTimeWindow::Hour1);
    assert!(!h.window().has_open_popups());
    assert_eq!(
        h.window().image_content(children[1]).unwrap().resource_id,
        IconName::ChevronUp.resource_id()
    );

    h.click_node(window_btn);
    h.pump_until_idle(40);
    assert!(h.window().has_open_popups());
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    assert!(!h.window().has_open_popups());
    assert_eq!(
        h.window().image_content(children[1]).unwrap().resource_id,
        IconName::ChevronUp.resource_id()
    );

    h.set_language(Locale::ZhCn);
    h.pump_until_idle(40);
    let zh_btn = widget_ref(&h).window_btn_node();
    assert_eq!(h.window().a11y_label(zh_btn), Some("统计时间窗"));
    h.click_node(zh_btn);
    h.pump_until_idle(40);
    let zh_all_opt = find_node_by_a11y(h.window(), accesskit::Role::ListBoxOption, "全部")
        .expect("zh all option");
    h.click(
        zh_all_opt.x + zh_all_opt.width * 0.5,
        zh_all_opt.y + zh_all_opt.height * 0.5,
    );
    h.pump_until_idle(40);
    assert_eq!(widget_ref(&h).config().stats_window, StatsTimeWindow::All);
    assert!(!h.window().has_open_popups());
}

fn drag_fo_scrollbar(
    harness: &mut WidgetTestHarness,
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

#[test]
fn floating_scrollbar_drag_split_hiding_and_last_row_reachability() {
    let rig = Arc::new(FakeLiquidationsRig::new());
    let bin_btc = binance_perp_listing("BTCUSDT", "BTC", "USDT", "0.1", "0.001");
    rig.load_binance(vec![bin_btc.clone()]);

    let mut h = make_harness(
        Arc::clone(&rig),
        None,
        LiquidationsConfig::default(),
        (520.0, 360.0),
    );
    h.pump_until(Duration::from_secs(3), |_| {
        rig.has_channel(&rig.binance_perp_route)
    });

    for i in 0..80_i64 {
        let side = if i % 2 == 0 {
            PositionSide::Short
        } else {
            PositionSide::Long
        };
        let price = format!("{:.1}", 60000.0 + i as f64);
        rig.push_force_order(
            &rig.binance_perp_route,
            &bin_btc.key,
            side,
            &price,
            "1.000",
            1_700_000_000_000 + i * 100,
        );
    }
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("60079.0"))
    });
    h.pump_until_idle(60);

    let (primary_sb, split_short_sb, split_long_sb, split_btn) = {
        let w = widget_ref(&h);
        (
            w.lane_scrollbar(StreamLane::Primary).clone(),
            w.lane_scrollbar(StreamLane::SplitShort).clone(),
            w.lane_scrollbar(StreamLane::SplitLong).clone(),
            w.mode_button_node(LiquidationsDisplayMode::Split),
        )
    };
    assert!(primary_sb.is_visible());
    assert!(!split_short_sb.is_visible());
    assert!(!split_long_sb.is_visible());

    drag_fo_scrollbar(&mut h, &primary_sb, 500.0);
    assert!(widget_ref(&h).scroll_state(StreamLane::Primary).offset > 0);
    assert_contains_text(h.window(), "60000.0");

    let jump_pill = widget_ref(&h).lane_jump_pill_node(StreamLane::Primary);
    h.click_node(jump_pill);
    h.pump_until_idle(80);
    assert_eq!(widget_ref(&h).scroll_state(StreamLane::Primary).offset, 0);

    h.click_node(split_btn);
    h.pump_until_idle(60);
    assert!(!primary_sb.is_visible());
    assert!(split_short_sb.is_visible());
    assert!(split_long_sb.is_visible());

    drag_fo_scrollbar(&mut h, &split_short_sb, 500.0);
    assert!(widget_ref(&h).scroll_state(StreamLane::SplitShort).offset > 0);
    assert_eq!(widget_ref(&h).scroll_state(StreamLane::SplitLong).offset, 0);
}
