use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use ahash::AHashSet;
use data_core::{
    download::BoxFuture,
    error::LocalizedError as _,
    stream::{DataStream, StreamState},
    time::UnixMillis,
};
use i18n::locale::Locale;
use kytrix_model::{
    domains::{
        CryptoEtfSnapshot, EconomicCalendarSnapshot, FearAndGreedSnapshot, MarketIndexQuote,
        MarketIndicesCatalog, NewsEvent, PentagonPizzaIndexSnapshot, ShippingArea, ShippingUpdate,
        WalletChain, WalletSelection, WalletTransfer, XFeedEvent, XPostsBatch, XSelection,
        XUserProfile,
    },
    error::{KytrixError, MutationOutcome},
    memory::InMemoryKytrixHub,
    ports::KytrixDataSource,
    session::{PlanCode, PlanFeatures, SessionEntitlements},
};
use proptest::prelude::*;
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use tokio::sync::{Notify, watch};
use ui::{
    event::{InputKind, KeyCode, KeyState, Modifiers},
    headless::HeadlessBackend,
    kit::icon::IconName,
    math::{LogicalRect, LogicalSize, px},
};
use widget::{
    contract::Widget,
    descriptor::{InstrumentRole, WidgetCategory},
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
        WidgetConfig, WidgetConfigSchemaVersion, WorkspaceEntry, WorkspaceId, WorkspaceLayout,
        WorkspacesDocument, decode_or_default,
    },
    registry::WidgetRegistry,
};
use widget_ethereum_wallet::{
    config::EthereumWalletConfig,
    model::{
        AddressValidationError, MAX_TRANSFERS, SelectionData, TransferDirection, TransferFeed,
        TransferItem, canonicalize_ethereum_address, explorer_url_for_address, explorer_url_for_tx,
        format_time,
    },
    widget::EthereumWalletWidget,
};

const ADDR_MIXED_A: &str = "0xAbCdEf0123456789aBcDeF0123456789AbCdEf01";
const ADDR_CANON_A: &str = "0xabcdef0123456789abcdef0123456789abcdef01";
const ADDR_CANON_B: &str = "0x2222222222222222222222222222222222222222";
const ADDR_PEER: &str = "0x9999999999999999999999999999999999999999";
const SAMPLE_TX_HASH: &str = "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn wallet_selection(address: &str, created_at: i64) -> WalletSelection {
    WalletSelection {
        address: SmolStr::new(address),
        created_at_ms: UnixMillis::new(created_at).expect("valid created_at"),
    }
}

fn entitlements_with_limit(revision: u64, limit: u32) -> SessionEntitlements {
    SessionEntitlements {
        revision,
        plan: PlanCode::Plus,
        features: PlanFeatures {
            news: true,
            ethereum_wallet: limit,
            ..PlanFeatures::default()
        },
        next_change_at: None,
    }
}

struct TestSource {
    hub: InMemoryKytrixHub,
    _entitlements_guard: watch::Receiver<Option<SessionEntitlements>>,
    eth_error: Mutex<Option<KytrixError>>,
    subscribe_error: Mutex<Option<KytrixError>>,
    selections_gate: Mutex<Option<Arc<Notify>>>,
}

impl TestSource {
    fn new(
        selections: Vec<WalletSelection>,
        limit: usize,
        eth_error: Option<KytrixError>,
        subscribe_error: Option<KytrixError>,
    ) -> Self {
        let hub = InMemoryKytrixHub::new();
        let entitlements_guard = hub.subscribe_entitlements();
        hub.state.write().eth_selections = Ok(selections);
        hub.set_entitlements(Some(entitlements_with_limit(1, limit as u32)));
        Self {
            hub,
            _entitlements_guard: entitlements_guard,
            eth_error: Mutex::new(eth_error),
            subscribe_error: Mutex::new(subscribe_error),
            selections_gate: Mutex::new(None),
        }
    }

    fn hold_next_selections(&self) -> Arc<Notify> {
        let notify = Arc::new(Notify::new());
        *self
            .selections_gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Arc::clone(&notify));
        notify
    }

    fn push_transfer(
        &self,
        event_id: &str,
        tx_hash: &str,
        addrs: (Option<&str>, Option<&str>),
        amount: &str,
        token_symbol: &str,
        timestamp_secs: i64,
    ) {
        let transfer = WalletTransfer {
            chain: WalletChain::Ethereum,
            event_id: SmolStr::new(event_id),
            tx_hash: SmolStr::new(tx_hash),
            from_address: addrs.0.map(SmolStr::new),
            to_address: addrs.1.map(SmolStr::new),
            amount: SmolStr::new(amount),
            token_symbol: SmolStr::new(token_symbol),
            timestamp_ms: UnixMillis::from_secs(timestamp_secs).expect("valid ts"),
        };
        let state = self.hub.state.read();
        for producer in &state.eth_producers {
            if !producer.is_closed() {
                let _ = producer.try_push(transfer.clone());
            }
        }
    }

    fn push_session_quota(&self, revision: u64, limit: u32) {
        self.hub
            .set_entitlements(Some(entitlements_with_limit(revision, limit)));
    }

    fn set_eth_error(&self, error: Option<KytrixError>) {
        *self
            .eth_error
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = error;
    }

    fn set_subscribe_error(&self, error: Option<KytrixError>) {
        *self
            .subscribe_error
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = error;
    }

    fn server_addresses(&self) -> Vec<String> {
        self.hub
            .state
            .read()
            .eth_selections
            .as_ref()
            .map(|selections| {
                selections
                    .iter()
                    .map(|sel| sel.address.to_string())
                    .collect()
            })
            .unwrap_or_default()
    }
}

