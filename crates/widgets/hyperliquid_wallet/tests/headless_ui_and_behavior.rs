use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use ahash::AHashMap;
use app_config::{
    settings::Config,
    widget::VersionedWidgetConfig,
    workspace::{
        PaneContentSpec, PaneSpec, WORKSPACES_SCHEMA_VERSION, WorkspaceEntry, WorkspaceId,
        WorkspaceLayout, WorkspacesDocument,
    },
};
use app_config_provider::notification::ConfigNotification;
use hyperliquid_wallet::{
    AddressValidationError, HyperliquidWalletConfig, HyperliquidWalletWidget, MAX_WALLET_ADDRESSES,
    normalize_wallet_address,
};
use i18n::language::codes::LanguageCode;
use market_participants_connector::{
    account::shared::{
        HyperliquidFillDirection, OrderKind, OrderStatus, TimeInForce, TriggerPriceKind,
    },
    adapter::{
        request::ProtocolRequest,
        response::{ProtocolEvent, ProtocolResponse},
    },
    catalog::{
        batch::CatalogEntry, registry::asset::AssetTerms, store::Catalog, test_support as cat,
    },
    connector::{MarketParticipantsConnector, MarketParticipantsConnectorInput},
    error::MarketParticipantError,
    market_participants::model::hyperliquid::{
        HyperliquidTransferDirection, NativeHyperliquidAssetContext,
        NativeHyperliquidHistoricalOrder, NativeHyperliquidLedgerEvent, NativeHyperliquidOpenOrder,
        NativeHyperliquidPerpetualPosition, NativeHyperliquidPerpetualState,
        NativeHyperliquidSpotBalance, NativeHyperliquidSpotPair, NativeHyperliquidSpotState,
        NativeHyperliquidUserFill, NativeHyperliquidWalletUpdate,
    },
    protocol::WalletTarget,
    runtime::MarketParticipantNetworkSnapshot,
    test_support::{FakeMarketAdapter, definitions, subscription_channel},
};
use market_participants_model::{
    asset::{AssetId, DerivativeUnderlying, UnderlyingRef},
    decimal::{Price, ProfitOrLoss, Quantity, SignedQuantity, Tick},
    identifier::{
        IdentifierValue, NativeSymbol, ReferenceSourceId, ReferenceTermsVersion, VenueId,
        VenueScopeId, WalletAddress,
    },
    instrument::{Instrument, InstrumentTerms, PerpetualTerms, SpotTerms},
    listing::{
        continuity::{ListingContinuityKey, ListingContinuityTerms},
        identifiers::{HyperliquidListingIdentifiers, VenueListingIdentifiers},
        listing_impl::{ListingSnapshot, ListingStatus, VenueListing},
        route::{VenueListingKey, VenueRoute},
        rules::{
            CommonTradingRules, FundingInterval, FundingSchedule, LotPolicy, PerpetualRisk,
            PerpetualTradingRules, PriceRule, ProductTradingRules, QuantityRule, ShortSalePolicy,
            SpotTradingRules, TradingRules, VenueTradingPolicy,
        },
        venue::{HyperliquidAssetId, HyperliquidAssetProduct, HyperliquidTokenId, PriceBasis},
    },
    market::units::{QuantityUnit, Side},
    reference::{
        PriceReferenceTerms, ReferenceAggregation, ReferenceObservation, ReferenceObservationKind,
        ReferenceSessionConvention, ReferenceSettlementConvention,
    },
    settlement::{ContractSize, ContractUnit, DerivativePnlModel},
};
use network::transport::hub::{TransportHub, TransportPolicy};
use parking_lot::Mutex;
use smol_str::SmolStr;
use time::UtcOffset;
use tokio::sync::mpsc::UnboundedSender;
use ui_core::{
    event::{KeyCode, Modifiers},
    headless::HeadlessBackend,
    math::{LogicalSize, px},
};
use ui_kit::theme::MarketColorScheme;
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

fn wallet(hex_digit: char) -> WalletAddress {
    let raw = format!("0x{}", hex_digit.to_string().repeat(40));
    WalletAddress::new(raw).expect("valid wallet address")
}

fn hl_token(code: &str) -> AssetId {
    cat::token("hyperliquid", code)
}

fn hl_spot_route() -> VenueRoute {
    VenueRoute::new(
        VenueId::Hyperliquid,
        VenueScopeId::new("core-spot").expect("core-spot"),
    )
}

fn hl_perp_route() -> VenueRoute {
    VenueRoute::new(
        VenueId::Hyperliquid,
        VenueScopeId::new("core-perp").expect("core-perp"),
    )
}

fn hl_spot_entry(
    route: &VenueRoute,
    base: &str,
    quote: &str,
    asset_id: u32,
    base_token_id: u32,
    quote_token_id: u32,
) -> CatalogEntry {
    let base_asset = hl_token(base);
    let quote_asset = hl_token(quote);
    let instrument = Instrument::new(InstrumentTerms::Spot(
        SpotTerms::new(base_asset.clone(), quote_asset.clone()).expect("spot terms"),
    ))
    .expect("spot instrument");
    let key = ListingContinuityKey {
        route: route.clone(),
        terms: ListingContinuityTerms::HyperliquidAsset {
            product: HyperliquidAssetProduct::Spot,
            scope: route.scope.clone(),
            asset_id: HyperliquidAssetId(asset_id),
        },
    }
    .listing_key()
    .expect("spot key");
    let sym = format!("{base}/{quote}");
    let listing = VenueListing::new(
        key.clone(),
        *instrument.id(),
        Some(NativeSymbol::new(&sym).expect("spot symbol")),
        Vec::new(),
        VenueListingIdentifiers::Hyperliquid(HyperliquidListingIdentifiers::Spot {
            asset_id: HyperliquidAssetId(asset_id),
            base_token_id: HyperliquidTokenId(base_token_id),
            quote_token_id: HyperliquidTokenId(quote_token_id),
        }),
    )
    .expect("spot listing");
    let rules = TradingRules {
        common: CommonTradingRules {
            price: PriceRule {
                quote_asset: quote_asset.clone(),
                basis: PriceBasis::PerAssetUnit,
                tick: Tick::try_from("0.01".parse::<Quantity>().expect("tick")).expect("tick"),
                minimum: None,
                maximum: None,
            },
            quantity: QuantityRule {
                unit: QuantityUnit::AssetUnits { asset: base_asset },
                step: "0.01".parse::<Quantity>().expect("step"),
                minimum: None,
                maximum: None,
            },
            notional: None,
            venue_policy: Arc::new(VenueTradingPolicy::continuous()),
        },
        product: Arc::new(ProductTradingRules::Spot(
            SpotTradingRules::new(
                LotPolicy::FractionalAllowed {
                    lot_size: "0.01".parse::<Quantity>().expect("lot"),
                    minimum_fraction: None,
                },
                ShortSalePolicy::Allowed,
            )
            .expect("spot rules"),
        )),
    };
    let snapshot = ListingSnapshot::new(key, rules, ListingStatus::Trading, None, None, 0)
        .expect("spot snapshot");
    CatalogEntry {
        instrument,
        listing,
        snapshot,
    }
}

