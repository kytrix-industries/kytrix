use std::{sync::Arc, time::Duration};

use ahash::AHashMap;
use app_config::{
    settings::Config,
    widget::{VersionedWidgetConfig, WidgetConfigSchemaVersion, decode_or_default},
    workspace::{
        PaneContentSpec, PaneSpec, WORKSPACES_SCHEMA_VERSION, WorkspaceEntry, WorkspaceId,
        WorkspaceLayout, WorkspacesDocument,
    },
};
use app_config_provider::notification::ConfigNotification;
use force_order::{
    ForceOrderConfig, ForceOrderEntry, ForceOrderStore, ForceOrderWidget, MAX_FORCE_ORDERS,
    format::{format_force_order_amount, format_force_order_price, format_force_order_time},
    model::ForceOrderListingMeta,
};
use i18n::language::codes::LanguageCode;
use market_participants_connector::{
    adapter::{
        request::ProtocolRequest,
        response::{NativeForceOrder, NativeListing, ProtocolEvent},
    },
    catalog::{batch::CatalogEntry, source::CatalogSourceId, store::Catalog, test_support as cat},
    connector::{MarketParticipantsConnector, MarketParticipantsConnectorInput},
    error::MarketParticipantError,
    routing::{PERPETUAL_SCOPE, SPOT_SCOPE, SWAP_SCOPE},
    runtime::MarketParticipantNetworkSnapshot,
    test_support::{FakeMarketAdapter, definitions, subscription_channel},
    venue::definition::{CapabilitySupport, ScopeEntry},
};
use market_participants_model::{
    asset::{DerivativeUnderlying, UnderlyingRef},
    decimal::{Fraction, Price, Quantity, Ratio, Tick},
    identifier::{NativeSymbol, ReferenceSourceId, ReferenceTermsVersion, VenueId, VenueScopeId},
    instrument::{Instrument, InstrumentKind, InstrumentTerms, PerpetualTerms},
    listing::{
        continuity::{ListingContinuityKey, ListingContinuityTerms},
        identifiers::{BinanceListingIdentifiers, OkxListingIdentifiers, VenueListingIdentifiers},
        listing_impl::{ListingSnapshot, ListingStatus, VenueListing},
        route::{VenueListingKey, VenueRoute},
        rules::{
            CommonTradingRules, FundingInterval, FundingSchedule, LeverageTier, ListingPrecision,
            MarginMode, MarginProfile, PerpetualMarginTerms, PerpetualRisk, PerpetualTradingRules,
            PriceRule, ProductTradingRules, QuantityRule, TradingRules, VenueTradingPolicy,
        },
        venue::{BinanceProduct, OkxInstrumentType, PriceBasis},
    },
    market::{
        book::ListingForceOrder,
        price::MarketPrice,
        units::{MarketQuantity, PositionSide, QuantityUnit},
    },
    reference::{
        PriceReferenceTerms, ReferenceAggregation, ReferenceObservation, ReferenceObservationKind,
        ReferenceSessionConvention, ReferenceSettlementConvention,
    },
    routing::{
        CapabilityId, IdentifierNormalizationProduct, IdentifierNormalizationRule,
        ListingIdentifierKind, SymbolNormalization,
    },
    settlement::{ContractSize, ContractUnit, DerivativePnlModel},
};
use network::transport::hub::{TransportHub, TransportPolicy};
use parking_lot::Mutex;
use smol_str::SmolStr;
use time::UtcOffset;
use tokio::sync::mpsc::UnboundedSender;
use ui_core::{
    event::Modifiers,
    headless::HeadlessBackend,
    math::{LogicalSize, px},
};
use ui_kit::{kit::IconName, theme::MarketColorScheme};
use widget::{
    prelude::*,
    test_support::{
        WidgetTestHarness, assert_contained_within, assert_contains_text, assert_has_a11y_role,
        assert_no_visible_text_overlap, assert_non_zero_area, assert_not_blank,
        assert_not_contains_text, assert_region_changed, assert_region_non_uniform,
        find_node_by_a11y, find_node_by_text,
    },
};