impl KytrixDataSource for TestSource {
    fn account_portal_url(&self) -> &str {
        self.hub.account_portal_url()
    }

    fn subscribe_entitlements(&self) -> watch::Receiver<Option<SessionEntitlements>> {
        self.hub.subscribe_entitlements()
    }

    fn subscribe_crypto_etf(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<CryptoEtfSnapshot>, KytrixError>> {
        self.hub.subscribe_crypto_etf()
    }

    fn subscribe_market_indices_catalog(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<MarketIndicesCatalog>, KytrixError>> {
        self.hub.subscribe_market_indices_catalog()
    }

    fn subscribe_economic_calendar(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<EconomicCalendarSnapshot>, KytrixError>> {
        self.hub.subscribe_economic_calendar()
    }

    fn subscribe_fear_and_greed(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<FearAndGreedSnapshot>, KytrixError>> {
        self.hub.subscribe_fear_and_greed()
    }

    fn subscribe_pentagon_pizza_index(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<PentagonPizzaIndexSnapshot>, KytrixError>> {
        self.hub.subscribe_pentagon_pizza_index()
    }

    fn subscribe_news(&self) -> BoxFuture<'_, Result<DataStream<NewsEvent>, KytrixError>> {
        self.hub.subscribe_news()
    }

    fn subscribe_market_indices(
        &self,
        codes: Vec<SmolStr>,
    ) -> BoxFuture<'_, Result<DataStream<MarketIndexQuote>, KytrixError>> {
        self.hub.subscribe_market_indices(codes)
    }

    fn subscribe_shipping_chokepoint(
        &self,
        area: ShippingArea,
    ) -> BoxFuture<'_, Result<DataStream<ShippingUpdate>, KytrixError>> {
        self.hub.subscribe_shipping_chokepoint(area)
    }

    fn wallet_selections(
        &self,
        chain: WalletChain,
    ) -> BoxFuture<'_, Result<Vec<WalletSelection>, KytrixError>> {
        let gate = if chain == WalletChain::Ethereum {
            self.selections_gate
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
        } else {
            None
        };
        let err = if chain == WalletChain::Ethereum {
            self.eth_error
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        } else {
            None
        };
        Box::pin(async move {
            if let Some(notify) = gate {
                notify.notified().await;
            }
            if let Some(error) = err {
                return Err(error);
            }
            self.hub.wallet_selections(chain).await
        })
    }

    fn add_wallet_selection(
        &self,
        chain: WalletChain,
        address: SmolStr,
    ) -> BoxFuture<'_, MutationOutcome<Vec<WalletSelection>>> {
        if chain == WalletChain::Ethereum
            && let Some(error) = self
                .eth_error
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        {
            return Box::pin(async move { MutationOutcome::Rejected(error) });
        }
        self.hub.add_wallet_selection(chain, address)
    }

    fn remove_wallet_selection(
        &self,
        chain: WalletChain,
        address: SmolStr,
    ) -> BoxFuture<'_, MutationOutcome<Vec<WalletSelection>>> {
        if chain == WalletChain::Ethereum
            && let Some(error) = self
                .eth_error
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        {
            return Box::pin(async move { MutationOutcome::Rejected(error) });
        }
        self.hub.remove_wallet_selection(chain, address)
    }

    fn subscribe_wallet_transfers(
        &self,
        chain: WalletChain,
    ) -> BoxFuture<'_, Result<DataStream<WalletTransfer>, KytrixError>> {
        if chain == WalletChain::Ethereum
            && let Some(error) = self
                .subscribe_error
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        {
            return Box::pin(async move { Err(error) });
        }
        let fut = self.hub.subscribe_wallet_transfers(chain);
        if chain == WalletChain::Ethereum
            && let Some(producer) = self.hub.state.read().eth_producers.last()
        {
            producer.set_state(StreamState::Live);
        }
        fut
    }

    fn search_x_users(
        &self,
        query: SmolStr,
    ) -> BoxFuture<'_, Result<Vec<XUserProfile>, KytrixError>> {
        self.hub.search_x_users(query)
    }

    fn x_selections(&self) -> BoxFuture<'_, Result<Vec<XSelection>, KytrixError>> {
        self.hub.x_selections()
    }

    fn add_x_selection(&self, x_user_id: u64) -> BoxFuture<'_, MutationOutcome<Vec<XSelection>>> {
        self.hub.add_x_selection(x_user_id)
    }

    fn remove_x_selection(
        &self,
        x_user_id: u64,
    ) -> BoxFuture<'_, MutationOutcome<Vec<XSelection>>> {
        self.hub.remove_x_selection(x_user_id)
    }

    fn fetch_x_posts(
        &self,
        x_user_id: Option<u64>,
        limit: Option<u16>,
    ) -> BoxFuture<'_, Result<XPostsBatch, KytrixError>> {
        self.hub.fetch_x_posts(x_user_id, limit)
    }

    fn subscribe_x(&self) -> BoxFuture<'_, Result<DataStream<XFeedEvent>, KytrixError>> {
        self.hub.subscribe_x()
    }
}

struct TestRig {
    source: Arc<TestSource>,
    user_id: SmolStr,
}

impl TestRig {
    fn hold_next_selections(&self) -> Arc<Notify> {
        self.source.hold_next_selections()
    }