fn hl_perp_entry(route: &VenueRoute, coin: &str, asset_id: u32) -> CatalogEntry {
    let base = hl_token(coin);
    let quote = hl_token("USDC");
    let reference = PriceReferenceTerms {
        underlying: UnderlyingRef::Asset(base.clone()),
        quote_asset: quote.clone(),
        basis: PriceBasis::PerAssetUnit,
        observation: ReferenceObservation {
            source: ReferenceSourceId::new("hyperliquid").expect("source"),
            kind: ReferenceObservationKind::Mark,
        },
        aggregation: ReferenceAggregation::Direct,
        session: ReferenceSessionConvention::Continuous,
        settlement: ReferenceSettlementConvention::Continuous,
        schema_version: ReferenceTermsVersion::new("v1").expect("v1"),
    }
    .reference_id()
    .expect("ref id");
    let contract_size = ContractSize::new(
        ContractUnit::asset_quantity(Quantity::from(1_u8), base.clone()).expect("unit"),
    )
    .expect("contract size");
    let instrument = Instrument::new(InstrumentTerms::Perpetual(
        PerpetualTerms::new(
            DerivativeUnderlying::new(UnderlyingRef::Asset(base.clone()), reference),
            quote.clone(),
            quote.clone(),
            contract_size,
            DerivativePnlModel::Linear,
            None,
        )
        .expect("perp terms"),
    ))
    .expect("perp instrument");
    let key = ListingContinuityKey {
        route: route.clone(),
        terms: ListingContinuityTerms::HyperliquidAsset {
            product: HyperliquidAssetProduct::Perpetual,
            scope: route.scope.clone(),
            asset_id: HyperliquidAssetId(asset_id),
        },
    }
    .listing_key()
    .expect("perp key");
    let listing = VenueListing::new(
        key.clone(),
        *instrument.id(),
        Some(NativeSymbol::new(coin).expect("coin")),
        Vec::new(),
        VenueListingIdentifiers::Hyperliquid(HyperliquidListingIdentifiers::Perpetual {
            dex: route.scope.clone(),
            asset_id: HyperliquidAssetId(asset_id),
            coin: NativeSymbol::new(coin).expect("coin"),
        }),
    )
    .expect("perp listing");
    let funding = FundingSchedule::new(
        FundingInterval::Fixed {
            interval_millis: 3_600_000,
        },
        None,
        None,
        quote.clone(),
    )
    .expect("funding");
    let rules = TradingRules {
        common: CommonTradingRules {
            price: PriceRule {
                quote_asset: quote,
                basis: PriceBasis::PerAssetUnit,
                tick: Tick::try_from("0.1".parse::<Quantity>().expect("tick")).expect("tick"),
                minimum: None,
                maximum: None,
            },
            quantity: QuantityRule {
                unit: QuantityUnit::AssetUnits { asset: base },
                step: "0.001".parse::<Quantity>().expect("step"),
                minimum: None,
                maximum: None,
            },
            notional: None,
            venue_policy: Arc::new(VenueTradingPolicy::continuous()),
        },
        product: Arc::new(ProductTradingRules::Perpetual(PerpetualTradingRules {
            risk: PerpetualRisk::Unloaded,
            funding,
            open_interest_cap: None,
        })),
    };
    let snapshot = ListingSnapshot::new(key, rules, ListingStatus::Trading, None, None, 0)
        .expect("perp snapshot");
    CatalogEntry {
        instrument,
        listing,
        snapshot,
    }
}

#[derive(Clone)]
struct WalletFixtureData {
    spot_state: NativeHyperliquidSpotState,
    perp_state: NativeHyperliquidPerpetualState,
    open_orders: Vec<NativeHyperliquidOpenOrder>,
    historical_orders: Vec<NativeHyperliquidHistoricalOrder>,
    fills: Vec<NativeHyperliquidUserFill>,
    timeline_fills: Vec<NativeHyperliquidUserFill>,
    ledger: Vec<NativeHyperliquidLedgerEvent>,
}

struct FakeHyperliquidRig {
    connector: Arc<MarketParticipantsConnector>,
    spot_route: VenueRoute,
    perp_route: VenueRoute,
    hype_spot_key: VenueListingKey,
    eth_perp_key: VenueListingKey,
    btc_perp_key: VenueListingKey,
    spot_entry: CatalogEntry,
    eth_entry: CatalogEntry,
    btc_entry: CatalogEntry,
    wallets: Arc<Mutex<AHashMap<WalletAddress, WalletFixtureData>>>,
    fail_wallets: Arc<Mutex<AHashMap<WalletAddress, MarketParticipantError>>>,
    fills_channels: Arc<Mutex<AHashMap<WalletAddress, Vec<EventSender>>>>,
    ledger_channels: Arc<Mutex<AHashMap<WalletAddress, Vec<EventSender>>>>,
    context_channels: Arc<Mutex<Vec<EventSender>>>,
    refresh_count: Arc<AtomicUsize>,
    block_spot_fetch: Arc<AtomicBool>,
}

