use std::{sync::Arc, time::Duration};

use ahash::{AHashMap, AHashSet};
use data_core::{
    decimal::{Decimal, parse_decimal},
    download::BoxFuture,
    stream::{DataStream, StreamCloseReason, StreamProducer, data_stream_channel},
    time::UnixMillis,
};
use market_model::{
    error::MarketError,
    instrument::{
        CatalogSnapshot, Instrument, ListingInfo, ListingKey, ListingStatus, QuantityKind,
    },
    market::{
        Adjustment, Candle, CandleQuery, ForceOrder, LongShortRatioPoint, MarketTrade,
        OpenInterestPoint, OrderBookSnapshot, OrderBookUpdate, PositionSide, StatsQuery,
        TakerVolumePoint, Ticker, TimeFrame,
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
        OKX_SWAP, ScopeDescriptor, VenueId, VenueMask, VenueRoute,
    },
};
use parking_lot::Mutex;
use proptest::prelude::*;
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use tokio::sync::watch;
use ui::{
    headless::HeadlessBackend,
    math::{LogicalSize, px},
};
use widget::{
    contract::Widget,
    descriptor::InstrumentRole,
    headless::harness::WidgetHarness,
    persistence::{
        PaneContentSpec, PaneId, PaneSpec, VersionedWidgetConfig, WORKSPACES_SCHEMA_VERSION,
        WorkspaceEntry, WorkspaceId, WorkspaceLayout, WorkspacesDocument,
    },
    registry::WidgetRegistry,
};
use widget_liquidations::{
    config::{
        AudioMinNotional, LiquidationsConfig, LiquidationsDisplayMode, MinNotionalFilter,
        StatsTimeWindow,
    },
    engine::{
        LiquidationTier, LiquidationsEngine, MAX_RAW_ORDERS, effective_filter_mask,
        normalize_order_quantities,
    },
    format::{
        format_order_base_qty, format_order_price, format_time_ms, format_time_sec,
        format_usd_notional_compact, format_usd_notional_exact,
    },
    sound::{
        AlertToneKind, CascadeSoundThrottle, DefaultLiquidationsSoundPlayer,
        LiquidationsSoundPlayer, LiquidationsSoundPlayerHandle, NORMAL_SOUND_THROTTLE,
        WHALE_SOUND_THROTTLE,
    },
    symbol_picker::{SymbolPickerModel, SymbolPickerSide},
    widget::LiquidationsWidget,
};

pub(crate) const PERP_CAPS: CapabilitySet = CapabilitySet::EMPTY
    .with(CapabilityId::ForceOrder)
    .with(CapabilityId::Tickers)
    .with(CapabilityId::AllTickers);

pub(crate) const SPOT_CAPS: CapabilitySet = CapabilitySet::EMPTY
    .with(CapabilityId::Tickers)
    .with(CapabilityId::AllTickers);

pub(crate) fn dec(s: &str) -> Decimal {
    parse_decimal(s).expect("valid decimal")
}

pub(crate) fn ts(ms: i64) -> UnixMillis {
    UnixMillis::new(ms).expect("valid ts")
}

pub(crate) fn sym(s: &str) -> SmolStr {
    SmolStr::new(s)
}

#[derive(Default)]
pub(crate) struct SpySoundPlayer {
    played: Mutex<Vec<AlertToneKind>>,
}

impl SpySoundPlayer {
    pub(crate) fn snapshot(&self) -> Vec<AlertToneKind> {
        self.played.lock().clone()
    }

    pub(crate) fn clear(&self) {
        self.played.lock().clear();
    }
}

impl LiquidationsSoundPlayer for SpySoundPlayer {
    fn play(&self, tone: AlertToneKind) {
        self.played.lock().push(tone);
    }
}

pub(crate) struct FakeLiquidationsRig {
    pub hub: InMemoryMarketHub,
    pub binance_perp_route: VenueRoute,
    pub binance_spot_route: VenueRoute,
    pub okx_swap_route: VenueRoute,
    pub hyperliquid_perp_route: VenueRoute,
    scopes: Mutex<Vec<ScopeDescriptor>>,
    listings: Mutex<Vec<ListingInfo>>,
    subscribe_errors: Mutex<AHashMap<VenueRoute, MarketError>>,
    producers: Mutex<AHashMap<VenueRoute, Vec<StreamProducer<ForceOrder>>>>,
    subscribe_counts: Mutex<AHashMap<VenueRoute, usize>>,
}