    fn push_transfer(
        &self,
        event_id: &str,
        tx_hash: &str,
        addrs: (Option<&str>, Option<&str>),
        amount: &str,
        token_symbol: &str,
        timestamp_secs: i64,
    ) {
        self.source.push_transfer(
            event_id,
            tx_hash,
            addrs,
            amount,
            token_symbol,
            timestamp_secs,
        );
    }

    fn push_session_quota(&self, revision: u64, limit: u32) {
        self.source.push_session_quota(revision, limit);
    }

    fn set_eth_error(&self, error: Option<KytrixError>) {
        self.source.set_eth_error(error);
    }

    fn set_subscribe_error(&self, error: Option<KytrixError>) {
        self.source.set_subscribe_error(error);
    }

    fn server_addresses(&self) -> Vec<String> {
        self.source.server_addresses()
    }
}

fn spawn_widget_harness(
    selections: Vec<WalletSelection>,
    limit: usize,
    eth_error: Option<KytrixError>,
    subscribe_error: Option<KytrixError>,
    signed_in: bool,
) -> (WidgetHarness, TestRig) {
    let rig_slot: Arc<Mutex<Option<TestRig>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let harness = WidgetHarness::for_widget::<EthereumWalletWidget>(
        i18n_locales::catalog::embedded(),
        EthereumWalletConfig,
        move |_rt, services, host| {
            let source = Arc::new(TestSource::new(
                selections,
                limit,
                eth_error,
                subscribe_error,
            ));
            let user_id = SmolStr::new_static("eth-test-user");
            services
                .insert::<dyn KytrixDataSource>(Arc::clone(&source) as Arc<dyn KytrixDataSource>);
            if signed_in {
                host.account.set(Some(user_id.clone()));
            }
            *rig_init.lock().expect("rig slot") = Some(TestRig { source, user_id });
        },
    );
    let rig = rig_slot
        .lock()
        .expect("rig slot")
        .take()
        .expect("test rig initialized");
    (harness, rig)
}

fn clear_text_input(harness: &mut WidgetHarness, chars: usize) {
    harness.key_tap(KeyCode::End, Modifiers::empty());
    for _ in 0..chars {
        harness.headless.inject_input(
            harness.win,
            InputKind::Key {
                code: KeyCode::Backspace,
                state: KeyState::Down,
                modifiers: Modifiers::empty(),
                repeat: false,
                text: None,
            },
        );
        harness.headless.inject_input(
            harness.win,
            InputKind::Key {
                code: KeyCode::Backspace,
                state: KeyState::Up,
                modifiers: Modifiers::empty(),
                repeat: false,
                text: None,
            },
        );
    }
    harness.pump_frame(16.6);
}