type EventSender = UnboundedSender<Result<ProtocolEvent, MarketParticipantError>>;

struct FakeForceOrderRig {
    connector: Arc<MarketParticipantsConnector>,
    binance_perp_route: VenueRoute,
    binance_spot_route: VenueRoute,
    okx_swap_route: VenueRoute,
    subscribe_errors: Arc<Mutex<AHashMap<VenueRoute, MarketParticipantError>>>,
    channels: Arc<Mutex<AHashMap<VenueRoute, Vec<EventSender>>>>,
    subscribe_counts: Arc<Mutex<AHashMap<VenueRoute, usize>>>,
}

impl FakeForceOrderRig {
    fn new(runtime: tokio::runtime::Handle) -> Self {
        let snapshot = Arc::new(MarketParticipantNetworkSnapshot::new(Config::default()));
        let notification = ConfigNotification::new(snapshot);
        let catalog = Arc::new(Catalog::new());

        let subscribe_errors: Arc<Mutex<AHashMap<VenueRoute, MarketParticipantError>>> =
            Arc::new(Mutex::new(AHashMap::new()));
        let channels: Arc<Mutex<AHashMap<VenueRoute, Vec<EventSender>>>> =
            Arc::new(Mutex::new(AHashMap::new()));
        let subscribe_counts: Arc<Mutex<AHashMap<VenueRoute, usize>>> =
            Arc::new(Mutex::new(AHashMap::new()));

        let binance = Arc::new(FakeMarketAdapter::new(VenueId::Binance));
        let okx = Arc::new(FakeMarketAdapter::new(VenueId::Okx));

        for adapter in [&binance, &okx] {
            let err_map = Arc::clone(&subscribe_errors);
            let ch_map = Arc::clone(&channels);
            let count_map = Arc::clone(&subscribe_counts);
            adapter.on_subscribe(move |_route, req| match req {
                ProtocolRequest::SubscribeForceOrder(query) => {
                    *count_map.lock().entry(query.route.clone()).or_insert(0) += 1;
                    if let Some(err) = err_map.lock().get(&query.route).cloned() {
                        return Err(err);
                    }
                    let (tx, handle) = subscription_channel();
                    ch_map.lock().entry(query.route).or_default().push(tx);
                    Ok(handle)
                }
                _ => Err(MarketParticipantError::Configuration(SmolStr::new_static(
                    "unexpected subscribe request",
                ))),
            });
        }

        let connector = Arc::new(
            MarketParticipantsConnector::new_with_fake_adapters(
                MarketParticipantsConnectorInput::new(
                    Arc::new(TransportHub::new(TransportPolicy::default())),
                    notification,
                )
                .with_runtime(runtime),
                catalog,
                vec![binance, okx],
            )
            .expect("build fake connector"),
        );

        let binance_perp_route = VenueRoute::new(
            VenueId::Binance,
            VenueScopeId::new(PERPETUAL_SCOPE).expect("perp scope"),
        );
        let binance_spot_route = VenueRoute::new(
            VenueId::Binance,
            VenueScopeId::new(SPOT_SCOPE).expect("spot scope"),
        );
        let okx_swap_route = VenueRoute::new(
            VenueId::Okx,
            VenueScopeId::new(SWAP_SCOPE).expect("swap scope"),
        );

        Self {
            connector,
            binance_perp_route,
            binance_spot_route,
            okx_swap_route,
            subscribe_errors,
            channels,
            subscribe_counts,
        }
    }

    fn load_binance(&self, entries: Vec<CatalogEntry>) {
        self.connector
            .load_fixture(
                &definitions(&[VenueId::Binance]),
                &[],
                &[(self.binance_perp_route.clone(), entries)],
            )
            .expect("load binance perp fixture");
    }