impl FakeLiquidationsRig {
    pub(crate) fn new() -> Self {
        Self {
            hub: InMemoryMarketHub::new(),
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

    pub(crate) fn load_binance(&self, entries: Vec<ListingInfo>) {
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

    pub(crate) fn load_binance_mixed_perp_and_spot(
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

    pub(crate) fn load_okx(&self, entries: Vec<ListingInfo>) {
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

    pub(crate) fn load_hyperliquid(&self, entries: Vec<ListingInfo>) {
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

    pub(crate) fn set_subscribe_err(&self, route: VenueRoute, error: MarketError) {
        self.subscribe_errors.lock().insert(route, error);
    }

    pub(crate) fn clear_subscribe_err(&self, route: &VenueRoute) {
        self.subscribe_errors.lock().remove(route);
    }

    pub(crate) fn has_channel(&self, route: &VenueRoute) -> bool {
        self.producers
            .lock()
            .get(route)
            .is_some_and(|list| !list.is_empty())
    }

    pub(crate) fn subscribe_count(&self, route: &VenueRoute) -> usize {
        self.subscribe_counts
            .lock()
            .get(route)
            .copied()
            .unwrap_or(0)
    }

    pub(crate) fn push_force_order(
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

    pub(crate) fn close_stream(&self, route: &VenueRoute, reason: StreamCloseReason) {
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

pub(crate) fn binance_perp_listing(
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

pub(crate) fn binance_perp_listing_with_status(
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

pub(crate) fn okx_linear_swap_listing(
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

pub(crate) fn okx_linear_swap_listing_with_status(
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

pub(crate) fn okx_inverse_swap_listing(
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

pub(crate) fn binance_spot_listing(symbol: &str, base: &str, quote: &str) -> ListingInfo {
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

pub(crate) fn hyperliquid_perp_listing(coin: &str) -> ListingInfo {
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

pub(crate) fn make_harness(
    rig: Arc<FakeLiquidationsRig>,
    sound: Option<Arc<SpySoundPlayer>>,
    config: LiquidationsConfig,
    size: (f32, f32),
) -> WidgetHarness {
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
    WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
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
        engine.available_symbols_for_mask(effective_filter_mask(&[VenueId::Binance])),
        vec![sym("BTC/USDC:USDC"), sym("BTC/USDT:USDT")]
    );
    assert_eq!(
        engine.available_symbols_for_mask(effective_filter_mask(&[VenueId::Okx])),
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

proptest! {
    #[test]
    fn proptest_normalize_order_quantities_invariants(
        price_cents in 1_i64..=10_000_000,
        qty_milli in 1_i64..=10_000_000,
        kind_idx in 0_u8..4,
    ) {
        let price = Decimal::new(price_cents, 2);
        let qty = Decimal::new(qty_milli, 3);
        let mut engine = LiquidationsEngine::new();
        let mut info = match kind_idx {
            0 => binance_perp_listing("BTCUSDT", "BTC", "USDT", "0.01", "0.001"),
            1 => {
                let mut q = binance_perp_listing("ETHUSDT", "ETH", "USDT", "0.01", "0.001");
                q.quantity_kind = QuantityKind::QuoteNotional;
                q
            }
            2 => okx_linear_swap_listing("BTC-USDT-SWAP", "BTC", "USDT", "0.01", "1", "0.01"),
            _ => okx_inverse_swap_listing("BTC-USD-SWAP", "BTC", "USD", "0.01", "1", "100"),
        };
        if kind_idx == 1 {
            info.quantity_kind = QuantityKind::QuoteNotional;
        }
        let id = engine.intern_listing(&info);
        let listing = engine.listing(id).expect("listing");
        let (base_qty, notional, notional_f64) = normalize_order_quantities(price, qty, listing);

        prop_assert!(base_qty >= Decimal::ZERO);
        prop_assert!(notional >= Decimal::ZERO);
        prop_assert!(notional_f64.is_finite() && notional_f64 >= 0.0);
        if kind_idx == 0 {
            prop_assert_eq!(base_qty, qty);
            prop_assert_eq!(notional, price.saturating_mul(qty));
        } else if kind_idx == 1 {
            prop_assert_eq!(notional, qty);
        }
    }

    #[test]
    fn proptest_engine_eviction_sort_and_window_summary_invariants(
        orders_spec in prop::collection::vec((0_i64..=7_200_000, 1_i64..=5_000, 1_i64..=500, any::<bool>()), 1..64),
    ) {
        let mut engine = LiquidationsEngine::new();
        let bin_btc = binance_perp_listing("BTCUSDT", "BTC", "USDT", "0.1", "0.001");
        let _ = engine.intern_listing(&bin_btc);
        let mut flash = Vec::new();
        let mut audio = Vec::new();
        let base_ts = 1_700_000_000_000_i64;

        let batch: Vec<ForceOrder> = orders_spec
            .into_iter()
            .map(|(dt, p, q, is_short)| ForceOrder {
                listing: bin_btc.key.clone(),
                position_side: if is_short {
                    PositionSide::Short
                } else {
                    PositionSide::Long
                },
                price: Decimal::new(p * 10, 1),
                quantity: Decimal::new(q, 2),
                timestamp: ts(base_ts + dt),
            })
            .collect();
        engine.ingest_live_batch(&batch, 1.0, &mut flash, &mut audio);

        prop_assert!(engine.raw_len() <= MAX_RAW_ORDERS);
        prop_assert!(engine.unified_rows().len() <= engine.raw_len());
        let rows = engine.unified_rows();
        for pair in rows.iter().collect::<Vec<_>>().windows(2) {
            prop_assert!(pair[0].sort_key() >= pair[1].sort_key());
        }

        for w in [
            StatsTimeWindow::Minute5,
            StatsTimeWindow::Minute15,
            StatsTimeWindow::Hour1,
            StatsTimeWindow::All,
        ] {
            let s = engine.window_summary(w);
            prop_assert!(s.short_usd.is_finite() && s.short_usd >= 0.0);
            prop_assert!(s.long_usd.is_finite() && s.long_usd >= 0.0);
            prop_assert!(s.total_usd.is_finite() && s.total_usd >= 0.0);
            prop_assert!((s.short_ratio + s.long_ratio - 1.0).abs() < 1e-4);
        }
    }

    #[test]
    fn proptest_config_normalize_and_symbol_picker_invariants(
        venue_flags in (any::<bool>(), any::<bool>()),
        avail_indices in prop::collection::btree_set(0_usize..24, 1..16),
        sel_indices in prop::collection::vec(0_usize..28, 0..12),
    ) {
        let mut selected_venues = Vec::new();
        if venue_flags.0 {
            selected_venues.push(VenueId::Okx);
            selected_venues.push(VenueId::Okx);
        }
        if venue_flags.1 {
            selected_venues.push(VenueId::Binance);
        }

        let available: Vec<SmolStr> = avail_indices
            .iter()
            .map(|i| format_smolstr!("SYM{i:02}/USDT:USDT"))
            .collect();
        let selected_raw: Vec<SmolStr> = sel_indices
            .iter()
            .map(|i| format_smolstr!(" SYM{i:02}/USDT:USDT "))
            .collect();

        let mut cfg = LiquidationsConfig {
            selected_venues,
            selected_symbols: selected_raw.clone(),
            ..LiquidationsConfig::default()
        };
        cfg.normalize();
        let unique_syms: AHashSet<&str> = cfg.selected_symbols.iter().map(SmolStr::as_str).collect();
        prop_assert_eq!(unique_syms.len(), cfg.selected_symbols.len());
        prop_assert!(cfg.active_filter_count() <= 3);

        let model = SymbolPickerModel::new(available, &selected_raw);
        let left_ids: AHashSet<usize> = model.visible_ids(SymbolPickerSide::Selected).iter().copied().collect();
        let right_ids: AHashSet<usize> = model.visible_ids(SymbolPickerSide::Available).iter().copied().collect();
        prop_assert!(left_ids.is_disjoint(&right_ids));
        prop_assert_eq!(model.draft_selected().len(), model.total_selected_count());
        prop_assert!(model.total_available_count() <= model.available_count());
    }
}