#[test]
fn descriptor_config_canonicalization_feed_and_formatting_invariants() {
    assert_eq!(
        EthereumWalletWidget::DESCRIPTOR.id.as_str(),
        "kytrix.ethereum_wallet"
    );
    assert_eq!(
        EthereumWalletWidget::DESCRIPTOR.display_name_key,
        "widget.names.ethereum_wallet"
    );
    assert_eq!(
        EthereumWalletWidget::DESCRIPTOR.description_key,
        Some("widget.descriptions.ethereum_wallet")
    );
    assert_eq!(
        EthereumWalletWidget::DESCRIPTOR.category,
        WidgetCategory::Wallets
    );
    assert_eq!(EthereumWalletWidget::DESCRIPTOR.icon, IconName::Wallet);
    assert_eq!(
        EthereumWalletWidget::DESCRIPTOR.instrument_role,
        InstrumentRole::None
    );
    assert_eq!(
        EthereumWalletConfig::SCHEMA_VERSION,
        WidgetConfigSchemaVersion::V1
    );

    let encoded = VersionedWidgetConfig::encode(&EthereumWalletConfig).expect("encode");
    let decoded: EthereumWalletConfig = decode_or_default(Some(encoded));
    assert_eq!(decoded, EthereumWalletConfig);
    let malformed = serde_json::from_str::<VersionedWidgetConfig>(
        r#"{"schema_version":1,"payload":"corrupt"}"#,
    )
    .expect("envelope parse");
    assert_eq!(malformed.decode::<EthereumWalletConfig>(), None);
    assert_eq!(
        decode_or_default::<EthereumWalletConfig>(Some(malformed)),
        EthereumWalletConfig
    );

    assert_eq!(
        canonicalize_ethereum_address(ADDR_MIXED_A),
        Ok(SmolStr::new_static(ADDR_CANON_A))
    );
    assert_eq!(
        canonicalize_ethereum_address(&format!("  {ADDR_MIXED_A}  ")),
        Ok(SmolStr::new_static(ADDR_CANON_A))
    );
    assert_eq!(
        canonicalize_ethereum_address(ADDR_CANON_B),
        Ok(SmolStr::new_static(ADDR_CANON_B))
    );
    assert_eq!(
        canonicalize_ethereum_address(""),
        Err(AddressValidationError::Empty)
    );
    assert_eq!(
        canonicalize_ethereum_address("   "),
        Err(AddressValidationError::Empty)
    );
    assert_eq!(
        canonicalize_ethereum_address("0x1234"),
        Err(AddressValidationError::InvalidFormat)
    );
    assert_eq!(
        canonicalize_ethereum_address("0Xabcdef0123456789abcdef0123456789abcdef01"),
        Err(AddressValidationError::InvalidFormat)
    );
    assert_eq!(
        canonicalize_ethereum_address("0xzzzzzz0123456789abcdef0123456789abcdef01"),
        Err(AddressValidationError::InvalidFormat)
    );
    assert_eq!(
        canonicalize_ethereum_address("4vJ9JU1bJJE96FWSJKvHsmmFADCg4gpZQff4P3bkLKi"),
        Err(AddressValidationError::InvalidFormat)
    );

    let sel_data = SelectionData::from_vec(vec![
        wallet_selection(ADDR_CANON_B, 2),
        wallet_selection(ADDR_CANON_A, 1),
    ]);
    assert_eq!(sel_data.len(), 2);
    assert!(sel_data.contains(ADDR_CANON_A));
    assert!(sel_data.contains(ADDR_CANON_B));

    let mut feed = TransferFeed::new();
    for i in 0..55_i64 {
        let inserted = feed.push(WalletTransfer {
            chain: WalletChain::Ethereum,
            event_id: format_smolstr!("ev-{i:03}"),
            tx_hash: format_smolstr!("{SAMPLE_TX_HASH}"),
            from_address: Some(SmolStr::new_static(ADDR_PEER)),
            to_address: Some(SmolStr::new_static(ADDR_CANON_A)),
            amount: format_smolstr!("{i}"),
            token_symbol: SmolStr::new_static("ETH"),
            timestamp_ms: UnixMillis::new(1_700_000_000_000 + i * 1_000).expect("valid ts"),
        });
        assert!(inserted.is_some());
    }
    assert_eq!(feed.len(), MAX_TRANSFERS);
    assert_eq!(feed.get(0).expect("newest").event_id.as_str(), "ev-054");
    assert_eq!(
        feed.get(MAX_TRANSFERS - 1)
            .expect("oldest")
            .event_id
            .as_str(),
        "ev-005"
    );
    assert!(
        feed.push(WalletTransfer {
            chain: WalletChain::Ethereum,
            event_id: SmolStr::new_static("ev-054"),
            tx_hash: SmolStr::new_static(SAMPLE_TX_HASH),
            from_address: Some(SmolStr::new_static(ADDR_PEER)),
            to_address: Some(SmolStr::new_static(ADDR_CANON_A)),
            amount: SmolStr::new_static("999"),
            token_symbol: SmolStr::new_static("ETH"),
            timestamp_ms: UnixMillis::new(1_800_000_000_000).expect("valid ts"),
        })
        .is_none()
    );
    assert!(
        feed.push(WalletTransfer {
            chain: WalletChain::Ethereum,
            event_id: SmolStr::new_static("ev-old"),
            tx_hash: SmolStr::new_static(SAMPLE_TX_HASH),
            from_address: Some(SmolStr::new_static(ADDR_PEER)),
            to_address: Some(SmolStr::new_static(ADDR_CANON_A)),
            amount: SmolStr::new_static("1"),
            token_symbol: SmolStr::new_static("ETH"),
            timestamp_ms: UnixMillis::new(1_000).expect("valid ts"),
        })
        .is_none()
    );

    assert_eq!(
        format_time(1_700_000_000_000, UtcOffset::UTC).as_str(),
        "2023-11-14 22:13:20"
    );
    assert_eq!(
        format_time(
            1_700_000_000_000,
            UtcOffset::from_hms(8, 0, 0).expect("utc+8")
        )
        .as_str(),
        "2023-11-15 06:13:20"
    );
    assert_eq!(format_time(i64::MAX, UtcOffset::UTC).as_str(), "--");

    assert_eq!(
        explorer_url_for_tx(SAMPLE_TX_HASH).as_str(),
        format!("https://etherscan.io/tx/{SAMPLE_TX_HASH}")
    );
    assert_eq!(
        explorer_url_for_address(ADDR_CANON_A).as_str(),
        format!("https://etherscan.io/address/{ADDR_CANON_A}")
    );

    let mut monitored = AHashSet::new();
    monitored.insert(SmolStr::new_static(ADDR_CANON_A));
    let incoming = TransferItem {
        event_id: SmolStr::new_static("evt-1"),
        tx_hash: SmolStr::new_static(SAMPLE_TX_HASH),
        timestamp: 1_700_000_000_000,
        from_address: None,
        to_address: Some(SmolStr::new_static(ADDR_CANON_A)),
        amount: SmolStr::new_static("2.5"),
        token_symbol: SmolStr::new_static("ETH"),
    };
    assert_eq!(incoming.direction(&monitored), TransferDirection::Incoming);
    assert_eq!(
        incoming.primary_address(&monitored),
        Some(&SmolStr::new_static(ADDR_CANON_A))
    );
    assert_eq!(
        incoming.explorer_url(&monitored).as_str(),
        format!("https://etherscan.io/tx/{SAMPLE_TX_HASH}")
    );
    let outgoing = TransferItem {
        event_id: SmolStr::new_static("evt-2"),
        tx_hash: SmolStr::default(),
        timestamp: 1_700_000_000_000,
        from_address: Some(SmolStr::new_static(ADDR_CANON_A)),
        to_address: None,
        amount: SmolStr::new_static("1.0"),
        token_symbol: SmolStr::new_static("USDC"),
    };
    assert_eq!(outgoing.direction(&monitored), TransferDirection::Outgoing);
    assert_eq!(
        outgoing.explorer_url(&monitored).as_str(),
        format!("https://etherscan.io/address/{ADDR_CANON_A}")
    );
}

