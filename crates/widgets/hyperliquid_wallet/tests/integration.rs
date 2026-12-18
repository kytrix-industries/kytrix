use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use ahash::AHashMap;
use data_core::{
    address::EvmAddress,
    decimal::{Decimal, parse_decimal},
    download::BoxFuture,
    stream::{DataStream, StreamProducer, data_stream_channel},
    time::UnixMillis,
};
use i18n::locale::Locale;
use market_model::{
    error::{MarketError, VenueLoadState},
    hyperliquid::{
        HyperliquidAssetContext, HyperliquidFillDirection, HyperliquidHistoricalOrder,
        HyperliquidLedgerEvent, HyperliquidOpenOrder, HyperliquidOrderKind,
        HyperliquidPerpetualPosition, HyperliquidPerpetualState, HyperliquidSpotBalance,
        HyperliquidSpotPair, HyperliquidSpotState, HyperliquidTransferDirection,
        HyperliquidUserFill, HyperliquidWalletUpdate,
    },
    instrument::{Instrument, ListingInfo, ListingKey, ListingStatus, QuantityKind},
    market::{PositionSide, TradeSide},
    memory::InMemoryMarketHub,
    ports::{CatalogReader, HyperliquidWalletSource, VenueDirectory},
    venue::{
        HYPERLIQUID_CORE_PERP, HYPERLIQUID_CORE_SPOT, ScopeDescriptor, VenueId, VenueMask,
        VenueRoute, venue_descriptor,
    },
};
use parking_lot::Mutex;
use proptest::prelude::*;
use smol_str::SmolStr;
use time::UtcOffset;
use ui::{
    event::{KeyCode, Modifiers},
    headless::HeadlessBackend,
    math::{LogicalSize, px},
    theme::MarketColorScheme,
};
use widget::{
    contract::Widget as _,
    headless::{
        assertions::{
            assert_contained_within, assert_contains_text, assert_has_a11y_role,
            assert_no_visible_text_overlap, assert_non_zero_area, assert_not_blank,
            assert_not_contains_text, assert_region_changed, assert_region_non_uniform,
            find_node_by_a11y, find_node_by_text,
        },
        harness::WidgetHarness,
    },
    persistence::{
        PaneContentSpec, PaneId, PaneSpec, VersionedWidgetConfig, WORKSPACES_SCHEMA_VERSION,
        WorkspaceEntry, WorkspaceId, WorkspaceLayout, WorkspacesDocument, decode_or_default,
    },
    registry::WidgetRegistry,
    services::{ServiceMap, VenueHostRequest},
    status::ACTION_OPEN_CONNECTION_CENTER,
};
use widget_hyperliquid_wallet::{
    config::{
        AddressValidationError, HyperliquidWalletConfig, MAX_WALLET_ADDRESSES,
        normalize_wallet_address, sanitize_addresses, validate_add_address,
    },
    model::{
        DetailTab, MAX_HISTORY, format_absolute_time, format_clock_time, format_grouped_decimal,
        sort_and_limit_fills,
    },
    widget::HyperliquidWalletWidget,
};

fn wallet(hex_digit: char) -> EvmAddress {
    let raw = format!("0x{}", hex_digit.to_string().repeat(40));
    EvmAddress::parse(&raw).expect("valid wallet address")
}

fn ts(ms: i64) -> UnixMillis {
    UnixMillis::new(ms).expect("valid unix millis")
}

fn dec(raw: &str) -> Decimal {
    parse_decimal(raw).expect("valid decimal")
}

#[derive(Clone)]
struct WalletFixtureData {
    spot_state: HyperliquidSpotState,
    perp_state: HyperliquidPerpetualState,
    open_orders: Vec<HyperliquidOpenOrder>,
    historical_orders: Vec<HyperliquidHistoricalOrder>,
    fills: Vec<HyperliquidUserFill>,
    timeline_fills: Vec<HyperliquidUserFill>,
    ledger: Vec<HyperliquidLedgerEvent>,
}

struct FakeHyperliquidRig {
    hub: Arc<InMemoryMarketHub>,
    spot_route: VenueRoute,
    perp_route: VenueRoute,
    hype_spot_key: ListingKey,
    eth_perp_key: ListingKey,
    btc_perp_key: ListingKey,
    wallets: Mutex<AHashMap<EvmAddress, WalletFixtureData>>,
    fail_wallets: Mutex<AHashMap<EvmAddress, MarketError>>,
    fills_channels: Mutex<AHashMap<EvmAddress, Vec<StreamProducer<HyperliquidWalletUpdate>>>>,
    ledger_channels: Mutex<AHashMap<EvmAddress, Vec<StreamProducer<HyperliquidWalletUpdate>>>>,
    context_channels: Mutex<Vec<StreamProducer<HyperliquidWalletUpdate>>>,
    refresh_count: AtomicUsize,
    block_spot_fetch: AtomicBool,
}

impl FakeHyperliquidRig {
    fn new() -> Self {
        let spot_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT);
        let perp_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
        let hype_spot = Instrument::Spot {
            base: SmolStr::new_static("HYPE"),
            quote: SmolStr::new_static("USDC"),
            disambiguator: None,
        };
        let eth_perp = Instrument::Perpetual {
            base: SmolStr::new_static("ETH"),
            quote: SmolStr::new_static("USDC"),
            settle: SmolStr::new_static("USDC"),
        };
        let btc_perp = Instrument::Perpetual {
            base: SmolStr::new_static("BTC"),
            quote: SmolStr::new_static("USDC"),
            settle: SmolStr::new_static("USDC"),
        };
        let hype_spot_key = hype_spot.listing_key(spot_route.clone());
        let eth_perp_key = eth_perp.listing_key(perp_route.clone());
        let btc_perp_key = btc_perp.listing_key(perp_route.clone());