    fn load_binance_mixed_perp_and_spot(
        &self,
        perp_entries: Vec<CatalogEntry>,
        spot_entries: Vec<CatalogEntry>,
    ) {
        let mut normalization = vec![
            IdentifierNormalizationRule::new(
                ListingIdentifierKind::Symbol,
                Some(IdentifierNormalizationProduct::Instrument(
                    InstrumentKind::Perpetual,
                )),
                SymbolNormalization::AsciiCaseInsensitive,
            ),
            IdentifierNormalizationRule::new(
                ListingIdentifierKind::Symbol,
                Some(IdentifierNormalizationProduct::Instrument(
                    InstrumentKind::Spot,
                )),
                SymbolNormalization::AsciiCaseInsensitive,
            ),
            IdentifierNormalizationRule::new(
                ListingIdentifierKind::BinanceInstrument,
                Some(IdentifierNormalizationProduct::Binance(
                    BinanceProduct::Perpetual,
                )),
                SymbolNormalization::AsciiCaseInsensitive,
            ),
            IdentifierNormalizationRule::new(
                ListingIdentifierKind::BinanceInstrument,
                Some(IdentifierNormalizationProduct::Binance(
                    BinanceProduct::Spot,
                )),
                SymbolNormalization::AsciiCaseInsensitive,
            ),
        ];
        normalization.sort_by_key(|rule| (rule.identifier, rule.product));

        let scopes = vec![
            ScopeEntry {
                scope: VenueScopeId::new(PERPETUAL_SCOPE).expect("perp scope"),
                catalog_source: Some(
                    CatalogSourceId::new("binance-usd-m-perp-catalog").expect("source id"),
                ),
                normalization: normalization.clone(),
                capabilities: vec![
                    CapabilitySupport {
                        capability: CapabilityId::MarketCatalog,
                        needs_auth: false,
                    },
                    CapabilitySupport {
                        capability: CapabilityId::ForceOrder,
                        needs_auth: false,
                    },
                ],
            },
            ScopeEntry {
                scope: VenueScopeId::new(SPOT_SCOPE).expect("spot scope"),
                catalog_source: Some(
                    CatalogSourceId::new("binance-spot-catalog").expect("source id"),
                ),
                normalization,
                capabilities: vec![CapabilitySupport {
                    capability: CapabilityId::MarketCatalog,
                    needs_auth: false,
                }],
            },
        ];

        self.connector
            .load_fixture(
                &definitions(&[VenueId::Binance]),
                &[(VenueId::Binance, scopes)],
                &[
                    (self.binance_perp_route.clone(), perp_entries),
                    (self.binance_spot_route.clone(), spot_entries),
                ],
            )
            .expect("load mixed binance fixture");
    }

    fn load_okx(&self, entries: Vec<CatalogEntry>) {
        self.connector
            .load_fixture(
                &definitions(&[VenueId::Okx]),
                &[],
                &[(self.okx_swap_route.clone(), entries)],
            )
            .expect("load okx swap fixture");
    }

    fn set_subscribe_err(&self, route: VenueRoute, error: MarketParticipantError) {
        self.subscribe_errors.lock().insert(route, error);
    }

    fn clear_subscribe_err(&self, route: &VenueRoute) {
        self.subscribe_errors.lock().remove(route);
    }

    fn has_channel(&self, route: &VenueRoute) -> bool {
        self.channels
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
        listing: &VenueListingKey,
        position_side: PositionSide,
        price: &str,
        quantity: &str,
        timestamp: i64,
    ) {
        let senders = self.channels.lock().get(route).cloned().unwrap_or_default();
        assert!(
            !senders.is_empty(),
            "expected active force order subscription for {route}"
        );
        if let Some(last) = senders.last() {
            let _ = last.send(Ok(ProtocolEvent::ForceOrder(NativeListing::new(
                listing.clone(),
                NativeForceOrder {
                    position_side,
                    price: price.parse::<Price>().expect("valid price"),
                    quantity: quantity.parse::<Quantity>().expect("valid quantity"),
                    timestamp,
                },
            ))));
        }
    }

    fn push_error(&self, route: &VenueRoute, error: MarketParticipantError) {
        let senders = self.channels.lock().get(route).cloned().unwrap_or_default();
        assert!(
            !senders.is_empty(),
            "expected active force order subscription for {route}"
        );
        if let Some(last) = senders.last() {
            let _ = last.send(Err(error));
        }
    }
}