proptest! {
    #[test]
    fn prop_canonicalize_ethereum_address_roundtrip(
        bytes in prop::array::uniform20(any::<u8>()),
        uppercase_mask in prop::array::uniform20(any::<bool>()),
        lead_spaces in 0usize..3,
        trail_spaces in 0usize..3,
    ) {
        let mut expected = String::from("0x");
        let mut mixed = " ".repeat(lead_spaces) + "0x";
        for (byte, upper) in bytes.iter().zip(uppercase_mask.iter()) {
            let lo = format!("{byte:02x}");
            expected.push_str(&lo);
            if *upper {
                mixed.push_str(&lo.to_ascii_uppercase());
            } else {
                mixed.push_str(&lo);
            }
        }
        mixed.push_str(&" ".repeat(trail_spaces));
        prop_assert_eq!(canonicalize_ethereum_address(&mixed), Ok(SmolStr::new(expected)));
    }

    #[test]
    fn prop_transfer_feed_orders_descending_and_caps(
        timestamps in prop::collection::vec(1_600_000_000_000i64..1_800_000_000_000i64, 1..80),
    ) {
        let mut feed = TransferFeed::new();
        for (idx, ts) in timestamps.iter().enumerate() {
            let _ = feed.push(WalletTransfer {
                chain: WalletChain::Ethereum,
                event_id: format_smolstr!("ev-{idx:03}"),
                tx_hash: format_smolstr!("0x{idx:064x}"),
                from_address: Some(SmolStr::new_static(ADDR_PEER)),
                to_address: Some(SmolStr::new_static(ADDR_CANON_A)),
                amount: SmolStr::new_static("1.0"),
                token_symbol: SmolStr::new_static("ETH"),
                timestamp_ms: UnixMillis::new(*ts).expect("valid ts"),
            });
        }
        prop_assert!(feed.len() <= MAX_TRANSFERS);
        for pair in 1..feed.len() {
            let prev = feed.get(pair - 1).expect("prev");
            let cur = feed.get(pair).expect("cur");
            prop_assert!(prev.timestamp >= cur.timestamp);
        }
    }
}

#[test]
fn signed_out_loading_sign_in_and_manage_dialog_validation_canonicalization_quota_and_delete() {
    let (mut harness, rig) = spawn_widget_harness(Vec::new(), 5, None, None, false);

    assert_contains_text(
        harness.window(),
        "You need to register or log in to use this feature.",
    );
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Button,
        "Manage monitored wallet addresses",
    );
    harness.click_a11y(accesskit::Role::Button, "Manage monitored wallet addresses");
    assert!(
        find_node_by_a11y(
            harness.window(),
            accesskit::Role::Dialog,
            "Monitored Ethereum addresses"
        )
        .is_none()
    );
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(60).idle);

    let gate = rig.hold_next_selections();
    let connecting_label = harness.host.language.text("common.connecting");
    let user_id = rig.user_id.clone();
    harness.set_account(Some(user_id.as_str()));
    harness.pump_frames(2, 16.6);
    assert_contains_text(harness.window(), connecting_label.as_str());
    assert_no_visible_text_overlap(harness.window());
    gate.notify_one();

    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("No monitored wallet addresses"))
    });
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(60).idle);

    harness.click_a11y(accesskit::Role::Button, "Manage monitored wallet addresses");
    harness.pump_until(Duration::from_secs(5), |h| {
        find_node_by_a11y(
            h.window(),
            accesskit::Role::Dialog,
            "Monitored Ethereum addresses",
        )
        .is_some()
            && h.visible_texts()
                .iter()
                .any(|t| t.contains("Selected addresses: 0/5"))
    });
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::TextInput,
        "Ethereum address",
    );
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Status,
        "Selected addresses: 0/5",
    );
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(60).idle);

    harness.click_a11y(accesskit::Role::TextInput, "Ethereum address");
    harness.type_text("invalid-eth");
    harness.click_a11y(accesskit::Role::Button, "Add wallet address");
    assert_contains_text(harness.window(), "The Ethereum wallet address is invalid");
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Alert,
        "The Ethereum wallet address is invalid",
    );
    assert!(rig.server_addresses().is_empty());
    assert_no_visible_text_overlap(harness.window());

    harness.click_a11y(accesskit::Role::TextInput, "Ethereum address");
    clear_text_input(&mut harness, "invalid-eth".len());
    harness.type_text(ADDR_MIXED_A);
    harness.click_a11y(accesskit::Role::Button, "Add wallet address");

    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Wallet address added successfully"))
            && h.visible_texts().iter().any(|t| t.contains(ADDR_CANON_A))
            && h.visible_texts()
                .iter()
                .any(|t| t.contains("Selected addresses: 1/5"))
    });
    assert_eq!(rig.server_addresses(), vec![ADDR_CANON_A.to_owned()]);
    assert_no_visible_text_overlap(harness.window());

    harness.click_a11y(accesskit::Role::TextInput, "Ethereum address");
    harness.type_text(&ADDR_CANON_A.to_uppercase().replace("0X", "0x"));
    harness.click_a11y(accesskit::Role::Button, "Add wallet address");
    assert_contains_text(
        harness.window(),
        "The address already exists or the current quota is full",
    );
    assert_eq!(rig.server_addresses().len(), 1);

    rig.push_session_quota(2, 1);
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Selected addresses: 1/1"))
    });

    harness.click_a11y(accesskit::Role::TextInput, "Ethereum address");
    clear_text_input(&mut harness, ADDR_CANON_A.len());
    harness.type_text(ADDR_CANON_B);
    harness.click_a11y(accesskit::Role::Button, "Add wallet address");
    assert_contains_text(
        harness.window(),
        "The address already exists or the current quota is full",
    );
    assert_eq!(rig.server_addresses().len(), 1);

    rig.push_session_quota(3, 2);
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Selected addresses: 1/2"))
    });
    harness.click_a11y(accesskit::Role::TextInput, "Ethereum address");
    harness.key_tap(KeyCode::Enter, Modifiers::empty());
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Selected addresses: 2/2"))
            && h.visible_texts().iter().any(|t| t.contains(ADDR_CANON_B))
    });
    assert_eq!(rig.server_addresses().len(), 2);

    let delete_label = format!("Delete current wallet {ADDR_CANON_A}");
    harness.click_a11y(accesskit::Role::Button, &delete_label);
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Selected addresses: 1/2"))
            && !h.visible_texts().iter().any(|t| t.contains(ADDR_CANON_A))
    });
    assert_eq!(rig.server_addresses(), vec![ADDR_CANON_B.to_owned()]);
    assert_no_visible_text_overlap(harness.window());

    harness.click_a11y(accesskit::Role::Button, "Close");
    harness.pump_frames(2, 16.6);
    assert!(
        find_node_by_a11y(
            harness.window(),
            accesskit::Role::Dialog,
            "Monitored Ethereum addresses"
        )
        .is_none()
    );
    assert_contains_text(harness.window(), "No data");
    assert!(harness.pump_until_idle(60).idle);
}