impl FakeHyperliquidRig {
    fn new(runtime: tokio::runtime::Handle) -> Self {
        let spot_route = hl_spot_route();
        let perp_route = hl_perp_route();
        let spot_entry = hl_spot_entry(&spot_route, "HYPE", "USDC", 10_001, 150, 0);
        let eth_entry = hl_perp_entry(&perp_route, "ETH", 1);
        let btc_entry = hl_perp_entry(&perp_route, "BTC", 2);
        let hype_spot_key = spot_entry.listing.key.clone();
        let eth_perp_key = eth_entry.listing.key.clone();
        let btc_perp_key = btc_entry.listing.key.clone();

        let wallets: Arc<Mutex<AHashMap<WalletAddress, WalletFixtureData>>> =
            Arc::new(Mutex::new(AHashMap::new()));
        let fail_wallets: Arc<Mutex<AHashMap<WalletAddress, MarketParticipantError>>> =
            Arc::new(Mutex::new(AHashMap::new()));
        let fills_channels: Arc<Mutex<AHashMap<WalletAddress, Vec<EventSender>>>> =
            Arc::new(Mutex::new(AHashMap::new()));
        let ledger_channels: Arc<Mutex<AHashMap<WalletAddress, Vec<EventSender>>>> =
            Arc::new(Mutex::new(AHashMap::new()));
        let context_channels: Arc<Mutex<Vec<EventSender>>> = Arc::new(Mutex::new(Vec::new()));
        let refresh_count = Arc::new(AtomicUsize::new(0));
        let block_spot_fetch = Arc::new(AtomicBool::new(false));

        let adapter = Arc::new(FakeMarketAdapter::new(VenueId::Hyperliquid));

        let exec_wallets = Arc::clone(&wallets);
        let exec_fails = Arc::clone(&fail_wallets);
        let exec_refresh = Arc::clone(&refresh_count);
        let exec_block = Arc::clone(&block_spot_fetch);
        adapter.on_execute(move |_route, req| {
            let addr = req.wallet_target().and_then(|target| match target {
                WalletTarget::Public { address, .. } => Some(address.clone()),
                WalletTarget::Route { .. } => None,
            });
            if let Some(a) = &addr
                && let Some(err) = exec_fails.lock().get(a).cloned()
            {
                return Err(err);
            }
            match req {
                ProtocolRequest::FetchHyperliquidSpotPairs(_) => {
                    Ok(ProtocolResponse::HyperliquidSpotPairs(vec![
                        NativeHyperliquidSpotPair {
                            coin: IdentifierValue::new("HYPE/USDC").expect("coin"),
                            base_token: hl_token("HYPE"),
                            quote_token: hl_token("USDC"),
                            asset_id: HyperliquidAssetId(10_001),
                        },
                    ]))
                }
                ProtocolRequest::FetchHyperliquidSpotState(_) => {
                    if exec_block.load(Ordering::Acquire) {
                        return Err(MarketParticipantError::ServiceClosed);
                    }
                    exec_refresh.fetch_add(1, Ordering::AcqRel);
                    let a = addr.expect("wallet addr");
                    let state = exec_wallets
                        .lock()
                        .get(&a)
                        .map(|w| w.spot_state.clone())
                        .unwrap_or(NativeHyperliquidSpotState {
                            balances: Vec::new(),
                        });
                    Ok(ProtocolResponse::HyperliquidSpotState(state))
                }
                ProtocolRequest::FetchHyperliquidPerpetualState(_) => {
                    let a = addr.expect("wallet addr");
                    let state = exec_wallets
                        .lock()
                        .get(&a)
                        .map(|w| w.perp_state.clone())
                        .unwrap_or(NativeHyperliquidPerpetualState {
                            positions: Vec::new(),
                        });
                    Ok(ProtocolResponse::HyperliquidPerpetualState(state))
                }
                ProtocolRequest::FetchHyperliquidOpenOrders(_) => {
                    let a = addr.expect("wallet addr");
                    let orders = exec_wallets
                        .lock()
                        .get(&a)
                        .map(|w| w.open_orders.clone())
                        .unwrap_or_default();
                    Ok(ProtocolResponse::HyperliquidOpenOrders(orders))
                }
                ProtocolRequest::FetchHyperliquidHistoricalOrders(_) => {
                    let a = addr.expect("wallet addr");
                    let orders = exec_wallets
                        .lock()
                        .get(&a)
                        .map(|w| w.historical_orders.clone())
                        .unwrap_or_default();
                    Ok(ProtocolResponse::HyperliquidHistoricalOrders(orders))
                }
                ProtocolRequest::FetchHyperliquidUserFills { .. } => {
                    let a = addr.expect("wallet addr");
                    let fills = exec_wallets
                        .lock()
                        .get(&a)
                        .map(|w| w.fills.clone())
                        .unwrap_or_default();
                    Ok(ProtocolResponse::HyperliquidUserFills(fills))
                }
                ProtocolRequest::FetchHyperliquidUserFillsByTime(_) => {
                    let a = addr.expect("wallet addr");
                    let fills = exec_wallets
                        .lock()
                        .get(&a)
                        .map(|w| w.timeline_fills.clone())
                        .unwrap_or_default();
                    Ok(ProtocolResponse::HyperliquidUserFills(fills))
                }
                ProtocolRequest::FetchHyperliquidUserLedger { .. } => {
                    exec_refresh.fetch_add(1, Ordering::AcqRel);
                    let a = addr.expect("wallet addr");
                    let events = exec_wallets
                        .lock()
                        .get(&a)
                        .map(|w| w.ledger.clone())
                        .unwrap_or_default();
                    Ok(ProtocolResponse::HyperliquidLedger(events))
                }
                _ => Err(MarketParticipantError::Configuration(SmolStr::new_static(
                    "unexpected execute request",
                ))),
            }
        });

        let sub_fails = Arc::clone(&fail_wallets);
        let sub_fills = Arc::clone(&fills_channels);
        let sub_ledger = Arc::clone(&ledger_channels);
        let sub_contexts = Arc::clone(&context_channels);
        adapter.on_subscribe(move |_route, req| {
            let addr = req.wallet_target().and_then(|target| match target {
                WalletTarget::Public { address, .. } => Some(address.clone()),
                WalletTarget::Route { .. } => None,
            });
            if let Some(a) = &addr
                && let Some(err) = sub_fails.lock().get(a).cloned()
            {
                return Err(err);
            }
            let (tx, handle) = subscription_channel();
            match req {
                ProtocolRequest::SubscribeHyperliquidUserFills(_) => {
                    let a = addr.expect("wallet addr");
                    sub_fills.lock().entry(a).or_default().push(tx);
                }
                ProtocolRequest::SubscribeHyperliquidUserLedger(_) => {
                    let a = addr.expect("wallet addr");
                    sub_ledger.lock().entry(a).or_default().push(tx);
                }
                ProtocolRequest::SubscribeHyperliquidFastContexts(_) => {
                    sub_contexts.lock().push(tx);
                }
                _ => {
                    return Err(MarketParticipantError::Configuration(SmolStr::new_static(
                        "unexpected subscribe request",
                    )));
                }
            }
            Ok(handle)
        });

        let snapshot = Arc::new(MarketParticipantNetworkSnapshot::new(Config::default()));
        let notification = ConfigNotification::new(snapshot);
        let catalog = Arc::new(Catalog::new());
        let connector = Arc::new(
            MarketParticipantsConnector::new_with_fake_adapters(
                MarketParticipantsConnectorInput::new(
                    Arc::new(TransportHub::new(TransportPolicy::default())),
                    notification,
                )
                .with_runtime(runtime),
                catalog,
                vec![adapter],
            )
            .expect("fake hyperliquid connector"),
        );

        Self {
            connector,
            spot_route,
            perp_route,
            hype_spot_key,
            eth_perp_key,
            btc_perp_key,
            spot_entry,
            eth_entry,
            btc_entry,
            wallets,
            fail_wallets,
            fills_channels,
            ledger_channels,
            context_channels,
            refresh_count,
            block_spot_fetch,
        }
    }