        Self {
            hub: Arc::new(InMemoryMarketHub::new()),
            spot_route,
            perp_route,
            hype_spot_key,
            eth_perp_key,
            btc_perp_key,
            wallets: Mutex::new(AHashMap::new()),
            fail_wallets: Mutex::new(AHashMap::new()),
            fills_channels: Mutex::new(AHashMap::new()),
            ledger_channels: Mutex::new(AHashMap::new()),
            context_channels: Mutex::new(Vec::new()),
            refresh_count: AtomicUsize::new(0),
            block_spot_fetch: AtomicBool::new(false),
        }
    }

    fn register_services(self: &Arc<Self>, services: &ServiceMap) {
        let catalog: Arc<dyn CatalogReader> = Arc::clone(&self.hub) as Arc<dyn CatalogReader>;
        let wallet_source: Arc<dyn HyperliquidWalletSource> =
            Arc::clone(self) as Arc<dyn HyperliquidWalletSource>;
        services.insert::<dyn CatalogReader>(catalog);
        services.insert::<dyn HyperliquidWalletSource>(wallet_source);
    }

    fn load_hyperliquid(&self) {
        let hl_desc = venue_descriptor(VenueId::Hyperliquid);
        let scopes: Vec<ScopeDescriptor> = hl_desc
            .scopes
            .iter()
            .map(|spec| ScopeDescriptor {
                route: VenueRoute::new_static(VenueId::Hyperliquid, spec.scope),
                capabilities: spec.capabilities,
                has_catalog: spec.has_catalog,
            })
            .collect();
        let spot_caps = scopes
            .iter()
            .find(|scope| scope.route == self.spot_route)
            .map(|scope| scope.capabilities)
            .unwrap_or_default();
        let perp_caps = scopes
            .iter()
            .find(|scope| scope.route == self.perp_route)
            .map(|scope| scope.capabilities)
            .unwrap_or_default();
        let listings = vec![
            ListingInfo {
                key: self.hype_spot_key.clone(),
                instrument: Instrument::Spot {
                    base: SmolStr::new_static("HYPE"),
                    quote: SmolStr::new_static("USDC"),
                    disambiguator: None,
                },
                status: ListingStatus::Trading,
                description: None,
                native_symbol: SmolStr::new_static("HYPE/USDC"),
                price_tick: dec("0.01"),
                qty_step: dec("0.01"),
                contract_size: None,
                quantity_kind: QuantityKind::BaseUnits,
                capabilities: spot_caps,
            },
            ListingInfo {
                key: self.eth_perp_key.clone(),
                instrument: Instrument::Perpetual {
                    base: SmolStr::new_static("ETH"),
                    quote: SmolStr::new_static("USDC"),
                    settle: SmolStr::new_static("USDC"),
                },
                status: ListingStatus::Trading,
                description: None,
                native_symbol: SmolStr::new_static("ETH"),
                price_tick: dec("0.1"),
                qty_step: dec("0.001"),
                contract_size: Some(Decimal::ONE),
                quantity_kind: QuantityKind::BaseUnits,
                capabilities: perp_caps,
            },
            ListingInfo {
                key: self.btc_perp_key.clone(),
                instrument: Instrument::Perpetual {
                    base: SmolStr::new_static("BTC"),
                    quote: SmolStr::new_static("USDC"),
                    settle: SmolStr::new_static("USDC"),
                },
                status: ListingStatus::Trading,
                description: None,
                native_symbol: SmolStr::new_static("BTC"),
                price_tick: dec("0.1"),
                qty_step: dec("0.001"),
                contract_size: Some(Decimal::ONE),
                quantity_kind: QuantityKind::BaseUnits,
                capabilities: perp_caps,
            },
        ];
        self.hub.set_catalog(scopes, listings);
    }

    fn seed_default_wallet(&self, address: EvmAddress, now_ms: i64) {
        let fixed_ts = ts(1_735_689_600_000);
        let fill_recent_ts = ts(now_ms - 60 * 60 * 1_000);
        let spot_state = HyperliquidSpotState {
            balances: vec![
                HyperliquidSpotBalance {
                    asset: SmolStr::new_static("USDC"),
                    total: dec("1000"),
                    hold: Decimal::ZERO,
                },
                HyperliquidSpotBalance {
                    asset: SmolStr::new_static("HYPE"),
                    total: dec("20"),
                    hold: Decimal::ZERO,
                },
            ],
        };
        let perp_state = HyperliquidPerpetualState {
            positions: vec![HyperliquidPerpetualPosition {
                listing: self.eth_perp_key.clone(),
                size: dec("2"),
                side: PositionSide::Long,
                entry_price: Some(dec("2800")),
                mark_price: Some(dec("3000")),
                liquidation_price: Some(dec("2100")),
                position_value: Some(dec("6000")),
                unrealized_pnl: dec("400"),
                margin: Some(dec("1200")),
                funding_since_open: dec("-12.5"),
            }],
        };
        let open_orders = vec![HyperliquidOpenOrder {
            listing: self.btc_perp_key.clone(),
            order_id: 1,
            side: TradeSide::Buy,
            quantity: dec("0.5"),
            price: dec("92000"),
            kind: HyperliquidOrderKind::StopLimit {
                trigger_price: dec("91500"),
            },
            reduce_only: true,
            timestamp: fixed_ts,
        }];
        let historical_orders = vec![HyperliquidHistoricalOrder {
            listing: self.eth_perp_key.clone(),
            order_id: 2,
            side: TradeSide::Sell,
            quantity: dec("1.25"),
            price: dec("3100"),
            kind: HyperliquidOrderKind::Limit,
            reduce_only: false,
            status: SmolStr::new_static("filled"),
            timestamp: fixed_ts,
        }];
        let trade_fill = HyperliquidUserFill {
            address,
            listing: self.eth_perp_key.clone(),
            tid: 1001,
            timestamp: fixed_ts,
            side: TradeSide::Buy,
            quantity: dec("1.5"),
            price: dec("2800"),
            start_position: dec("0.5"),
            closed_pnl: dec("125.5"),
            fee: dec("-2.1"),
            fee_token: SmolStr::new_static("USDC"),
            liquidation: false,
            direction: Some(HyperliquidFillDirection::OpenLong),
        };
        let timeline_fill = HyperliquidUserFill {
            timestamp: fill_recent_ts,
            tid: 1002,
            ..trade_fill.clone()
        };
        let ledger = vec![HyperliquidLedgerEvent {
            address,
            hash: SmolStr::new_static("0xled1"),
            kind: SmolStr::new_static("deposit"),
            asset: Some(SmolStr::new_static("USDC")),
            amount: Some(dec("1000")),
            value: Some(dec("1000")),
            transfer_direction: Some(HyperliquidTransferDirection::Incoming),
            timestamp: fixed_ts,
        }];

        self.wallets.lock().insert(
            address,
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

    fn set_wallet_error(&self, address: EvmAddress, error: MarketError) {
        self.fail_wallets.lock().insert(address, error);
    }

    fn clear_wallet_error(&self, address: EvmAddress) {
        self.fail_wallets.lock().remove(&address);
    }

    fn push_fills(&self, address: EvmAddress, is_snapshot: bool, fills: Vec<HyperliquidUserFill>) {
        let channels = self.fills_channels.lock();
        let senders = channels.get(&address);
        assert!(
            senders.is_some_and(|list| !list.is_empty()),
            "expected fills subscription"
        );
        if let Some(tx) = senders.and_then(|list| list.last()) {
            let _ = tx.try_push(HyperliquidWalletUpdate::UserFills { is_snapshot, fills });
        }
    }

    fn push_ledger(
        &self,
        address: EvmAddress,
        is_snapshot: bool,
        events: Vec<HyperliquidLedgerEvent>,
    ) {
        let channels = self.ledger_channels.lock();
        let senders = channels.get(&address);
        assert!(
            senders.is_some_and(|list| !list.is_empty()),
            "expected ledger subscription"
        );
        if let Some(tx) = senders.and_then(|list| list.last()) {
            let _ = tx.try_push(HyperliquidWalletUpdate::UserLedger {
                is_snapshot,
                events,
            });
        }
    }

    fn push_fast_contexts(&self, contexts: Vec<HyperliquidAssetContext>) {
        let senders = self.context_channels.lock();
        for tx in senders.iter() {
            let _ = tx.try_push(HyperliquidWalletUpdate::FastAssetContexts {
                contexts: contexts.clone(),
            });
        }
    }

    fn check_wallet_error(&self, address: EvmAddress) -> Result<(), MarketError> {
        if let Some(err) = self.fail_wallets.lock().get(&address).cloned() {
            return Err(err);
        }
        Ok(())
    }
}

impl HyperliquidWalletSource for FakeHyperliquidRig {
    fn spot_state(
        &self,
        _route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<HyperliquidSpotState, MarketError>> {
        let res = self.check_wallet_error(address).and_then(|()| {
            if self.block_spot_fetch.load(Ordering::Acquire) {
                return Err(MarketError::ServiceClosed);
            }
            self.refresh_count.fetch_add(1, Ordering::AcqRel);
            Ok(self
                .wallets
                .lock()
                .get(&address)
                .map(|w| w.spot_state.clone())
                .unwrap_or_default())
        });
        Box::pin(async move { res })
    }

    fn perpetual_state(
        &self,
        _route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<HyperliquidPerpetualState, MarketError>> {
        let res = self.check_wallet_error(address).map(|()| {
            self.wallets
                .lock()
                .get(&address)
                .map(|w| w.perp_state.clone())
                .unwrap_or_default()
        });
        Box::pin(async move { res })
    }

    fn spot_pairs(
        &self,
        _route: VenueRoute,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidSpotPair>, MarketError>> {
        let pairs = vec![HyperliquidSpotPair {
            base: SmolStr::new_static("HYPE"),
            quote: SmolStr::new_static("USDC"),
        }];
        Box::pin(async move { Ok(pairs) })
    }

    fn open_orders(
        &self,
        _route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidOpenOrder>, MarketError>> {
        let res = self.check_wallet_error(address).map(|()| {
            self.wallets
                .lock()
                .get(&address)
                .map(|w| w.open_orders.clone())
                .unwrap_or_default()
        });
        Box::pin(async move { res })
    }

    fn historical_orders(
        &self,
        _routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidHistoricalOrder>, MarketError>> {
        let res = self.check_wallet_error(address).map(|()| {
            self.wallets
                .lock()
                .get(&address)
                .map(|w| w.historical_orders.clone())
                .unwrap_or_default()
        });
        Box::pin(async move { res })
    }

    fn user_fills(
        &self,
        _routes: Vec<VenueRoute>,
        address: EvmAddress,
        _aggregate_by_time: bool,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidUserFill>, MarketError>> {
        let res = self.check_wallet_error(address).map(|()| {
            self.wallets
                .lock()
                .get(&address)
                .map(|w| w.fills.clone())
                .unwrap_or_default()
        });
        Box::pin(async move { res })
    }

    fn user_fills_by_time(
        &self,
        _routes: Vec<VenueRoute>,
        address: EvmAddress,
        _start: UnixMillis,
        _end: UnixMillis,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidUserFill>, MarketError>> {
        let res = self.check_wallet_error(address).map(|()| {
            self.wallets
                .lock()
                .get(&address)
                .map(|w| w.timeline_fills.clone())
                .unwrap_or_default()
        });
        Box::pin(async move { res })
    }

    fn user_ledger(
        &self,
        _routes: Vec<VenueRoute>,
        address: EvmAddress,
        _start: UnixMillis,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidLedgerEvent>, MarketError>> {
        let res = self.check_wallet_error(address).map(|()| {
            self.refresh_count.fetch_add(1, Ordering::AcqRel);
            self.wallets
                .lock()
                .get(&address)
                .map(|w| w.ledger.clone())
                .unwrap_or_default()
        });
        Box::pin(async move { res })
    }

    fn subscribe_user_fills(
        &self,
        _routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        let res = self.check_wallet_error(address).map(|()| {
            let (prod, stream) = data_stream_channel(64);
            self.fills_channels
                .lock()
                .entry(address)
                .or_default()
                .push(prod);
            stream
        });
        Box::pin(async move { res })
    }

    fn subscribe_user_ledger(
        &self,
        _routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        let res = self.check_wallet_error(address).map(|()| {
            let (prod, stream) = data_stream_channel(64);
            self.ledger_channels
                .lock()
                .entry(address)
                .or_default()
                .push(prod);
            stream
        });
        Box::pin(async move { res })
    }

    fn subscribe_fast_contexts(
        &self,
        _routes: Vec<VenueRoute>,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        let (prod, stream) = data_stream_channel(64);
        self.context_channels.lock().push(prod);
        Box::pin(async move { Ok(stream) })
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock")
        .as_millis() as i64
}

fn decode_saved_config(harness: &WidgetHarness) -> HyperliquidWalletConfig {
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
                    Some(decode_or_default::<HyperliquidWalletConfig>(config.clone()))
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
    assert_eq!(normalized.to_hex(), format!("0x{}", "abcdef0123".repeat(4)));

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
    assert_eq!(
        encoded
            .decode::<HyperliquidWalletConfig>()
            .expect("decode V1"),
        decoded
    );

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

    let (cleaned, changed) = sanitize_addresses(vec![wallet('a'), wallet('a'), wallet('b')]);
    assert!(changed);
    assert_eq!(cleaned, vec![wallet('a'), wallet('b')]);

    let over_cap: Vec<EvmAddress> = (1..=MAX_WALLET_ADDRESSES + 2)
        .map(|i| EvmAddress::parse(&format!("0x{:040x}", i)).expect("valid"))
        .collect();
    let (capped, cap_changed) = sanitize_addresses(over_cap);
    assert!(cap_changed);
    assert_eq!(capped.len(), MAX_WALLET_ADDRESSES);
    assert_eq!(
        validate_add_address(&capped, &format!("0x{:040x}", 99)),
        Err(AddressValidationError::LimitReached)
    );

    for (idx, tab) in DetailTab::ALL.iter().enumerate() {
        assert_eq!(tab.index(), idx);
        assert_eq!(DetailTab::from_index(idx), Some(*tab));
        assert!(!tab.id().is_empty());
        assert!(!tab.label_key().is_empty());
    }
    assert_eq!(DetailTab::from_index(6), None);
    assert_eq!(
        format_grouped_decimal("-1234567.89").as_str(),
        "-1,234,567.89"
    );
    assert_eq!(
        format_absolute_time(0, UtcOffset::UTC).as_str(),
        "1970-01-01 00:00:00"
    );
    assert_eq!(format_clock_time(0, UtcOffset::UTC).as_str(), "00:00:00");
}

proptest! {
    #[test]
    fn prop_wallet_address_normalization_codec_and_fill_limit(
        hex in "[0-9a-fA-F]{40}",
        count in 0usize..=MAX_WALLET_ADDRESSES,
        extra_fills in 0usize..=40,
    ) {
        let with_prefix = format!("  0X{hex}  ");
        let norm_a = normalize_wallet_address(&with_prefix).expect("valid prefixed hex");
        let norm_b = normalize_wallet_address(&hex).expect("valid unprefixed hex");
        prop_assert_eq!(norm_a, norm_b);
        prop_assert_eq!(norm_a.to_hex(), format!("0x{}", hex.to_ascii_lowercase()));

        let addresses: Vec<EvmAddress> = (1..=count)
            .map(|i| EvmAddress::parse(&format!("0x{:040x}", i)).expect("valid"))
            .collect();
        let cfg = HyperliquidWalletConfig { addresses };
        let encoded = VersionedWidgetConfig::encode(&cfg).expect("encode config");
        prop_assert_eq!(encoded.decode::<HyperliquidWalletConfig>(), Some(cfg));

        let route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
        let listing = Instrument::Perpetual {
            base: SmolStr::new_static("ETH"),
            quote: SmolStr::new_static("USDC"),
            settle: SmolStr::new_static("USDC"),
        }
        .listing_key(route);
        let addr = wallet('a');
        let total = MAX_HISTORY + extra_fills;
        let fills: Vec<HyperliquidUserFill> = (0..total)
            .map(|i| HyperliquidUserFill {
                address: addr,
                listing: listing.clone(),
                tid: i as u64,
                timestamp: ts(1_700_000_000_000 + i as i64 * 100),
                side: TradeSide::Buy,
                quantity: Decimal::ONE,
                price: dec("2500"),
                start_position: Decimal::ZERO,
                closed_pnl: Decimal::ZERO,
                fee: Decimal::ZERO,
                fee_token: SmolStr::new_static("USDC"),
                liquidation: false,
                direction: None,
            })
            .collect();
        let sorted = sort_and_limit_fills(fills);
        prop_assert_eq!(sorted.len(), total.min(MAX_HISTORY));
        for pair in sorted.windows(2) {
            prop_assert!(pair[0].timestamp >= pair[1].timestamp);
        }
    }
}

#[test]
fn waiting_to_loaded_add_wallet_via_ui_and_overview_card() {
    let rig_slot: Arc<Mutex<Option<Arc<FakeHyperliquidRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let target_wallet = wallet('a');
    let target_hex = target_wallet.to_hex();
    let now = now_ms();

    let mut harness = WidgetHarness::for_widget::<HyperliquidWalletWidget>(
        i18n_locales::catalog::embedded(),
        HyperliquidWalletConfig::default(),
        move |_rt, services, _host| {
            let rig = Arc::new(FakeHyperliquidRig::new());
            rig.seed_default_wallet(target_wallet, now);
            rig.register_services(services);
            *rig_init.lock() = Some(rig);
        },
    );

    assert_contains_text(harness.window(), "Hyperliquid Disconnected");
    assert_contains_text(harness.window(), "Connect Hyperliquid");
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
    assert_contains_text(harness.window(), target_hex.as_str());

    let dup_with_0x = format!("0X{}", "A".repeat(40));
    harness.type_text(&dup_with_0x);
    harness.key_tap(KeyCode::Enter, Modifiers::empty());
    assert_contains_text(harness.window(), "Address is already monitored");

    harness.click_a11y(accesskit::Role::Button, "Close");
    let saved = decode_saved_config(&harness);
    assert_eq!(saved.addresses, vec![target_wallet]);

    harness.pump_until(Duration::from_secs(3), |h| {
        let texts = h.visible_texts();
        texts.iter().any(|t| t.contains("1,000.00"))
            && texts.iter().any(|t| t.contains("6,000.00"))
            && texts.iter().any(|t| t.contains("+400.00"))
    });

    let card_node = find_node_by_a11y(
        harness.window(),
        accesskit::Role::Group,
        target_hex.as_str(),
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
    let ten_wallets: Vec<EvmAddress> = (1..=MAX_WALLET_ADDRESSES)
        .map(|i| EvmAddress::parse(&format!("0x{:040x}", i)).expect("valid"))
        .collect();
    let now = now_ms();
    let init_wallets = ten_wallets.clone();

    let mut harness = WidgetHarness::for_widget::<HyperliquidWalletWidget>(
        i18n_locales::catalog::embedded(),
        HyperliquidWalletConfig {
            addresses: ten_wallets,
        },
        move |_rt, services, _host| {
            let rig = Arc::new(FakeHyperliquidRig::new());
            for &w in &init_wallets {
                rig.seed_default_wallet(w, now);
            }
            rig.load_hyperliquid();
            rig.register_services(services);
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
    let addr_hex = addr.to_hex();
    let now = now_ms();

    let mut harness = WidgetHarness::for_widget::<HyperliquidWalletWidget>(
        i18n_locales::catalog::embedded(),
        HyperliquidWalletConfig {
            addresses: vec![addr],
        },
        move |_rt, services, _host| {
            let rig = Arc::new(FakeHyperliquidRig::new());
            rig.seed_default_wallet(addr, now);
            rig.load_hyperliquid();
            rig.register_services(services);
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
        addr,
        false,
        vec![HyperliquidLedgerEvent {
            address: addr,
            hash: SmolStr::new_static("0xled-live-1"),
            kind: SmolStr::new_static("deposit"),
            asset: Some(SmolStr::new_static("USDC")),
            amount: Some(dec("500")),
            value: Some(dec("500")),
            transfer_direction: Some(HyperliquidTransferDirection::Incoming),
            timestamp: ts(now - 5_000),
        }],
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("1,500.00"))
    });

    let sell_ts = ts(now - 3 * 60 * 60 * 1_000);
    rig.push_fills(
        addr,
        false,
        vec![HyperliquidUserFill {
            address: addr,
            listing: rig.eth_perp_key.clone(),
            tid: 2002,
            timestamp: sell_ts,
            side: TradeSide::Sell,
            quantity: dec("1"),
            price: dec("3200"),
            start_position: dec("2"),
            closed_pnl: dec("400"),
            fee: dec("-1"),
            fee_token: SmolStr::new_static("USDC"),
            liquidation: false,
            direction: Some(HyperliquidFillDirection::CloseLong),
        }],
    );
    rig.push_fast_contexts(vec![
        HyperliquidAssetContext {
            listing: rig.eth_perp_key.clone(),
            mark_price: Some(dec("3500")),
            mid_price: Some(dec("3500")),
        },
        HyperliquidAssetContext {
            listing: rig.hype_spot_key.clone(),
            mark_price: Some(dec("25")),
            mid_price: Some(dec("25")),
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
    assert_contains_text(harness.window(), "ETH/USDC:USDC Close Long");
    assert_no_visible_text_overlap(harness.window());

    harness.hover(4.0, 4.0);
    harness.pump_frames(2, 16.6);
    assert_not_contains_text(harness.window(), "ETH/USDC:USDC Close Long");

    harness.spy.clear_clipboard();
    harness.click_a11y(accesskit::Role::Button, "Copy wallet address");
    assert_eq!(harness.spy.clipboard(), vec![addr_hex.clone()]);
    assert_has_a11y_role(harness.window(), accesskit::Role::Group, addr_hex.as_str());
    assert_not_contains_text(harness.window(), "Spot positions");

    rig.push_fills(addr, true, Vec::new());
    rig.push_fills(addr, true, Vec::new());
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
    let addr_hex = addr.to_hex();
    let now = now_ms();

    let mut harness = WidgetHarness::for_widget::<HyperliquidWalletWidget>(
        i18n_locales::catalog::embedded(),
        HyperliquidWalletConfig {
            addresses: vec![addr],
        },
        move |_rt, services, _host| {
            let rig = Arc::new(FakeHyperliquidRig::new());
            rig.seed_default_wallet(addr, now);
            rig.load_hyperliquid();
            rig.register_services(services);
            *rig_init.lock() = Some(rig);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("6,000.00"))
    });

    let card = find_node_by_a11y(harness.window(), accesskit::Role::Group, addr_hex.as_str())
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
    assert_eq!(harness.spy.clipboard(), vec![addr_hex]);

    harness.click_a11y(accesskit::Role::Tab, "Perpetual positions");
    harness.pump_until(Duration::from_secs(3), |h| {
        let texts = h.visible_texts();
        texts.iter().any(|t| t.contains("Long")) && texts.iter().any(|t| t.contains("2,800"))
    });
    assert_contains_text(harness.window(), "ETH/USDC:USDC");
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
    assert_contains_text(harness.window(), "BTC/USDC:USDC");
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
    assert_contains_text(harness.window(), "ETH/USDC:USDC");
    assert_no_visible_text_overlap(harness.window());

    harness.click_a11y(accesskit::Role::Tab, "Historical Orders");
    harness.pump_until(Duration::from_secs(3), |h| {
        let texts = h.visible_texts();
        texts.iter().any(|t| t.contains("filled")) && texts.iter().any(|t| t.contains("3,100"))
    });
    assert_contains_text(harness.window(), "ETH/USDC:USDC");
    assert_no_visible_text_overlap(harness.window());

    harness.click_a11y(accesskit::Role::Tab, "Deposits, Withdrawals & Transfers");
    harness.pump_until(Duration::from_secs(3), |h| {
        let texts = h.visible_texts();
        texts.iter().any(|t| t.contains("deposit")) && texts.iter().any(|t| t.contains("1,000.00"))
    });
    assert_contains_text(harness.window(), "USDC");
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
    let ok_hex = wallet_ok.to_hex();
    let err_hex = wallet_err.to_hex();
    let now = now_ms();

    let mut harness = WidgetHarness::for_widget::<HyperliquidWalletWidget>(
        i18n_locales::catalog::embedded(),
        HyperliquidWalletConfig {
            addresses: vec![wallet_ok, wallet_err],
        },
        move |_rt, services, _host| {
            let rig = Arc::new(FakeHyperliquidRig::new());
            rig.seed_default_wallet(wallet_ok, now);
            rig.seed_default_wallet(wallet_err, now);
            rig.set_wallet_error(wallet_err, MarketError::ServiceClosed);
            rig.load_hyperliquid();
            rig.register_services(services);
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
        &format!("Retry {err_hex}"),
    );
    assert_no_visible_text_overlap(harness.window());

    let rig = rig_slot.lock().clone().expect("rig");
    rig.clear_wallet_error(wallet_err);
    harness.click_a11y(accesskit::Role::Button, &format!("Retry {err_hex}"));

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
        &format!("Remove monitored address {err_hex}"),
    );
    harness.pump_frames(3, 16.6);
    assert_not_contains_text(harness.window(), err_hex.as_str());
    assert_contains_text(harness.window(), ok_hex.as_str());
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

    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<HyperliquidWalletWidget>()
        .expect("register widget");

    let cfg = HyperliquidWalletConfig {
        addresses: vec![addr],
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
                        id: pane_id,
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
        widget_defaults: Default::default(),
    };

    let mut harness = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        LogicalSize::new(px(1280.0), px(800.0)),
        HeadlessBackend::Auto,
        move |_rt, services, _host| {
            let rig = Arc::new(FakeHyperliquidRig::new());
            rig.seed_default_wallet(addr, now);
            rig.load_hyperliquid();
            rig.register_services(services);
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
        .text_content(upnl_node.id)
        .and_then(|c| c.style_override.as_ref())
        .map(|s| s.color)
        .expect("upnl color");

    harness.set_market_scheme(MarketColorScheme::Asia);
    let asia_img = harness.readback();
    let upnl_asia = find_node_by_text(harness.window(), "+400.00").expect("upnl asia");
    let asia_color = harness
        .window()
        .text_content(upnl_asia.id)
        .and_then(|c| c.style_override.as_ref())
        .map(|s| s.color)
        .expect("upnl asia color");
    assert_ne!(intl_color, asia_color);
    assert_region_changed(&intl_img, &asia_img, upnl_rect, 0.01);

    harness.set_language(Locale::ZhCn);
    assert_contains_text(harness.window(), "现货持仓价值");
    assert_contains_text(harness.window(), "永续合约持仓价值");
    assert_contains_text(harness.window(), "未实现盈亏");
    assert_no_visible_text_overlap(harness.window());
    harness.set_language(Locale::En);

    harness.run_standard_ui_gates();

    harness.resize(420.0, 340.0);
    assert_no_visible_text_overlap(harness.window());
    harness.resize(1280.0, 800.0);
    assert_no_visible_text_overlap(harness.window());

    let rig = rig_slot.lock().clone().expect("rig");
    {
        let (window, reactive) = harness
            .headless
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

#[test]
fn wheel_scroll_direction_is_consistent_across_overview_detail_and_dialog() {
    let rig_slot: Arc<Mutex<Option<Arc<FakeHyperliquidRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let digits = ['1', '2', '3', '4', '5', '6', '7', '8', '9', 'a'];
    let addresses: Vec<EvmAddress> = digits.iter().map(|&d| wallet(d)).collect();
    let first_hex = addresses[0].to_hex();
    let last_hex = addresses[9].to_hex();
    let now = now_ms();

    let mut harness = WidgetHarness::for_widget::<HyperliquidWalletWidget>(
        i18n_locales::catalog::embedded(),
        HyperliquidWalletConfig {
            addresses: addresses.clone(),
        },
        move |_rt, services, _host| {
            let rig = Arc::new(FakeHyperliquidRig::new());
            for &addr in &addresses {
                rig.seed_default_wallet(addr, now);
            }
            {
                let mut map = rig.wallets.lock();
                let entry = map.get_mut(&addresses[0]).expect("first wallet");
                let base_fill = entry.fills[0].clone();
                entry.fills = (1..=40u64)
                    .map(|idx| HyperliquidUserFill {
                        tid: 2000 + idx,
                        price: dec(&format!("{}", 5000 + idx)),
                        timestamp: ts(1_735_689_600_000 + idx as i64 * 1000),
                        ..base_fill.clone()
                    })
                    .collect();
            }
            rig.load_hyperliquid();
            rig.register_services(services);
            *rig_init.lock() = Some(rig);
        },
    );

    harness.resize(1280.0, 360.0);
    harness.pump_until(Duration::from_secs(3), |h| {
        find_node_by_a11y(h.window(), accesskit::Role::Group, first_hex.as_str()).is_some()
    });
    assert!(
        find_node_by_a11y(harness.window(), accesskit::Role::Group, last_hex.as_str()).is_none()
    );

    let list_node = harness
        .dom_nodes()
        .into_iter()
        .find(|n| n.visible && n.a11y_role == Some(accesskit::Role::List))
        .expect("overview virtual list");
    let lx = list_node.x + list_node.width * 0.5;
    let ly = list_node.y + list_node.height * 0.5;

    harness.wheel_px(lx, ly, 0.0, 5000.0, Modifiers::empty());
    harness.pump_frames(3, 16.6);
    assert!(
        find_node_by_a11y(harness.window(), accesskit::Role::Group, last_hex.as_str()).is_some()
    );
    assert!(
        find_node_by_a11y(harness.window(), accesskit::Role::Group, first_hex.as_str()).is_none()
    );

    harness.wheel_px(lx, ly, 0.0, -5000.0, Modifiers::empty());
    harness.pump_frames(3, 16.6);
    assert!(
        find_node_by_a11y(harness.window(), accesskit::Role::Group, first_hex.as_str()).is_some()
    );
    let overview_list_after = harness
        .dom_nodes()
        .into_iter()
        .find(|n| n.visible && n.a11y_role == Some(accesskit::Role::List))
        .expect("persistent overview virtual list");
    assert_eq!(overview_list_after.id, list_node.id);

    let mut ov_thumb = None;
    let mut ov_hit = None;
    for c in harness.window().children(list_node.id) {
        let m = harness.window().node_motion(c);
        if let Some(r) = m.rect_override()
            && r[2] > 0.5
            && r[3] > 0.5
        {
            if m.opacity.is_some() {
                ov_thumb = Some(r);
            } else {
                ov_hit = Some(r);
            }
        }
    }
    let tr = ov_thumb.expect("hyperliquid overview 3px thumb");
    let hr = ov_hit.expect("hyperliquid overview hit target");
    assert!((tr[2] - 3.0).abs() < 0.2, "rest thumb width must be 3px");
    harness.drag(
        (hr[0] + hr[2] * 0.5, hr[1] + hr[3] * 0.5),
        (hr[0] + hr[2] * 0.5, hr[1] + hr[3] * 0.5 + 300.0),
        6,
    );
    harness.pump_frames(4, 16.6);
    assert!(
        find_node_by_a11y(harness.window(), accesskit::Role::Group, last_hex.as_str()).is_some()
    );
    harness.wheel_px(lx, ly, 0.0, -5000.0, Modifiers::empty());
    harness.pump_frames(3, 16.6);
    assert!(
        find_node_by_a11y(harness.window(), accesskit::Role::Group, first_hex.as_str()).is_some()
    );

    let first_card =
        find_node_by_a11y(harness.window(), accesskit::Role::Group, first_hex.as_str())
            .expect("first wallet card");
    harness.click(first_card.x + 80.0, first_card.y + 52.0);
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Recent trades"))
    });
    harness.click_a11y(accesskit::Role::Tab, "Recent trades");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("5,040"))
    });
    assert_not_contains_text(harness.window(), "5,001");

    let grid_node = find_node_by_a11y(harness.window(), accesskit::Role::Grid, "data grid")
        .expect("detail grid");
    let gx = grid_node.x + grid_node.width * 0.5;
    let gy = grid_node.y + grid_node.height * 0.5;
    harness.wheel_px(gx, gy, 0.0, 5000.0, Modifiers::empty());
    harness.pump_frames(3, 16.6);
    assert_contains_text(harness.window(), "5,001");
    assert_not_contains_text(harness.window(), "5,040");
    assert_eq!(
        find_node_by_a11y(harness.window(), accesskit::Role::Grid, "data grid")
            .expect("persistent detail grid")
            .id,
        grid_node.id
    );

    harness.wheel_px(gx, gy, 0.0, -5000.0, Modifiers::empty());
    harness.pump_frames(3, 16.6);
    assert_contains_text(harness.window(), "5,040");
    assert_not_contains_text(harness.window(), "5,001");

    let grid_body_host = harness
        .window()
        .children(grid_node.id)
        .into_iter()
        .last()
        .expect("detail grid body_host");
    let mut dg_thumb = None;
    let mut dg_hit = None;
    for c in harness.window().children(grid_body_host) {
        let m = harness.window().node_motion(c);
        if let Some(r) = m.rect_override()
            && r[2] > 0.5
            && r[3] > 0.5
        {
            if m.opacity.is_some() {
                dg_thumb = Some(r);
            } else {
                dg_hit = Some(r);
            }
        }
    }
    let dg_tr = dg_thumb.expect("hyperliquid detail grid 3px thumb");
    let dg_hr = dg_hit.expect("hyperliquid detail grid hit target");
    assert!((dg_tr[2] - 3.0).abs() < 0.2, "rest thumb width must be 3px");
    harness.drag(
        (dg_hr[0] + dg_hr[2] * 0.5, dg_hr[1] + dg_hr[3] * 0.5),
        (dg_hr[0] + dg_hr[2] * 0.5, dg_hr[1] + dg_hr[3] * 0.5 + 300.0),
        6,
    );
    harness.pump_frames(4, 16.6);
    assert_contains_text(harness.window(), "5,001");
    assert_eq!(
        find_node_by_a11y(harness.window(), accesskit::Role::Grid, "data grid")
            .expect("persistent detail grid after thumb drag")
            .id,
        grid_node.id
    );

    harness.click_a11y(accesskit::Role::Button, "Back to overview");
    harness.pump_until(Duration::from_secs(2), |h| {
        find_node_by_a11y(
            h.window(),
            accesskit::Role::Button,
            "Manage monitored addresses",
        )
        .is_some()
    });
    harness.click_a11y(accesskit::Role::Button, "Manage monitored addresses");
    harness.pump_until(Duration::from_secs(2), |h| {
        find_node_by_a11y(
            h.window(),
            accesskit::Role::Dialog,
            "Manage monitored addresses",
        )
        .is_some()
    });
    assert!(harness.pump_until_idle(60).idle);

    let dialog_panel = find_node_by_a11y(
        harness.window(),
        accesskit::Role::Dialog,
        "Manage monitored addresses",
    )
    .expect("dialog panel");
    let dialog_list = harness
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::List)
                && n.x >= dialog_panel.x
                && n.x + n.width <= dialog_panel.x + dialog_panel.width
        })
        .expect("dialog address list");
    let dx = dialog_list.x + dialog_list.width * 0.5;
    let dy = dialog_list.y + dialog_list.height * 0.5;
    assert_contains_text(harness.window(), &first_hex[..10]);
    assert_not_contains_text(harness.window(), &last_hex[..10]);

    harness.wheel_px(dx, dy, 0.0, 5000.0, Modifiers::empty());
    harness.pump_frames(3, 16.6);
    assert_contains_text(harness.window(), &last_hex[..10]);
    assert_eq!(
        harness
            .dom_nodes()
            .into_iter()
            .find(|n| {
                n.visible
                    && n.a11y_role == Some(accesskit::Role::List)
                    && n.x >= dialog_panel.x
                    && n.x + n.width <= dialog_panel.x + dialog_panel.width
            })
            .expect("persistent dialog list")
            .id,
        dialog_list.id
    );

    harness.wheel_px(dx, dy, 0.0, -5000.0, Modifiers::empty());
    harness.pump_frames(3, 16.6);
    assert_contains_text(harness.window(), &first_hex[..10]);

    let mut dlg_thumb = None;
    let mut dlg_hit = None;
    for c in harness.window().children(dialog_list.id) {
        let m = harness.window().node_motion(c);
        if let Some(r) = m.rect_override()
            && r[2] > 0.5
            && r[3] > 0.5
        {
            if m.opacity.is_some() {
                dlg_thumb = Some(r);
            } else {
                dlg_hit = Some(r);
            }
        }
    }
    let dlg_tr = dlg_thumb.expect("hyperliquid dialog 3px thumb");
    let dlg_hr = dlg_hit.expect("hyperliquid dialog hit target");
    assert!(
        (dlg_tr[2] - 3.0).abs() < 0.2,
        "rest thumb width must be 3px"
    );
    harness.drag(
        (dlg_hr[0] + dlg_hr[2] * 0.5, dlg_hr[1] + dlg_hr[3] * 0.5),
        (
            dlg_hr[0] + dlg_hr[2] * 0.5,
            dlg_hr[1] + dlg_hr[3] * 0.5 + 200.0,
        ),
        6,
    );
    harness.pump_frames(4, 16.6);
    assert_contains_text(harness.window(), &last_hex[..10]);
    assert_eq!(
        harness
            .dom_nodes()
            .into_iter()
            .find(|n| {
                n.visible
                    && n.a11y_role == Some(accesskit::Role::List)
                    && n.x >= dialog_panel.x
                    && n.x + n.width <= dialog_panel.x + dialog_panel.width
            })
            .expect("persistent dialog list after thumb drag")
            .id,
        dialog_list.id
    );
}

#[test]
fn venue_lifecycle_referenced_venues_connect_action_and_disconnect_preservation() {
    let rig_slot: Arc<Mutex<Option<Arc<FakeHyperliquidRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let target_wallet = wallet('b');
    let now = now_ms();

    let empty_rig_init = Arc::new(FakeHyperliquidRig::new());
    let empty_rig_srv = Arc::clone(&empty_rig_init);
    let empty_harness = WidgetHarness::for_widget::<HyperliquidWalletWidget>(
        i18n_locales::catalog::embedded(),
        HyperliquidWalletConfig::default(),
        move |_rt, services, _host| {
            empty_rig_srv.register_services(services);
        },
    );
    assert_eq!(
        empty_harness
            .manager
            .stage()
            .pane_widget_ref::<HyperliquidWalletWidget>(&empty_harness.primary_pane)
            .expect("hw")
            .referenced_venues(),
        VenueMask::EMPTY
    );
    assert_not_contains_text(empty_harness.window(), "top left");

    let cfg = HyperliquidWalletConfig {
        addresses: vec![target_wallet],
    };
    let mut harness = WidgetHarness::for_widget::<HyperliquidWalletWidget>(
        i18n_locales::catalog::embedded(),
        cfg,
        move |_rt, services, _host| {
            let rig = Arc::new(FakeHyperliquidRig::new());
            rig.seed_default_wallet(target_wallet, now);
            rig.register_services(services);
            *rig_init.lock() = Some(rig);
        },
    );
    assert_eq!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<HyperliquidWalletWidget>(&harness.primary_pane)
            .expect("hw")
            .referenced_venues(),
        VenueMask::single(VenueId::Hyperliquid)
    );
    assert_contains_text(harness.window(), "Hyperliquid Disconnected");
    assert_contains_text(harness.window(), "Connect Hyperliquid");

    harness.click_a11y(accesskit::Role::Button, "Connect Hyperliquid");
    harness.pump_frames(2, 16.6);
    assert_eq!(
        harness.spy.venue_requests(),
        vec![VenueHostRequest::Connect(VenueId::Hyperliquid)]
    );

    harness.set_venue_state(VenueId::Hyperliquid, VenueLoadState::Loading);
    assert_contains_text(harness.window(), "Connecting Hyperliquid");

    harness.set_venue_state(
        VenueId::Hyperliquid,
        VenueLoadState::Failed(MarketError::Timeout),
    );
    assert_contains_text(harness.window(), "Retry");
    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_frames(2, 16.6);
    assert_eq!(
        harness.spy.venue_requests(),
        vec![
            VenueHostRequest::Connect(VenueId::Hyperliquid),
            VenueHostRequest::Connect(VenueId::Hyperliquid),
        ]
    );

    harness.trigger_surface_action(&harness.primary_pane.clone(), ACTION_OPEN_CONNECTION_CENTER);
    assert_eq!(
        harness.spy.venue_requests().last(),
        Some(&VenueHostRequest::OpenConnectionCenter)
    );

    let rig = rig_slot.lock().clone().expect("rig");
    rig.load_hyperliquid();
    harness.bump_catalog();
    harness.pump_until(Duration::from_secs(2), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains(&target_wallet.to_hex()[..10]))
    });

    rig.hub.set_catalog(Vec::new(), Vec::new());
    harness.bump_catalog();
    harness.set_venue_state(VenueId::Hyperliquid, VenueLoadState::Unloaded);
    assert_contains_text(harness.window(), "Hyperliquid Disconnected");
    assert_eq!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<HyperliquidWalletWidget>(&harness.primary_pane)
            .expect("hw")
            .config()
            .addresses,
        vec![target_wallet]
    );

    rig.load_hyperliquid();
    harness.bump_catalog();
    harness.pump_until(Duration::from_secs(2), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains(&target_wallet.to_hex()[..10]))
    });
}

#[test]
fn rapid_inmemory_connect_disconnect_credentials_reconnect_preserves_addresses_and_stops_streams() {
    let rig = Arc::new(FakeHyperliquidRig::new());
    let target_wallet = wallet('c');
    let now = now_ms();
    rig.seed_default_wallet(target_wallet, now);

    let empty_rig = Arc::clone(&rig);
    let empty_h = WidgetHarness::for_widget::<HyperliquidWalletWidget>(
        i18n_locales::catalog::embedded(),
        HyperliquidWalletConfig::default(),
        move |_rt, services, _host| {
            empty_rig.register_services(services);
        },
    );
    assert!(empty_h.spy.venue_requests().is_empty());

    let hl_desc = venue_descriptor(VenueId::Hyperliquid);
    let scopes: Vec<ScopeDescriptor> = hl_desc
        .scopes
        .iter()
        .map(|spec| ScopeDescriptor {
            route: VenueRoute::new_static(VenueId::Hyperliquid, spec.scope),
            capabilities: spec.capabilities,
            has_catalog: spec.has_catalog,
        })
        .collect();
    rig.hub
        .set_venue_load_fixture(VenueId::Hyperliquid, scopes, Vec::new());

    let rig_srv = Arc::clone(&rig);
    let mut h = WidgetHarness::for_widget::<HyperliquidWalletWidget>(
        i18n_locales::catalog::embedded(),
        HyperliquidWalletConfig {
            addresses: vec![target_wallet],
        },
        move |_rt, services, _host| {
            rig_srv.register_services(services);
        },
    );
    assert!(h.spy.venue_requests().is_empty());

    for _ in 0..2 {
        h.runtime
            .block_on(rig.hub.load(VenueId::Hyperliquid))
            .expect("load hl");
        h.sync_venue_directory(&*rig.hub);
        h.bump_catalog();
        h.pump_until(Duration::from_secs(3), |harness| {
            harness
                .visible_texts()
                .iter()
                .any(|t| t.contains(&target_wallet.to_hex()[..10]))
        });
        assert!(
            rig.fills_channels
                .lock()
                .get(&target_wallet)
                .and_then(|v| v.last())
                .is_some_and(|p| !p.is_closed())
        );

        h.runtime.block_on(rig.hub.disconnect(VenueId::Hyperliquid));
        h.sync_venue_directory(&*rig.hub);
        h.bump_catalog();
        h.pump_frames(4, 16.6);
        assert_contains_text(h.window(), "Hyperliquid Disconnected");
        assert!(
            rig.fills_channels
                .lock()
                .get(&target_wallet)
                .and_then(|v| v.last())
                .is_some_and(|p| p.is_closed())
        );

        h.set_venue_needs_credentials(VenueId::Hyperliquid, true);
        h.pump_frames(2, 16.6);
        assert_contains_text(h.window(), "Configure Credentials");
        h.set_venue_needs_credentials(VenueId::Hyperliquid, false);
        h.pump_frames(2, 16.6);
        assert_contains_text(h.window(), "Connect Hyperliquid");

        assert_eq!(
            h.manager
                .stage()
                .pane_widget_ref::<HyperliquidWalletWidget>(&h.primary_pane)
                .expect("hw")
                .config()
                .addresses,
            vec![target_wallet]
        );
    }

    h.runtime
        .block_on(rig.hub.load(VenueId::Hyperliquid))
        .expect("reload hl");
    h.sync_venue_directory(&*rig.hub);
    h.bump_catalog();
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains(&target_wallet.to_hex()[..10]))
    });
    assert_not_contains_text(h.window(), "Hyperliquid Disconnected");
}