#[test]
fn live_transfers_newest_first_cap_50_virtual_scroll_and_host_spy_actions() {
    let (mut harness, rig) = spawn_widget_harness(
        vec![wallet_selection(ADDR_CANON_A, 10)],
        5,
        None,
        None,
        true,
    );

    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("No data"))
    });
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::List,
        "Scroll wallet transfers",
    );
    assert!(harness.pump_until_idle(60).idle);

    for i in 1_i64..=55_i64 {
        let peer = format!("0x{:040x}", 0x1000_0000_u64 + (i as u64) * 7_919);
        let (from, to, symbol, event_id, tx_hash, amount) = if i == 55 {
            (
                Some(ADDR_PEER.to_owned()),
                Some(ADDR_CANON_A.to_owned()),
                "ETH",
                format!("ethereum:{SAMPLE_TX_HASH}:55"),
                SAMPLE_TX_HASH.to_owned(),
                "1055.5".to_owned(),
            )
        } else if i == 54 {
            (
                None,
                Some(ADDR_CANON_A.to_owned()),
                "USDC",
                format!("evt-{i:03}"),
                format!("0x{i:064x}"),
                "1054.5".to_owned(),
            )
        } else if i == 53 {
            (
                Some(ADDR_CANON_A.to_owned()),
                Some(ADDR_CANON_A.to_owned()),
                "WETH",
                format!("evt-{i:03}"),
                format!("0x{i:064x}"),
                "1053.5".to_owned(),
            )
        } else if i <= 20 {
            (
                Some(ADDR_CANON_A.to_owned()),
                Some(peer),
                "CHAINLINK",
                format!("evt-{i:03}"),
                format!("0x{i:064x}"),
                format!("{}.123456", 1000 + i),
            )
        } else if i % 2 == 0 {
            (
                Some(ADDR_CANON_A.to_owned()),
                Some(peer),
                "USDC",
                format!("evt-{i:03}"),
                format!("0x{i:064x}"),
                format!("{}.5", 1000 + i),
            )
        } else {
            (
                Some(peer),
                Some(ADDR_CANON_A.to_owned()),
                "ETH",
                format!("evt-{i:03}"),
                format!("0x{i:064x}"),
                format!("{}.5", 1000 + i),
            )
        };
        rig.push_transfer(
            &event_id,
            &tx_hash,
            (from.as_deref(), to.as_deref()),
            &amount,
            symbol,
            1_700_000_000 + i * 37,
        );
    }

    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("1055.5"))
            && h.visible_texts().iter().any(|t| t.contains("1054.5"))
    });

    let newest_node = find_node_by_text(harness.window(), "1055.5").expect("newest transfer");
    let second_node = find_node_by_text(harness.window(), "1054.5").expect("second transfer");
    assert!(newest_node.y < second_node.y);

    assert_contains_text(harness.window(), "IN");
    assert_contains_text(harness.window(), "OUT");
    assert_contains_text(harness.window(), "SELF");
    assert_contains_text(harness.window(), "ETH");
    assert_contains_text(harness.window(), "USDC");
    assert_contains_text(harness.window(), "WETH");
    assert_contains_text(harness.window(), "--");
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::List,
        "Scroll wallet transfers",
    );
    assert_has_a11y_role(harness.window(), accesskit::Role::ListItem, "1055.5 ETH");

    let pane_node = harness
        .manager
        .stage()
        .pane_container(&harness.primary_pane)
        .expect("pane container");
    assert_non_zero_area(harness.window(), pane_node);
    assert_contained_within(harness.window(), newest_node.id, pane_node, 2.0);
    assert_no_visible_text_overlap(harness.window());

    assert!(harness.pump_until_idle(120).idle);

    let copy_label = format!("Copy wallet address {ADDR_CANON_A}");
    harness.click_a11y(accesskit::Role::Button, &copy_label);
    harness.pump_frames(2, 16.6);
    assert_eq!(
        harness.spy.clipboard(),
        vec![SmolStr::new_static(ADDR_CANON_A)]
    );

    let explorer_label = format!("Etherscan {ADDR_CANON_A}");
    harness.click_a11y(accesskit::Role::Button, &explorer_label);
    harness.pump_frames(2, 16.6);
    assert_eq!(
        harness.spy.open_urls(),
        vec![format_smolstr!("https://etherscan.io/tx/{SAMPLE_TX_HASH}")]
    );

    let list_node = find_node_by_a11y(
        harness.window(),
        accesskit::Role::List,
        "Scroll wallet transfers",
    )
    .expect("list node");
    let list_rect = LogicalRect::new(
        px(list_node.x),
        px(list_node.y),
        px(list_node.width),
        px(list_node.height),
    );
    let cx = list_node.x + list_node.width * 0.5;
    let cy = list_node.y + list_node.height * 0.5;

    let before_scroll = harness.readback();
    assert_not_blank(&before_scroll);
    assert_region_non_uniform(&before_scroll, list_rect);

    harness.wheel_px(cx, cy, 0.0, 6_000.0, Modifiers::empty());
    harness.pump_frames(3, 16.6);
    assert_not_contains_text(harness.window(), "1055.5");
    assert_contains_text(harness.window(), "1006.123456");
    assert_not_contains_text(harness.window(), "1005.123456");
    assert_not_contains_text(harness.window(), "1001.123456");
    assert_no_visible_text_overlap(harness.window());

    let after_scroll = harness.readback();
    assert_region_changed(&before_scroll, &after_scroll, list_rect, 0.005);

    harness.wheel_px(cx, cy, 0.0, -7_000.0, Modifiers::empty());
    harness.pump_frames(3, 16.6);
    assert_contains_text(harness.window(), "1055.5");
    assert_eq!(
        find_node_by_a11y(
            harness.window(),
            accesskit::Role::List,
            "Scroll wallet transfers",
        )
        .expect("persistent list node")
        .id,
        list_node.id
    );

    let mut thumb_rect = None;
    let mut hit_rect = None;
    for c in harness.window().children(list_node.id) {
        let m = harness.window().node_motion(c);
        if let Some(r) = m.rect_override()
            && r[2] > 0.5
            && r[3] > 0.5
        {
            if m.opacity.is_some() {
                thumb_rect = Some(r);
            } else {
                hit_rect = Some(r);
            }
        }
    }
    let tr = thumb_rect.expect("ethereum_wallet floating 3px thumb");
    let hr = hit_rect.expect("ethereum_wallet hit target");
    assert!((tr[2] - 3.0).abs() < 0.2, "rest thumb width must be 3px");
    let dx = hr[0] + hr[2] * 0.5;
    let dy = hr[1] + hr[3] * 0.5;
    harness.drag((dx, dy), (dx, dy + 800.0), 6);
    harness.pump_frames(4, 16.6);
    assert_not_contains_text(harness.window(), "1055.5");
    assert_contains_text(harness.window(), "1006.123456");
    assert_eq!(
        find_node_by_a11y(
            harness.window(),
            accesskit::Role::List,
            "Scroll wallet transfers",
        )
        .expect("persistent list node after thumb drag")
        .id,
        list_node.id
    );

    assert!(harness.pump_until_idle(120).idle);
}