    fn load_hyperliquid(&self) {
        cat::install_asset_terms(
            self.connector.catalog(),
            &[
                AssetTerms::CryptoToken(cat::token_terms("hyperliquid", "USDC")),
                AssetTerms::CryptoToken(cat::token_terms("hyperliquid", "HYPE")),
                AssetTerms::CryptoToken(cat::token_terms("hyperliquid", "ETH")),
                AssetTerms::CryptoToken(cat::token_terms("hyperliquid", "BTC")),
            ],
        );
        self.connector
            .load_fixture(
                &definitions(&[VenueId::Hyperliquid]),
                &[],
                &[
                    (self.spot_route.clone(), vec![self.spot_entry.clone()]),
                    (
                        self.perp_route.clone(),
                        vec![self.eth_entry.clone(), self.btc_entry.clone()],
                    ),
                ],
            )
            .expect("load hyperliquid fixture");
    }

    fn seed_default_wallet(&self, address: &WalletAddress, now_ms: i64) {
        let fixed_ts: i64 = 1_735_689_600_000;
        let fill_recent_ts = now_ms - 60 * 60 * 1_000;
        let spot_state = NativeHyperliquidSpotState {
            balances: vec![
                NativeHyperliquidSpotBalance {
                    coin: hl_token("USDC"),
                    total: "1000".parse::<SignedQuantity>().expect("usdc"),
                    hold: SignedQuantity::ZERO,
                },
                NativeHyperliquidSpotBalance {
                    coin: hl_token("HYPE"),
                    total: "20".parse::<SignedQuantity>().expect("hype"),
                    hold: SignedQuantity::ZERO,
                },
            ],
        };
        let perp_state = NativeHyperliquidPerpetualState {
            positions: vec![NativeHyperliquidPerpetualPosition {
                listing: self.eth_perp_key.clone(),
                size: "2".parse::<SignedQuantity>().expect("size"),
                entry_price: Some("2800".parse::<Price>().expect("entry")),
                mark_price: Some("3000".parse::<Price>().expect("mark")),
                liquidation_price: Some("2100".parse::<Price>().expect("liq")),
                position_value: Some("6000".parse::<Quantity>().expect("val")),
                unrealized_pnl: "400".parse::<ProfitOrLoss>().expect("upnl"),
                margin: Some("1200".parse::<Quantity>().expect("margin")),
                funding_since_open: "-12.5".parse::<ProfitOrLoss>().expect("funding"),
            }],
        };
        let open_orders = vec![NativeHyperliquidOpenOrder {
            listing: self.btc_perp_key.clone(),
            side: Side::Buy,
            quantity: "0.5".parse::<Quantity>().expect("qty"),
            price: "92000".parse::<Price>().expect("price"),
            status: OrderStatus::Open,
            kind: OrderKind::StopLimit {
                price: "92000".parse::<Price>().expect("limit"),
                trigger_price: "91500".parse::<Price>().expect("trigger"),
                trigger_price_kind: TriggerPriceKind::Mark,
                time_in_force: TimeInForce::GoodTillCancelled,
            },
            reduce_only: true,
            timestamp: fixed_ts,
            order_id: IdentifierValue::new("ord-open-1").expect("oid"),
        }];
        let historical_orders = vec![NativeHyperliquidHistoricalOrder {
            listing: self.eth_perp_key.clone(),
            side: Side::Sell,
            quantity: "1.25".parse::<Quantity>().expect("qty"),
            price: "3100".parse::<Price>().expect("price"),
            kind: OrderKind::Limit {
                price: "3100".parse::<Price>().expect("price"),
                time_in_force: TimeInForce::GoodTillCancelled,
            },
            reduce_only: false,
            status: IdentifierValue::new("filled").expect("status"),
            timestamp: fixed_ts,
            order_id: IdentifierValue::new("ord-hist-1").expect("oid"),
        }];
        let trade_fill = NativeHyperliquidUserFill {
            address: address.clone(),
            listing: self.eth_perp_key.clone(),
            side: Side::Buy,
            quantity: "1.5".parse::<Quantity>().expect("qty"),
            price: "2800".parse::<Price>().expect("price"),
            timestamp: fixed_ts,
            start_position: "0.5".parse::<SignedQuantity>().expect("start"),
            closed_pnl: "125.5".parse::<ProfitOrLoss>().expect("cpnl"),
            fee: "-2.1".parse::<ProfitOrLoss>().expect("fee"),
            fee_asset: hl_token("USDC"),
            hash: Some(IdentifierValue::new("0xfill1").expect("hash")),
            tid: 1001,
            liquidation: false,
            direction: Some(HyperliquidFillDirection::OpenLong),
        };
        let timeline_fill = NativeHyperliquidUserFill {
            timestamp: fill_recent_ts,
            tid: 1002,
            ..trade_fill.clone()
        };
        let ledger = vec![NativeHyperliquidLedgerEvent {
            address: address.clone(),
            timestamp: fixed_ts,
            hash: IdentifierValue::new("0xled1").expect("hash"),
            coin: Some(hl_token("USDC")),
            kind: IdentifierValue::new("deposit").expect("kind"),
            amount: Some("1000".parse::<SignedQuantity>().expect("amt")),
            value: Some("1000".parse::<SignedQuantity>().expect("val")),
            transfer_direction: Some(HyperliquidTransferDirection::Incoming),
            related_wallet: None,
            liquidated_notional: None,
            liquidated_positions: Vec::new(),
        }];

        self.wallets.lock().insert(
            address.clone(),
            WalletFixtureData {
                spot_state,
                perp_state,
                open_orders,
                historical_orders,
                fills: vec![trade_fill],
                timeline_fills: vec![timeline_fill],
                ledger,
            },
        );
    }

    fn set_wallet_error(&self, address: &WalletAddress, error: MarketParticipantError) {
        self.fail_wallets.lock().insert(address.clone(), error);
    }

    fn clear_wallet_error(&self, address: &WalletAddress) {
        self.fail_wallets.lock().remove(address);
    }

    fn push_fills(
        &self,
        address: &WalletAddress,
        is_snapshot: bool,
        fills: Vec<NativeHyperliquidUserFill>,
    ) {
        let senders = self
            .fills_channels
            .lock()
            .get(address)
            .cloned()
            .unwrap_or_default();
        assert!(!senders.is_empty(), "expected fills subscription");
        if let Some(tx) = senders.last() {
            let _ = tx.send(Ok(ProtocolEvent::HyperliquidWalletUpdate(
                NativeHyperliquidWalletUpdate::UserFills { is_snapshot, fills },
            )));
        }
    }