fn perpetual_instrument(base_code: &str, quote_code: &str) -> Instrument {
    let base = cat::token(cat::VENUE, base_code);
    let quote = cat::token(cat::VENUE, quote_code);
    let contract_size = ContractSize::new(
        ContractUnit::asset_quantity(Quantity::from(1_u8), quote.clone()).expect("contract unit"),
    )
    .expect("contract size");
    let reference = PriceReferenceTerms {
        underlying: UnderlyingRef::Asset(base.clone()),
        quote_asset: quote.clone(),
        basis: PriceBasis::PerAssetUnit,
        observation: ReferenceObservation {
            source: ReferenceSourceId::new("binance").expect("source id"),
            kind: ReferenceObservationKind::Mark,
        },
        aggregation: ReferenceAggregation::Direct,
        session: ReferenceSessionConvention::Continuous,
        settlement: ReferenceSettlementConvention::Continuous,
        schema_version: ReferenceTermsVersion::new("v1").expect("schema version"),
    }
    .reference_id()
    .expect("reference id");

    Instrument::new(InstrumentTerms::Perpetual(
        PerpetualTerms::new(
            DerivativeUnderlying::new(UnderlyingRef::Asset(base), reference),
            quote.clone(),
            quote,
            contract_size,
            DerivativePnlModel::Linear,
            None,
        )
        .expect("perpetual terms"),
    ))
    .expect("perpetual instrument")
}

fn perpetual_rules(
    base_code: &str,
    quote_code: &str,
    price_tick: &str,
    qty_step: &str,
) -> TradingRules {
    let base = cat::token(cat::VENUE, base_code);
    let quote = cat::token(cat::VENUE, quote_code);
    let initial = Fraction::new("0.1".parse::<Ratio>().expect("initial ratio")).expect("fraction");
    let maintenance =
        Fraction::new("0.05".parse::<Ratio>().expect("maintenance ratio")).expect("fraction");

    TradingRules {
        common: CommonTradingRules {
            price: PriceRule {
                quote_asset: quote.clone(),
                basis: PriceBasis::PerAssetUnit,
                tick: Tick::try_from(price_tick.parse::<Quantity>().expect("price tick"))
                    .expect("tick"),
                minimum: None,
                maximum: None,
            },
            quantity: QuantityRule {
                unit: QuantityUnit::AssetUnits { asset: base },
                step: qty_step.parse::<Quantity>().expect("qty step"),
                minimum: None,
                maximum: None,
            },
            notional: None,
            venue_policy: Arc::new(VenueTradingPolicy::continuous()),
        },
        product: Arc::new(ProductTradingRules::Perpetual(PerpetualTradingRules {
            risk: PerpetualRisk::Published(
                PerpetualMarginTerms::new(
                    MarginProfile::new(MarginMode::Cross, initial, maintenance, quote.clone())
                        .expect("margin profile"),
                    vec![
                        LeverageTier::new(Quantity::from(1_000_u64), 10, maintenance)
                            .expect("leverage tier"),
                    ],
                )
                .expect("margin terms"),
            ),
            funding: FundingSchedule::new(FundingInterval::Adaptive, None, None, quote)
                .expect("funding schedule"),
            open_interest_cap: None,
        })),
    }
}

fn binance_perp_entry(
    route: &VenueRoute,
    base: &str,
    quote: &str,
    symbol: &str,
    price_tick: &str,
    qty_step: &str,
) -> CatalogEntry {
    let instrument = perpetual_instrument(base, quote);
    let key = cat::continuity_key(route, symbol, BinanceProduct::Perpetual);
    let listing = VenueListing::new(
        key.clone(),
        *instrument.id(),
        Some(NativeSymbol::new(symbol).expect("symbol")),
        Vec::new(),
        VenueListingIdentifiers::Binance(BinanceListingIdentifiers {
            product: BinanceProduct::Perpetual,
            future_series: None,
            option_series: None,
        }),
    )
    .expect("binance perp listing");
    let snapshot = ListingSnapshot::new(
        key,
        perpetual_rules(base, quote, price_tick, qty_step),
        ListingStatus::Trading,
        None,
        None,
        0,
    )
    .expect("binance perp snapshot");
    CatalogEntry {
        instrument,
        listing,
        snapshot,
    }
}