#[test]
fn missing_connector_reports_unavailable_and_recovers_when_injected() {
    let mut harness = WidgetHarness::for_widget::<EthereumWalletWidget>(
        i18n_locales::catalog::embedded(),
        EthereumWalletConfig,
        |_rt, _services, host| {
            host.account.set(Some(SmolStr::new_static("offline-user")));
        },
    );

    assert_contains_text(
        harness.window(),
        "The wallet transfer stream is not connected",
    );
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Retry");

    let source = Arc::new(TestSource::new(
        vec![wallet_selection(ADDR_CANON_A, 1)],
        5,
        None,
        None,
    ));
    harness
        .host
        .services
        .insert::<dyn KytrixDataSource>(source as Arc<dyn KytrixDataSource>);
    harness.set_account(Some("online-user"));

    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("No data"))
    });
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(60).idle);
}

#[test]
fn rpc_error_and_entitlement_required_recover_on_retry() {
    let (mut harness, rig) = spawn_widget_harness(
        vec![wallet_selection(ADDR_CANON_A, 1)],
        5,
        Some(KytrixError::UpstreamUnavailable),
        None,
        true,
    );
    let expected_upstream = harness
        .host
        .language
        .text(KytrixError::UpstreamUnavailable.i18n_key());

    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains(expected_upstream.as_str()))
    });
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Retry");
    assert_no_visible_text_overlap(harness.window());

    rig.set_eth_error(None);
    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("No data"))
    });
    assert!(harness.pump_until_idle(60).idle);

    let (mut ent_harness, ent_rig) = spawn_widget_harness(
        vec![wallet_selection(ADDR_CANON_A, 1)],
        5,
        None,
        Some(KytrixError::EntitlementRequired),
        true,
    );

    ent_harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("The current account is not entitled to this feature"))
    });
    assert_has_a11y_role(ent_harness.window(), accesskit::Role::Button, "Retry");
    assert_no_visible_text_overlap(ent_harness.window());
    assert!(ent_harness.pump_until_idle(60).idle);

    ent_rig.set_subscribe_error(None);
    ent_harness.click_a11y(accesskit::Role::Button, "Retry");
    ent_harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("No data"))
    });
    ent_rig.push_transfer(
        "evt-recovered",
        SAMPLE_TX_HASH,
        (Some(ADDR_PEER), Some(ADDR_CANON_A)),
        "42.25",
        "ETH",
        1_700_000_000,
    );
    ent_harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("42.25"))
    });
    assert_no_visible_text_overlap(ent_harness.window());
    assert!(ent_harness.pump_until_idle(120).idle);
}