    fn push_ledger(
        &self,
        address: &WalletAddress,
        is_snapshot: bool,
        events: Vec<NativeHyperliquidLedgerEvent>,
    ) {
        let senders = self
            .ledger_channels
            .lock()
            .get(address)
            .cloned()
            .unwrap_or_default();
        assert!(!senders.is_empty(), "expected ledger subscription");
        if let Some(tx) = senders.last() {
            let _ = tx.send(Ok(ProtocolEvent::HyperliquidWalletUpdate(
                NativeHyperliquidWalletUpdate::UserLedger {
                    is_snapshot,
                    events,
                },
            )));
        }
    }

    fn push_fast_contexts(&self, contexts: Vec<NativeHyperliquidAssetContext>) {
        let senders = self.context_channels.lock().clone();
        for tx in senders {
            let _ = tx.send(Ok(ProtocolEvent::HyperliquidWalletUpdate(
                NativeHyperliquidWalletUpdate::FastAssetContexts {
                    contexts: contexts.clone(),
                },
            )));
        }
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock")
        .as_millis() as i64
}

fn decode_saved_config(harness: &WidgetTestHarness) -> HyperliquidWalletConfig {
    let doc = harness
        .spy
        .last_saved_document()
        .expect("saved workspace document");
    let entry = doc.entries.first().expect("workspace entry");
    fn find(layout: &WorkspaceLayout) -> Option<HyperliquidWalletConfig> {
        match layout {
            WorkspaceLayout::Pane { pane } => match &pane.content {
                PaneContentSpec::Widget { widget_id, config }
                    if widget_id.as_str() == "kytrix.hyperliquid_wallet" =>
                {
                    Some(app_config::widget::decode_or_default::<
                        HyperliquidWalletConfig,
                    >(config.clone()))
                }
                _ => None,
            },
            WorkspaceLayout::Split { head, tail, .. } => find(head).or_else(|| find(tail)),
        }
    }
    find(&entry.layout).expect("hyperliquid_wallet pane in saved document")
}

#[test]
fn config_normalization_duplicates_and_cap_validation() {
    let raw_upper = format!("  {}  ", "AbCdEf0123".repeat(4));
    let normalized = normalize_wallet_address(&raw_upper).expect("without 0x normalizes");
    assert_eq!(normalized.as_str(), format!("0x{}", "abcdef0123".repeat(4)));

    let with_0x = normalize_wallet_address(&format!("0X{}", "AbCdEf0123".repeat(4)))
        .expect("with 0X normalizes");
    assert_eq!(with_0x, normalized);

    assert_eq!(
        normalize_wallet_address("   "),
        Err(AddressValidationError::Empty)
    );
    assert_eq!(
        normalize_wallet_address("0x1234"),
        Err(AddressValidationError::Invalid)
    );
    assert_eq!(
        normalize_wallet_address(&format!("0x{}", "g".repeat(40))),
        Err(AddressValidationError::Invalid)
    );

    let empty: HyperliquidWalletConfig = serde_json::from_str("{}").expect("empty default");
    assert!(empty.addresses.is_empty());

    let mixed_json = serde_json::json!({
        "addresses": [
            format!("0X{}", "A".repeat(40)),
            "B".repeat(40)
        ]
    })
    .to_string();
    let decoded: HyperliquidWalletConfig =
        serde_json::from_str(&mixed_json).expect("mixed normalization");
    assert_eq!(decoded.addresses, vec![wallet('a'), wallet('b')]);

    let encoded = VersionedWidgetConfig::encode(&decoded).expect("encode V1");
    assert_eq!(encoded.decode::<HyperliquidWalletConfig>(), decoded);

    let dup_json = serde_json::json!({
        "addresses": [
            format!("0x{}", "a".repeat(40)),
            "A".repeat(40)
        ]
    })
    .to_string();
    assert!(
        serde_json::from_str::<HyperliquidWalletConfig>(&dup_json).is_err(),
        "case-insensitive duplicate must be rejected"
    );

    let ten: Vec<String> = (0..MAX_WALLET_ADDRESSES)
        .map(|i| format!("0x{:040x}", i + 1))
        .collect();
    let ten_json = serde_json::json!({ "addresses": ten }).to_string();
    let decoded_ten: HyperliquidWalletConfig =
        serde_json::from_str(&ten_json).expect("10 addresses allowed");
    assert_eq!(decoded_ten.addresses.len(), MAX_WALLET_ADDRESSES);

    let eleven: Vec<String> = (0..=MAX_WALLET_ADDRESSES)
        .map(|i| format!("0x{:040x}", i + 1))
        .collect();
    let eleven_json = serde_json::json!({ "addresses": eleven }).to_string();
    assert!(
        serde_json::from_str::<HyperliquidWalletConfig>(&eleven_json).is_err(),
        "11 addresses must be rejected"
    );
}

#[test]
fn waiting_to_loaded_add_wallet_via_ui_and_overview_card() {
    let rig_slot: Arc<Mutex<Option<Arc<FakeHyperliquidRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let target_wallet = wallet('a');
    let now = now_ms();
    let target_init = target_wallet.clone();

    let mut harness = WidgetTestHarness::for_widget::<HyperliquidWalletWidget>(
        HyperliquidWalletConfig::default(),
        move |rt, services, _host| {
            let rig = Arc::new(FakeHyperliquidRig::new(rt.clone()));
            rig.seed_default_wallet(&target_init, now);
            services.insert(Arc::clone(&rig.connector));
            *rig_init.lock() = Some(rig);
        },
    );

    assert_contains_text(harness.window(), "Hyperliquid is not loaded");
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(60).idle);

    let rig = rig_slot.lock().clone().expect("rig");
    rig.load_hyperliquid();
    harness.bump_catalog();