fn okx_swap_entry(
    route: &VenueRoute,
    base: &str,
    quote: &str,
    symbol: &str,
    family: &str,
    price_tick: &str,
    qty_step: &str,
) -> CatalogEntry {
    let instrument = perpetual_instrument(base, quote);
    let key = ListingContinuityKey {
        route: route.clone(),
        terms: ListingContinuityTerms::Okx {
            instrument_id: NativeSymbol::new(symbol).expect("okx symbol"),
            instrument_type: OkxInstrumentType::Perpetual,
        },
    }
    .listing_key()
    .expect("okx listing key");
    let listing = VenueListing::new(
        key.clone(),
        *instrument.id(),
        Some(NativeSymbol::new(symbol).expect("okx symbol")),
        Vec::new(),
        VenueListingIdentifiers::Okx(OkxListingIdentifiers {
            instrument_type: OkxInstrumentType::Perpetual,
            instrument_family: Some(NativeSymbol::new(family).expect("okx family")),
            future_series: None,
            option_series: None,
        }),
    )
    .expect("okx swap listing");
    let snapshot = ListingSnapshot::new(
        key,
        perpetual_rules(base, quote, price_tick, qty_step),
        ListingStatus::Trading,
        None,
        None,
        0,
    )
    .expect("okx swap snapshot");
    CatalogEntry {
        instrument,
        listing,
        snapshot,
    }
}