#[test]
fn timezone_locale_reduce_motion_standard_gates_and_warm_cache_restore() {
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<EthereumWalletWidget>()
        .expect("register ethereum wallet widget");

    let encoded = VersionedWidgetConfig::encode(&EthereumWalletConfig).expect("encode");
    let pane_a = PaneId::generate();
    let ws_a = WorkspaceId::generate();
    let ws_b = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_a.clone()),
        entries: vec![
            WorkspaceEntry {
                id: ws_a.clone(),
                name: SmolStr::new_static("Wallet"),
                layout: WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: pane_a.clone(),
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new(EthereumWalletWidget::DESCRIPTOR.id.as_str()),
                            config: Some(encoded),
                        },
                        follow_group: None,
                    },
                },
            },
            WorkspaceEntry {
                id: ws_b.clone(),
                name: SmolStr::new_static("Empty"),
                layout: WorkspaceLayout::Pane {
                    pane: PaneSpec::empty(),
                },
            },
        ],
        widget_defaults: Default::default(),
    };

    let rig_slot: Arc<Mutex<Option<TestRig>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let mut harness = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        LogicalSize::new(px(1280.0), px(800.0)),
        HeadlessBackend::Auto,
        move |_rt, services, host| {
            let source = Arc::new(TestSource::new(
                vec![wallet_selection(ADDR_CANON_A, 1)],
                5,
                None,
                None,
            ));
            let user_id = SmolStr::new_static("eth-test-user");
            services
                .insert::<dyn KytrixDataSource>(Arc::clone(&source) as Arc<dyn KytrixDataSource>);
            host.account.set(Some(user_id.clone()));
            *rig_init.lock().expect("rig slot") = Some(TestRig { source, user_id });
        },
    );
    let rig = rig_slot
        .lock()
        .expect("rig slot")
        .take()
        .expect("rig initialized");

    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("No data"))
    });

    rig.push_transfer(
        "evt-tz-1",
        SAMPLE_TX_HASH,
        (Some(ADDR_PEER), Some(ADDR_CANON_A)),
        "7.75",
        "ETH",
        1_700_000_000,
    );
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("2023-11-14 22:13:20"))
    });
    assert_contains_text(harness.window(), "7.75");
    assert_contains_text(harness.window(), "From");
    assert_contains_text(harness.window(), "To");
    assert!(harness.pump_until_idle(120).idle);

    harness.set_time_zone(UtcOffset::from_hms(8, 0, 0).expect("utc+8"));
    assert_contains_text(harness.window(), "2023-11-15 06:13:20");
    assert_not_contains_text(harness.window(), "2023-11-14 22:13:20");
    assert_no_visible_text_overlap(harness.window());

    harness.set_language(Locale::ZhCn);
    assert_contains_text(harness.window(), "从");
    assert_contains_text(harness.window(), "至");
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Button,
        "管理监控钱包地址",
    );
    assert_has_a11y_role(harness.window(), accesskit::Role::List, "垂直滚动钱包转账");
    assert_no_visible_text_overlap(harness.window());

    harness.click_a11y(accesskit::Role::Button, "管理监控钱包地址");
    harness.pump_frames(2, 16.6);
    assert_contains_text(harness.window(), "监控 Ethereum 地址");
    assert_contains_text(harness.window(), "已选择地址：1/5");
    assert_contains_text(harness.window(), "添加钱包地址");
    assert_no_visible_text_overlap(harness.window());
    harness.click_a11y(accesskit::Role::Button, "关闭");
    harness.pump_frames(2, 16.6);

    harness.set_language(Locale::En);
    assert_contains_text(harness.window(), "From");
    assert_contains_text(harness.window(), "To");

    harness.set_reduce_motion(true);
    rig.push_transfer(
        "evt-reduce-motion",
        SAMPLE_TX_HASH,
        (Some(ADDR_CANON_A), Some(ADDR_PEER)),
        "12.5",
        "USDC",
        1_700_000_060,
    );
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("12.5"))
    });
    assert!(harness.pump_until_idle(6).idle);
    harness.set_reduce_motion(false);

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
    assert_not_contains_text(harness.window(), "12.5");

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
    assert_contains_text(harness.window(), "12.5");
    assert_contains_text(harness.window(), "7.75");
    assert_contains_text(harness.window(), ADDR_CANON_A);
    assert_no_visible_text_overlap(harness.window());

    harness.run_standard_ui_gates();

    harness.resize(420.0, 340.0);
    assert_no_visible_text_overlap(harness.window());
    assert_not_blank(&harness.readback());
    harness.resize(1280.0, 800.0);

    let pane_node = harness
        .manager
        .stage()
        .pane_container(&pane_a)
        .expect("pane container");
    let pane_rect = harness.rect_of(pane_node);
    let img = harness.readback();
    assert_region_non_uniform(&img, pane_rect);

    assert!(harness.pump_until_idle(120).idle);
}