    harness.pump_until(Duration::from_secs(2), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("No monitored wallets yet."))
    });
    assert_no_visible_text_overlap(harness.window());

    harness.click_a11y(accesskit::Role::Button, "Manage monitored addresses");
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Dialog,
        "Manage monitored addresses",
    );
    assert_contains_text(harness.window(), "Monitored/limit 0/10");

    harness.click_a11y(accesskit::Role::TextInput, "Wallet Address");
    harness.type_text("not-an-address");
    harness.key_tap(KeyCode::Enter, Modifiers::empty());
    assert_contains_text(harness.window(), "Invalid address");
    assert_has_a11y_role(harness.window(), accesskit::Role::Alert, "Invalid address");

    for _ in 0..16 {
        harness.key_tap(KeyCode::Backspace, Modifiers::empty());
    }
    let uppercase_no_0x = "A".repeat(40);
    harness.type_text(&uppercase_no_0x);
    harness.key_tap(KeyCode::Enter, Modifiers::empty());

    assert_contains_text(harness.window(), "Monitored/limit 1/10");
    assert_contains_text(harness.window(), target_wallet.as_str());

    let dup_with_0x = format!("0X{}", "A".repeat(40));
    harness.type_text(&dup_with_0x);
    harness.key_tap(KeyCode::Enter, Modifiers::empty());
    assert_contains_text(harness.window(), "Address is already monitored");

    harness.click_a11y(accesskit::Role::Button, "Close");
    let saved = decode_saved_config(&harness);
    assert_eq!(saved.addresses, vec![target_wallet.clone()]);

    harness.pump_until(Duration::from_secs(3), |h| {
        let texts = h.visible_texts();
        texts.iter().any(|t| t.contains("1,000.00"))
            && texts.iter().any(|t| t.contains("6,000.00"))
            && texts.iter().any(|t| t.contains("+400.00"))
    });

    let card_node = find_node_by_a11y(
        harness.window(),
        accesskit::Role::Group,
        target_wallet.as_str(),
    )
    .expect("wallet overview card");
    assert!(
        (card_node.height - 225.0).abs() <= 1.0,
        "expected 225px overview card, got {}",
        card_node.height
    );
    assert_non_zero_area(harness.window(), card_node.id);
    let container = harness
        .manager
        .stage()
        .pane_container(&harness.primary_pane)
        .expect("pane container");
    assert_contained_within(harness.window(), card_node.id, container, 2.0);

    let timeline_node = find_node_by_a11y(
        harness.window(),
        accesskit::Role::Image,
        "Activity timeline:",
    )
    .expect("timeline canvas");
    assert_non_zero_area(harness.window(), timeline_node.id);
    let timeline_rect = harness.rect_of(timeline_node.id);
    let img = harness.readback();
    assert_not_blank(&img);
    assert_region_non_uniform(&img, timeline_rect);

    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(120).idle);
}

#[test]
fn ten_address_cap_enforced_in_dialog_ui() {
    let ten_wallets: Vec<WalletAddress> = (1..=MAX_WALLET_ADDRESSES)
        .map(|i| WalletAddress::new(format!("0x{:040x}", i)).expect("valid"))
        .collect();
    let now = now_ms();
    let init_wallets = ten_wallets.clone();

    let mut harness = WidgetTestHarness::for_widget::<HyperliquidWalletWidget>(
        HyperliquidWalletConfig {
            addresses: ten_wallets,
        },
        move |rt, services, _host| {
            let rig = Arc::new(FakeHyperliquidRig::new(rt.clone()));
            for w in &init_wallets {
                rig.seed_default_wallet(w, now);
            }
            rig.load_hyperliquid();
            services.insert(Arc::clone(&rig.connector));
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("6,000.00"))
    });

    harness.click_a11y(accesskit::Role::Button, "Manage monitored addresses");
    assert_contains_text(harness.window(), "Monitored/limit 10/10");

    harness.click_a11y(accesskit::Role::TextInput, "Wallet Address");
    harness.type_text(&format!("0x{:040x}", 99));
    harness.key_tap(KeyCode::Enter, Modifiers::empty());
    assert_contains_text(harness.window(), "Monitoring limit reached");
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Alert,
        "Monitoring limit reached",
    );

    harness.click_a11y(accesskit::Role::Button, "Close");
    assert!(harness.pump_until_idle(120).idle);
}

#[test]
fn live_fill_and_ledger_updates_timeline_hover_and_copy_without_navigation() {
    let rig_slot: Arc<Mutex<Option<Arc<FakeHyperliquidRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let addr = wallet('c');
    let now = now_ms();
    let addr_init = addr.clone();

    let mut harness = WidgetTestHarness::for_widget::<HyperliquidWalletWidget>(
        HyperliquidWalletConfig {
            addresses: vec![addr.clone()],
        },
        move |rt, services, _host| {
            let rig = Arc::new(FakeHyperliquidRig::new(rt.clone()));
            rig.seed_default_wallet(&addr_init, now);
            rig.load_hyperliquid();
            services.insert(Arc::clone(&rig.connector));
            *rig_init.lock() = Some(rig);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        let texts = h.visible_texts();
        texts.iter().any(|t| t.contains("1,000.00")) && texts.iter().any(|t| t.contains("+400.00"))
    });

    let timeline_node = find_node_by_a11y(
        harness.window(),
        accesskit::Role::Image,
        "Activity timeline:",
    )
    .expect("timeline");
    let timeline_rect = harness.rect_of(timeline_node.id);
    let before_img = harness.readback();

    let rig = rig_slot.lock().clone().expect("rig");
    rig.push_ledger(
        &addr,
        false,
        vec![NativeHyperliquidLedgerEvent {
            address: addr.clone(),
            timestamp: now - 5_000,
            hash: IdentifierValue::new("0xled-live-1").expect("hash"),
            coin: Some(hl_token("USDC")),
            kind: IdentifierValue::new("deposit").expect("kind"),
            amount: Some("500".parse::<SignedQuantity>().expect("amt")),
            value: Some("500".parse::<SignedQuantity>().expect("val")),
            transfer_direction: Some(HyperliquidTransferDirection::Incoming),
            related_wallet: None,
            liquidated_notional: None,
            liquidated_positions: Vec::new(),
        }],
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("1,500.00"))
    });

    let sell_ts = now - 3 * 60 * 60 * 1_000;
    rig.push_fills(
        &addr,
        false,
        vec![NativeHyperliquidUserFill {
            address: addr.clone(),
            listing: rig.eth_perp_key.clone(),
            side: Side::Sell,
            quantity: "1".parse::<Quantity>().expect("qty"),
            price: "3200".parse::<Price>().expect("price"),
            timestamp: sell_ts,
            start_position: "2".parse::<SignedQuantity>().expect("start"),
            closed_pnl: "400".parse::<ProfitOrLoss>().expect("cpnl"),
            fee: "-1".parse::<ProfitOrLoss>().expect("fee"),
            fee_asset: hl_token("USDC"),
            hash: Some(IdentifierValue::new("0xfill-live-2").expect("hash")),
            tid: 2002,
            liquidation: false,
            direction: Some(HyperliquidFillDirection::CloseLong),
        }],
    );
    rig.push_fast_contexts(vec![
        NativeHyperliquidAssetContext {
            listing: rig.eth_perp_key.clone(),
            mark_price: Some("3500".parse::<Price>().expect("mark")),
            mid_price: Some("3500".parse::<Price>().expect("mid")),
        },
        NativeHyperliquidAssetContext {
            listing: rig.hype_spot_key.clone(),
            mark_price: Some("25".parse::<Price>().expect("hype mark")),
            mid_price: Some("25".parse::<Price>().expect("hype mid")),
        },
    ]);

    harness.pump_until(Duration::from_secs(3), |h| {
        let texts = h.visible_texts();
        texts.iter().any(|t| t.contains("2,000.00"))
            && texts.iter().any(|t| t.contains("3,500.00"))
            && texts.iter().any(|t| t.contains("+700.00"))
    });

    let after_img = harness.readback();
    assert_region_changed(&before_img, &after_img, timeline_rect, 0.002);

    let plot_x = timeline_rect.origin.x.value() + 56.0;
    let plot_w = (timeline_rect.size.width.value() - 56.0 - 48.0).max(24.0);
    let hover_x = plot_x + plot_w * 0.5;
    let hover_y = timeline_rect.origin.y.value() + 82.0;
    harness.hover(hover_x, hover_y);
    harness.pump_frames(3, 16.6);
    assert_has_a11y_role(harness.window(), accesskit::Role::Tooltip, "Sell marker");
    assert_contains_text(harness.window(), "ETH Close Long");
    assert_no_visible_text_overlap(harness.window());

    harness.hover(4.0, 4.0);
    harness.pump_frames(2, 16.6);
    assert_not_contains_text(harness.window(), "ETH Close Long");

    harness.spy.clear_clipboard();
    harness.click_a11y(accesskit::Role::Button, "Copy wallet address");
    assert_eq!(harness.spy.clipboard(), vec![SmolStr::new(addr.as_str())]);
    assert_has_a11y_role(harness.window(), accesskit::Role::Group, addr.as_str());
    assert_not_contains_text(harness.window(), "Spot positions");

    rig.push_fills(&addr, true, Vec::new());
    rig.push_fills(&addr, true, Vec::new());
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("6,000.00"))
    });
    assert!(harness.pump_until_idle(120).idle);
}