#[test]
fn config_round_trip_descriptor_and_store_formatting_rules() {
    let cfg = ForceOrderConfig;
    let encoded = VersionedWidgetConfig::encode(&cfg).expect("encode config");
    assert_eq!(encoded.schema_version(), WidgetConfigSchemaVersion::V1);
    assert_eq!(encoded.clone().decode::<ForceOrderConfig>(), cfg);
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

    let route = cat::route("binance", PERPETUAL_SCOPE);
    let listing = cat::listing_key(&route, "BTCUSDT");
    let precision = ListingPrecision {
        price_tick: "0.01".parse().expect("tick"),
        quantity_tick: "0.001".parse().expect("step"),
    };
    let make_entry = |ts: i64, price: u64, qty: u64, side: PositionSide, prec| ForceOrderEntry {
        order: ListingForceOrder {
            listing: listing.clone(),
            price: MarketPrice {
                value: Price::from(price),
                quote_asset: cat::token("binance", "USDT"),
                basis: PriceBasis::PerAssetUnit,
            },
            quantity: MarketQuantity::traded(Quantity::from(qty), QuantityUnit::Contracts)
                .expect("traded quantity"),
            position_side: side,
            timestamp: ts,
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
        store.get_newest_first(0).expect("row 0").order.timestamp,
        300
    );
    assert_eq!(
        store.get_newest_first(1).expect("row 1").order.timestamp,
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
        format_force_order_time(1_700_000_000_123, UtcOffset::UTC),
        "22:13:20.123"
    );
    assert_eq!(
        format_force_order_time(
            1_700_000_000_123,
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
        format_force_order_time(max_ts, UtcOffset::from_hms(14, 0, 0).expect("utc+14")),
        "--:--:--.---"
    );
}

#[test]
fn waiting_dynamic_load_multiplexed_two_venues_cap_and_non_perpetual_filtering() {
    let rig_slot: Arc<Mutex<Option<Arc<FakeForceOrderRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);

    let mut harness = WidgetTestHarness::for_widget::<ForceOrderWidget>(
        ForceOrderConfig,
        move |rt, services, _host| {
            let rig = Arc::new(FakeForceOrderRig::new(rt.clone()));
            services.insert(Arc::clone(&rig.connector));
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
    let non_perp_on_perp_route = cat::entry(
        &rig.binance_perp_route,
        cat::spot_token("binance", "SOL", "USDT"),
        "SOLUSDT",
    );
    let spot_only_entry = cat::entry(
        &rig.binance_spot_route,
        cat::spot_token("binance", "BTC", "USDT"),
        "BTCUSDT",
    );
    let btc_perp_key = btc_perp.listing.key.clone();
    let non_perp_key = non_perp_on_perp_route.listing.key.clone();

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
        "ETH-USDT",
        "0.01",
        "0.01",
    );
    let eth_okx_key = eth_okx.listing.key.clone();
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
    let btc_key_slot: Arc<Mutex<Option<VenueListingKey>>> = Arc::new(Mutex::new(None));
    let btc_key_init = Arc::clone(&btc_key_slot);

    let mut harness = WidgetTestHarness::for_widget::<ForceOrderWidget>(
        ForceOrderConfig,
        move |rt, services, _host| {
            let rig = Arc::new(FakeForceOrderRig::new(rt.clone()));
            let btc = binance_perp_entry(
                &rig.binance_perp_route,
                "BTC",
                "USDT",
                "BTCUSDT",
                "0.01",
                "0.001",
            );
            *btc_key_init.lock() = Some(btc.listing.key.clone());
            rig.set_subscribe_err(
                rig.binance_perp_route.clone(),
                MarketParticipantError::ServiceClosed,
            );
            rig.load_binance(vec![btc]);
            services.insert(Arc::clone(&rig.connector));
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
        "ETH-USDT",
        "0.01",
        "0.01",
    );
    let eth_key = eth.listing.key.clone();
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
    rig.push_error(&rig.okx_swap_route, MarketParticipantError::ServiceClosed);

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
    let btc_key_slot: Arc<Mutex<Option<VenueListingKey>>> = Arc::new(Mutex::new(None));
    let btc_key_init = Arc::clone(&btc_key_slot);

    let mut harness = WidgetTestHarness::for_widget::<ForceOrderWidget>(
        ForceOrderConfig,
        move |rt, services, _host| {
            let rig = Arc::new(FakeForceOrderRig::new(rt.clone()));
            let btc = binance_perp_entry(
                &rig.binance_perp_route,
                "BTC",
                "USDT",
                "BTCUSDT",
                "0.01",
                "0.001",
            );
            *btc_key_init.lock() = Some(btc.listing.key.clone());
            rig.load_binance(vec![btc]);
            services.insert(Arc::clone(&rig.connector));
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
    };

    let rig_slot: Arc<Mutex<Option<Arc<FakeForceOrderRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let keys_slot: Arc<Mutex<Option<(VenueListingKey, VenueListingKey)>>> =
        Arc::new(Mutex::new(None));
    let keys_init = Arc::clone(&keys_slot);

    let mut harness = WidgetTestHarness::for_workspace(
        registry,
        document,
        LogicalSize::new(px(1280.0), px(800.0)),
        HeadlessBackend::CpuReference,
        move |rt, services, _host| {
            let rig = Arc::new(FakeForceOrderRig::new(rt.clone()));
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
                "ETH-USDT",
                "0.01",
                "0.01",
            );
            *keys_init.lock() = Some((btc.listing.key.clone(), eth.listing.key.clone()));
            rig.load_binance(vec![btc]);
            rig.load_okx(vec![eth]);
            services.insert(Arc::clone(&rig.connector));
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

    let intl_theme = harness.host.current_theme(&harness.headless.app.reactive);
    let btc_pair_node = find_node_by_text(harness.window(), "BTC").expect("btc pair node");
    let eth_pair_node = find_node_by_text(harness.window(), "ETH").expect("eth pair node");
    let text_color_of = |w: &ui_core::app::Window, id: ui_core::tree::NodeId| {
        w.texts
            .get(id)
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
            .app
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

    let asia_theme = harness.host.current_theme(&harness.headless.app.reactive);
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
            .app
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
            .app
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
            .app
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

    harness.set_language(LanguageCode::ZhCn);
    assert_contains_text(harness.window(), "路由");
    assert_contains_text(harness.window(), "交易对");
    assert_contains_text(harness.window(), "价格");
    assert_contains_text(harness.window(), "数量");
    assert_contains_text(harness.window(), "时间");
    assert_contains_text(harness.window(), "币安");
    assert_contains_text(harness.window(), "欧易");
    assert_no_visible_text_overlap(harness.window());
    harness.set_language(LanguageCode::En);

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