#[test]
fn detail_page_all_six_tabs_refresh_timezone_and_back_to_overview() {
    let rig_slot: Arc<Mutex<Option<Arc<FakeHyperliquidRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let addr = wallet('d');
    let now = now_ms();
    let addr_init = addr.clone();

    let mut harness = WidgetTestHarness::for_widget::<HyperliquidWalletWidget>(
        HyperliquidWalletConfig {
            addresses: vec![addr.clone()],
        },
        move |rt, services, _host| {
            let rig = Arc::new(FakeHyperliquidRig::new(rt.clone()));
            rig.seed_default_wallet(&addr_init, now);
            rig.load_hyperliquid();
            services.insert(Arc::clone(&rig.connector));
            *rig_init.lock() = Some(rig);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("6,000.00"))
    });

    let card = find_node_by_a11y(harness.window(), accesskit::Role::Group, addr.as_str())
        .expect("overview card");
    harness.click(card.x + 80.0, card.y + 52.0);

    harness.pump_until(Duration::from_secs(3), |h| {
        let texts = h.visible_texts();
        texts.iter().any(|t| t.contains("Spot positions"))
            && texts.iter().any(|t| t.contains("USDC"))
            && texts.iter().any(|t| t.contains("HYPE"))
    });
    assert_has_a11y_role(harness.window(), accesskit::Role::TabList, "tabs");
    assert_has_a11y_role(harness.window(), accesskit::Role::Grid, "data grid");
    assert_no_visible_text_overlap(harness.window());

    harness.spy.clear_clipboard();
    harness.click_a11y(accesskit::Role::Button, "Copy wallet address");
    assert_eq!(harness.spy.clipboard(), vec![SmolStr::new(addr.as_str())]);

    harness.click_a11y(accesskit::Role::Tab, "Perpetual positions");
    harness.pump_until(Duration::from_secs(3), |h| {
        let texts = h.visible_texts();
        texts.iter().any(|t| t.contains("Long")) && texts.iter().any(|t| t.contains("2,800"))
    });
    assert_contains_text(harness.window(), "+400.00");
    assert_contains_text(harness.window(), "-12.50");
    assert_no_visible_text_overlap(harness.window());

    harness.click_a11y(accesskit::Role::Tab, "Open orders");
    harness.pump_until(Duration::from_secs(3), |h| {
        let texts = h.visible_texts();
        texts.iter().any(|t| t.contains("92,000"))
            && texts.iter().any(|t| t.contains("91,500"))
            && texts.iter().any(|t| t.contains("2025-01-01 00:00:00"))
    });
    assert_contains_text(harness.window(), "Yes");
    assert_no_visible_text_overlap(harness.window());

    harness.set_time_zone(UtcOffset::from_hms(8, 0, 0).expect("utc+8"));
    assert_contains_text(harness.window(), "2025-01-01 08:00:00");
    harness.set_time_zone(UtcOffset::UTC);
    assert_contains_text(harness.window(), "2025-01-01 00:00:00");

    harness.click_a11y(accesskit::Role::Tab, "Recent trades");
    harness.pump_until(Duration::from_secs(3), |h| {
        let texts = h.visible_texts();
        texts.iter().any(|t| t.contains("+125.50")) && texts.iter().any(|t| t.contains("-2.10"))
    });
    assert_no_visible_text_overlap(harness.window());

    harness.click_a11y(accesskit::Role::Tab, "Historical Orders");
    harness.pump_until(Duration::from_secs(3), |h| {
        let texts = h.visible_texts();
        texts.iter().any(|t| t.contains("filled")) && texts.iter().any(|t| t.contains("3,100"))
    });
    assert_no_visible_text_overlap(harness.window());

    harness.click_a11y(accesskit::Role::Tab, "Deposits, Withdrawals & Transfers");
    harness.pump_until(Duration::from_secs(3), |h| {
        let texts = h.visible_texts();
        texts.iter().any(|t| t.contains("deposit")) && texts.iter().any(|t| t.contains("1,000.00"))
    });
    assert_no_visible_text_overlap(harness.window());

    let rig = rig_slot.lock().clone().expect("rig");
    let before_refresh = rig.refresh_count.load(Ordering::Acquire);
    harness.click_a11y(accesskit::Role::Button, "Refresh current tab");
    harness.pump_until(Duration::from_secs(3), |_h| {
        rig.refresh_count.load(Ordering::Acquire) > before_refresh
    });

    harness.click_a11y(accesskit::Role::Button, "Back to overview");
    harness.pump_until(Duration::from_secs(2), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Activity timeline:"))
    });
    assert_not_contains_text(harness.window(), "Spot positions");
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(120).idle);
}

#[test]
fn per_row_error_isolation_retry_recovery_and_delete() {
    let rig_slot: Arc<Mutex<Option<Arc<FakeHyperliquidRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let wallet_ok = wallet('1');
    let wallet_err = wallet('2');
    let now = now_ms();
    let ok_init = wallet_ok.clone();
    let err_init = wallet_err.clone();

    let mut harness = WidgetTestHarness::for_widget::<HyperliquidWalletWidget>(
        HyperliquidWalletConfig {
            addresses: vec![wallet_ok.clone(), wallet_err.clone()],
        },
        move |rt, services, _host| {
            let rig = Arc::new(FakeHyperliquidRig::new(rt.clone()));
            rig.seed_default_wallet(&ok_init, now);
            rig.seed_default_wallet(&err_init, now);
            rig.set_wallet_error(&err_init, MarketParticipantError::ServiceClosed);
            rig.load_hyperliquid();
            services.insert(Arc::clone(&rig.connector));
            *rig_init.lock() = Some(rig);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        let texts = h.visible_texts();
        texts.iter().any(|t| t.contains("6,000.00"))
            && find_node_by_a11y(h.window(), accesskit::Role::Alert, "closed").is_some()
    });
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Button,
        &format!("Retry {}", wallet_err.as_str()),
    );
    assert_no_visible_text_overlap(harness.window());

    let rig = rig_slot.lock().clone().expect("rig");
    rig.clear_wallet_error(&wallet_err);
    harness.click_a11y(
        accesskit::Role::Button,
        &format!("Retry {}", wallet_err.as_str()),
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        find_node_by_a11y(h.window(), accesskit::Role::Alert, "closed").is_none()
            && h.visible_texts()
                .iter()
                .filter(|t| t.contains("6,000.00"))
                .count()
                >= 2
    });

    harness.click_a11y(
        accesskit::Role::Button,
        &format!("Remove monitored address {}", wallet_err.as_str()),
    );
    harness.pump_frames(3, 16.6);
    assert_not_contains_text(harness.window(), wallet_err.as_str());
    assert_contains_text(harness.window(), wallet_ok.as_str());
    let saved = decode_saved_config(&harness);
    assert_eq!(saved.addresses, vec![wallet_ok]);
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(120).idle);
}

#[test]
fn visual_gates_market_scheme_locale_resize_warm_cache_and_idle() {
    let rig_slot: Arc<Mutex<Option<Arc<FakeHyperliquidRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let addr = wallet('e');
    let now = now_ms();
    let addr_init = addr.clone();

    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<HyperliquidWalletWidget>()
        .expect("register widget");

    let cfg = HyperliquidWalletConfig {
        addresses: vec![addr.clone()],
    };
    let encoded = VersionedWidgetConfig::encode(&cfg).expect("encode config");
    let pane_id = PaneId::generate();
    let ws1 = WorkspaceId::generate();
    let ws2 = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws1.clone()),
        entries: vec![
            WorkspaceEntry {
                id: ws1.clone(),
                name: SmolStr::new_static("Wallets"),
                layout: WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: pane_id.clone(),
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new_static("kytrix.hyperliquid_wallet"),
                            config: Some(encoded),
                        },
                        follow_group: None,
                    },
                },
            },
            WorkspaceEntry {
                id: ws2.clone(),
                name: SmolStr::new_static("Other"),
                layout: WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: PaneId::generate(),
                        content: PaneContentSpec::Empty,
                        follow_group: None,
                    },
                },
            },
        ],
    };

    let mut harness = WidgetTestHarness::for_workspace(
        registry,
        doc,
        LogicalSize::new(px(1280.0), px(800.0)),
        HeadlessBackend::CpuReference,
        move |rt, services, _host| {
            let rig = Arc::new(FakeHyperliquidRig::new(rt.clone()));
            rig.seed_default_wallet(&addr_init, now);
            rig.load_hyperliquid();
            services.insert(Arc::clone(&rig.connector));
            *rig_init.lock() = Some(rig);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("+400.00"))
    });

    let intl_img = harness.readback();
    let upnl_node = find_node_by_text(harness.window(), "+400.00").expect("upnl node");
    let upnl_rect = harness.rect_of(upnl_node.id);
    let intl_color = harness
        .window()
        .texts
        .get(upnl_node.id)
        .and_then(|c| c.style_override.as_ref())
        .map(|s| s.color)
        .expect("upnl color");

    {
        let (window, reactive) = harness
            .headless
            .app
            .window_and_reactive_mut(harness.win)
            .expect("window");
        let mut tcfg = harness.host.theme.get_untracked(reactive).config;
        tcfg.market_scheme = MarketColorScheme::Asia;
        harness.host.theme.set_config(reactive, tcfg);
        harness
            .manager
            .refresh_theme_or_locale(window, reactive, &harness.host);
    }
    harness.pump_frame(16.6);
    let asia_img = harness.readback();
    let upnl_asia = find_node_by_text(harness.window(), "+400.00").expect("upnl asia");
    let asia_color = harness
        .window()
        .texts
        .get(upnl_asia.id)
        .and_then(|c| c.style_override.as_ref())
        .map(|s| s.color)
        .expect("upnl asia color");
    assert_ne!(intl_color, asia_color);
    assert_region_changed(&intl_img, &asia_img, upnl_rect, 0.01);

    harness.set_language(LanguageCode::ZhCn);
    assert_contains_text(harness.window(), "现货持仓价值");
    assert_contains_text(harness.window(), "永续合约持仓价值");
    assert_contains_text(harness.window(), "未实现盈亏");
    assert_no_visible_text_overlap(harness.window());
    harness.set_language(LanguageCode::En);

    harness.run_standard_ui_gates();

    harness.resize(420.0, 340.0);
    assert_no_visible_text_overlap(harness.window());
    harness.resize(1280.0, 800.0);
    assert_no_visible_text_overlap(harness.window());

    let rig = rig_slot.lock().clone().expect("rig");
    {
        let (window, reactive) = harness
            .headless
            .app
            .window_and_reactive_mut(harness.win)
            .expect("window");
        harness
            .manager
            .switch_workspace(&ws2, window, reactive, &harness.registry, &harness.host);
    }
    harness.pump_frame(16.6);
    assert_not_contains_text(harness.window(), "+400.00");

    rig.block_spot_fetch.store(true, Ordering::Release);
    {
        let (window, reactive) = harness
            .headless
            .app
            .window_and_reactive_mut(harness.win)
            .expect("window");
        harness
            .manager
            .switch_workspace(&ws1, window, reactive, &harness.registry, &harness.host);
    }
    harness.pump_frame(16.6);
    assert_contains_text(harness.window(), "1,000.00");
    assert_contains_text(harness.window(), "6,000.00");
    assert_contains_text(harness.window(), "+400.00");
    assert_not_blank(&harness.readback());

    rig.block_spot_fetch.store(false, Ordering::Release);
    assert!(harness.pump_until_idle(120).idle);
}
