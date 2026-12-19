use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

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
use tokio::sync::watch;
use ui::{
    event::{InputKind, KeyCode, KeyState, Modifiers},
    headless::HeadlessBackend,
    kit::icon::IconName,
    math::{LogicalSize, px},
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
use widget_solana_wallet::{
    config::SolanaWalletConfig,
    model::{
        MAX_TRANSFERS, SolanaAddressValidationError, TransferDirection, TransferFeed,
        format_transfer_time, solscan_account_url, solscan_tx_url, strip_paragraph_markup,
        validate_solana_address,
    },
    widget::SolanaWalletWidget,
};

const ADDR_1: &str = "TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA";
const ADDR_2: &str = "ATokenGPvbdGVxr1b2hvZbsiqW5xWH25efTNsLJA8knL";
const ADDR_3: &str = "So11111111111111111111111111111111111111112";
const ADDR_4: &str = "BPFLoaderUpgradeab1e11111111111111111111111";
const ADDR_SYSTEM: &str = "11111111111111111111111111111111";

fn wallet_selection(address: &str, created_at: i64) -> WalletSelection {
    WalletSelection {
        address: SmolStr::new(address),
        created_at_ms: UnixMillis::new(created_at).expect("valid created_at"),
    }
}

fn entitlements_with_limit(revision: u64, solana_limit: u32) -> SessionEntitlements {
    SessionEntitlements {
        revision,
        plan: PlanCode::Pro,
        features: PlanFeatures {
            solana_wallet: solana_limit,
            ..PlanFeatures::default()
        },
        next_change_at: None,
    }
}

struct TestSource {
    hub: InMemoryKytrixHub,
    _entitlements_guard: watch::Receiver<Option<SessionEntitlements>>,
    sol_error: Mutex<Option<KytrixError>>,
    subscribe_error: Mutex<Option<KytrixError>>,
}

impl TestSource {
    fn new(
        selections: Vec<WalletSelection>,
        limit: usize,
        sol_error: Option<KytrixError>,
        subscribe_error: Option<KytrixError>,
    ) -> Self {
        let hub = InMemoryKytrixHub::new();
        let entitlements_guard = hub.subscribe_entitlements();
        hub.state.write().sol_selections = Ok(selections);
        hub.set_entitlements(Some(entitlements_with_limit(1, limit as u32)));
        Self {
            hub,
            _entitlements_guard: entitlements_guard,
            sol_error: Mutex::new(sol_error),
            subscribe_error: Mutex::new(subscribe_error),
        }
    }

    fn set_sol_error(&self, error: Option<KytrixError>) {
        *self
            .sol_error
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = error;
    }

    fn set_subscribe_error(&self, error: Option<KytrixError>) {
        *self
            .subscribe_error
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = error;
    }

    fn set_sol_selections(&self, selections: Vec<WalletSelection>) {
        self.hub.state.write().sol_selections = Ok(selections);
    }

    fn current_addresses(&self) -> Vec<String> {
        self.hub
            .state
            .read()
            .sol_selections
            .as_ref()
            .map(|selections| selections.iter().map(|s| s.address.to_string()).collect())
            .unwrap_or_default()
    }

    fn push_session_quota(&self, revision: u64, limit: u32) {
        self.hub
            .set_entitlements(Some(entitlements_with_limit(revision, limit)));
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
            chain: WalletChain::Solana,
            event_id: SmolStr::new(event_id),
            tx_hash: SmolStr::new(tx_hash),
            from_address: addrs.0.map(SmolStr::new),
            to_address: addrs.1.map(SmolStr::new),
            amount: SmolStr::new(amount),
            token_symbol: SmolStr::new(token_symbol),
            timestamp_ms: UnixMillis::from_secs(timestamp_secs).expect("valid ts"),
        };
        let state = self.hub.state.read();
        for producer in &state.sol_producers {
            if !producer.is_closed() {
                let _ = producer.try_push(transfer.clone());
            }
        }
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
        if chain == WalletChain::Solana
            && let Some(error) = self
                .sol_error
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        {
            return Box::pin(async move { Err(error) });
        }
        self.hub.wallet_selections(chain)
    }

    fn add_wallet_selection(
        &self,
        chain: WalletChain,
        address: SmolStr,
    ) -> BoxFuture<'_, MutationOutcome<Vec<WalletSelection>>> {
        if chain == WalletChain::Solana
            && let Some(error) = self
                .sol_error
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
        if chain == WalletChain::Solana
            && let Some(error) = self
                .sol_error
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
        if chain == WalletChain::Solana
            && let Some(error) = self
                .subscribe_error
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        {
            return Box::pin(async move { Err(error) });
        }
        let fut = self.hub.subscribe_wallet_transfers(chain);
        if chain == WalletChain::Solana
            && let Some(producer) = self.hub.state.read().sol_producers.last()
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
    fn set_sol_error(&self, error: Option<KytrixError>) {
        self.source.set_sol_error(error);
    }

    fn set_subscribe_error(&self, error: Option<KytrixError>) {
        self.source.set_subscribe_error(error);
    }

    fn set_sol_selections(&self, selections: Vec<WalletSelection>) {
        self.source.set_sol_selections(selections);
    }

    fn current_addresses(&self) -> Vec<String> {
        self.source.current_addresses()
    }

    fn push_session_quota(&self, revision: u64, limit: u32) {
        self.source.push_session_quota(revision, limit);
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
}

fn clear_text_input(harness: &mut WidgetHarness, count: usize) {
    harness.key_tap(KeyCode::End, Modifiers::empty());
    for _ in 0..count {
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

fn spawn_harness(
    selections: Vec<WalletSelection>,
    limit: usize,
    sol_error: Option<KytrixError>,
    subscribe_error: Option<KytrixError>,
    signed_in: bool,
) -> (WidgetHarness, TestRig) {
    let rig_slot: Arc<Mutex<Option<TestRig>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let harness = WidgetHarness::for_widget::<SolanaWalletWidget>(
        i18n_locales::catalog::embedded(),
        SolanaWalletConfig,
        move |_rt, services, host| {
            let source = Arc::new(TestSource::new(
                selections,
                limit,
                sol_error,
                subscribe_error,
            ));
            let user_id = SmolStr::new_static("sol-test-user");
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

#[test]
fn descriptor_config_base58_validation_feed_ordering_and_formatting() {
    assert_eq!(
        SolanaWalletWidget::DESCRIPTOR.id.as_str(),
        "kytrix.solana_wallet"
    );
    assert_eq!(
        SolanaWalletWidget::DESCRIPTOR.display_name_key,
        "widget.names.solana_wallet"
    );
    assert_eq!(
        SolanaWalletWidget::DESCRIPTOR.description_key,
        Some("widget.descriptions.solana_wallet")
    );
    assert_eq!(
        SolanaWalletWidget::DESCRIPTOR.category,
        WidgetCategory::Wallets
    );
    assert_eq!(SolanaWalletWidget::DESCRIPTOR.icon, IconName::Wallet);
    assert_eq!(
        SolanaWalletWidget::DESCRIPTOR.instrument_role,
        InstrumentRole::None
    );
    assert_eq!(
        SolanaWalletConfig::SCHEMA_VERSION,
        WidgetConfigSchemaVersion::V1
    );

    let encoded = VersionedWidgetConfig::encode(&SolanaWalletConfig).expect("encode config");
    assert_eq!(encoded.schema_version, WidgetConfigSchemaVersion::V1);
    assert_eq!(
        encoded.decode::<SolanaWalletConfig>(),
        Some(SolanaWalletConfig)
    );
    let malformed = serde_json::from_str::<VersionedWidgetConfig>(
        r#"{"schema_version":1,"payload":"invalid"}"#,
    )
    .expect("envelope parse");
    assert_eq!(
        decode_or_default::<SolanaWalletConfig>(Some(malformed)),
        SolanaWalletConfig
    );
    let json = serde_json::to_string(&SolanaWalletConfig).expect("serialize");
    let decoded: SolanaWalletConfig = serde_json::from_str(&json).expect("deserialize");
    assert_eq!(decoded, SolanaWalletConfig);

    assert_eq!(validate_solana_address(ADDR_1), Ok(SmolStr::new(ADDR_1)));
    assert_eq!(
        validate_solana_address(&format!("  {ADDR_2}  ")),
        Ok(SmolStr::new(ADDR_2))
    );
    assert_eq!(
        validate_solana_address(ADDR_SYSTEM),
        Ok(SmolStr::new(ADDR_SYSTEM))
    );
    assert_ne!(
        validate_solana_address(ADDR_1).expect("valid"),
        SmolStr::new(ADDR_1.to_ascii_lowercase())
    );
    assert_eq!(
        validate_solana_address(""),
        Err(SolanaAddressValidationError::Empty)
    );
    assert_eq!(
        validate_solana_address("   "),
        Err(SolanaAddressValidationError::Empty)
    );
    for invalid in [
        "0111111111111111111111111111111111111111111",
        "O111111111111111111111111111111111111111111",
        "I111111111111111111111111111111111111111111",
        "l111111111111111111111111111111111111111111",
        "shortBase58",
        "0x0123456789abcdef0123456789abcdef01234567",
        &"1".repeat(45),
    ] {
        assert_eq!(
            validate_solana_address(invalid),
            Err(SolanaAddressValidationError::InvalidBase58),
            "must reject invalid address {invalid}"
        );
    }

    let mut feed = TransferFeed::with_capacity();
    for idx in 1..=55 {
        assert!(feed.push(WalletTransfer {
            chain: WalletChain::Solana,
            event_id: format_smolstr!("tx-{idx:02}"),
            tx_hash: format_smolstr!("sig-{idx:02}"),
            from_address: Some(SmolStr::new_static(ADDR_1)),
            to_address: Some(SmolStr::new_static(ADDR_2)),
            amount: format_smolstr!("{idx}.5"),
            token_symbol: SmolStr::new_static("SOL"),
            timestamp_ms: UnixMillis::new(idx * 1_000).expect("valid ts"),
        }));
    }
    assert_eq!(feed.len(), MAX_TRANSFERS);
    assert_eq!(feed.items()[0].event_id, "tx-55");
    assert_eq!(feed.items()[MAX_TRANSFERS - 1].event_id, "tx-06");
    assert!(!feed.push(WalletTransfer {
        chain: WalletChain::Solana,
        event_id: SmolStr::new_static("tx-55"),
        tx_hash: SmolStr::new_static("sig-55"),
        from_address: Some(SmolStr::new_static(ADDR_1)),
        to_address: Some(SmolStr::new_static(ADDR_2)),
        amount: SmolStr::new_static("99"),
        token_symbol: SmolStr::new_static("SOL"),
        timestamp_ms: UnixMillis::new(999_000).expect("valid ts"),
    }));
    assert!(!feed.push(WalletTransfer {
        chain: WalletChain::Solana,
        event_id: SmolStr::new_static("tx-old"),
        tx_hash: SmolStr::new_static("sig-old"),
        from_address: Some(SmolStr::new_static(ADDR_1)),
        to_address: Some(SmolStr::new_static(ADDR_2)),
        amount: SmolStr::new_static("1"),
        token_symbol: SmolStr::new_static("SOL"),
        timestamp_ms: UnixMillis::new(1).expect("valid ts"),
    }));

    assert_eq!(
        format_transfer_time(1_700_000_000_000, UtcOffset::UTC),
        "2023-11-14 22:13:20"
    );
    assert_eq!(
        format_transfer_time(
            1_700_000_000_000,
            UtcOffset::from_hms(8, 0, 0).expect("UTC+8")
        ),
        "2023-11-15 06:13:20"
    );
    assert_eq!(format_transfer_time(i64::MAX, UtcOffset::UTC), "--");
    assert_eq!(solscan_tx_url("sig-1"), "https://solscan.io/tx/sig-1");
    assert_eq!(
        solscan_account_url(ADDR_1),
        format!("https://solscan.io/account/{ADDR_1}")
    );
    assert_eq!(
        strip_paragraph_markup("<p align=\"center\">No monitored wallet addresses</p>"),
        "No monitored wallet addresses"
    );

    let mut monitored = ahash::AHashSet::new();
    monitored.insert(SmolStr::new_static(ADDR_1));
    assert_eq!(
        TransferDirection::resolve(Some(ADDR_2), Some(ADDR_1), &monitored),
        TransferDirection::Incoming
    );
    assert_eq!(
        TransferDirection::resolve(None, Some(ADDR_1), &monitored),
        TransferDirection::Incoming
    );
    assert_eq!(
        TransferDirection::resolve(Some(ADDR_1), Some(ADDR_2), &monitored),
        TransferDirection::Outgoing
    );
    assert_eq!(
        TransferDirection::resolve(Some(ADDR_1), Some(ADDR_1), &monitored),
        TransferDirection::SelfTransfer
    );
    assert_eq!(
        TransferDirection::resolve(Some(ADDR_2), Some(ADDR_3), &monitored),
        TransferDirection::Observed
    );
    assert_eq!(
        TransferDirection::resolve(None, None, &monitored),
        TransferDirection::Observed
    );
}

proptest! {
    #[test]
    fn prop_address_validation_config_codec_and_transfer_feed_invariants(
        pad_left in "[ \t]{0,3}",
        pad_right in "[ \t]{0,3}",
        addr_idx in 0_usize..5_usize,
        bad_char in "[0OIl]",
        timestamps in prop::collection::vec(1_i64..1_000_000_i64, 1..90),
    ) {
        let encoded = VersionedWidgetConfig::encode(&SolanaWalletConfig).expect("encode");
        prop_assert_eq!(decode_or_default::<SolanaWalletConfig>(Some(encoded)), SolanaWalletConfig);

        let valid = [ADDR_1, ADDR_2, ADDR_3, ADDR_4, ADDR_SYSTEM][addr_idx];
        let padded = format!("{pad_left}{valid}{pad_right}");
        prop_assert_eq!(validate_solana_address(&padded), Ok(SmolStr::new(valid)));
        prop_assert_eq!(
            validate_solana_address(&format!("{pad_left}{pad_right}")),
            Err(SolanaAddressValidationError::Empty)
        );
        let invalid = format!("{bad_char}{}", "1".repeat(43));
        prop_assert_eq!(
            validate_solana_address(&invalid),
            Err(SolanaAddressValidationError::InvalidBase58)
        );

        let mut feed = TransferFeed::with_capacity();
        for (idx, ts) in timestamps.iter().enumerate() {
            let _ = feed.push(WalletTransfer {
                chain: WalletChain::Solana,
                event_id: format_smolstr!("prop-{idx}"),
                tx_hash: format_smolstr!("sig-prop-{idx}"),
                from_address: Some(SmolStr::new_static(ADDR_1)),
                to_address: Some(SmolStr::new_static(ADDR_2)),
                amount: SmolStr::new_static("1.0"),
                token_symbol: SmolStr::new_static("SOL"),
                timestamp_ms: UnixMillis::new(*ts).expect("valid ts"),
            });
        }
        prop_assert!(feed.len() <= MAX_TRANSFERS);
        for pair in feed.items().windows(2) {
            prop_assert!(pair[0].timestamp_ms >= pair[1].timestamp_ms);
        }
    }
}

#[test]
fn signed_out_to_sign_in_manage_dialog_base58_quota_add_and_delete() {
    let (mut harness, rig) = spawn_harness(Vec::new(), 5, None, None, false);

    assert_contains_text(
        harness.window(),
        "You need to register or log in to use this feature.",
    );
    assert_not_contains_text(harness.window(), "<p");
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(60).idle);

    harness.set_account(Some(rig.user_id.as_str()));
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("No monitored wallet addresses"))
    });
    assert_not_contains_text(harness.window(), "<p");
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Button,
        "Manage monitored wallet addresses",
    );
    assert_no_visible_text_overlap(harness.window());

    harness.click_a11y(accesskit::Role::Button, "Manage monitored wallet addresses");
    harness.pump_until(Duration::from_secs(5), |h| {
        find_node_by_a11y(
            h.window(),
            accesskit::Role::Dialog,
            "Monitored Solana addresses",
        )
        .is_some()
            && h.visible_texts()
                .iter()
                .any(|t| t.contains("Selected addresses: 0/5"))
    });
    assert_has_a11y_role(harness.window(), accesskit::Role::Status, "Quota");
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::TextInput,
        "Solana address",
    );
    assert_no_visible_text_overlap(harness.window());

    rig.push_session_quota(2, 2);
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Selected addresses: 0/2"))
    });

    harness.click_a11y(accesskit::Role::TextInput, "Solana address");
    harness.type_text("0OIlInvalidSolanaKey11111111111111111111111");
    harness.click_a11y(accesskit::Role::Button, "Add wallet address");
    harness.pump_frames(3, 16.6);
    assert_contains_text(harness.window(), "The Solana wallet address is invalid");
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Alert,
        "The Solana wallet address is invalid",
    );
    assert!(rig.current_addresses().is_empty());
    assert_no_visible_text_overlap(harness.window());

    harness.click_a11y(accesskit::Role::TextInput, "Solana address");
    clear_text_input(&mut harness, 45);
    harness.type_text(ADDR_1);
    harness.click_a11y(accesskit::Role::Button, "Add wallet address");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Wallet address added successfully"))
            && h.visible_texts()
                .iter()
                .any(|t| t.contains("Selected addresses: 1/2"))
    });
    assert_contains_text(harness.window(), ADDR_1);
    assert_eq!(rig.current_addresses(), vec![ADDR_1.to_owned()]);
    assert_no_visible_text_overlap(harness.window());

    harness.click_a11y(accesskit::Role::TextInput, "Solana address");
    harness.type_text(ADDR_1);
    harness.click_a11y(accesskit::Role::Button, "Add wallet address");
    harness.pump_frames(3, 16.6);
    assert_contains_text(
        harness.window(),
        "The address already exists or the current quota is full",
    );
    assert_eq!(rig.current_addresses().len(), 1);

    harness.click_a11y(accesskit::Role::TextInput, "Solana address");
    clear_text_input(&mut harness, 45);
    harness.type_text(ADDR_2);
    harness.key_tap(KeyCode::Enter, Modifiers::empty());
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Selected addresses: 2/2"))
    });
    assert_contains_text(harness.window(), ADDR_2);
    assert_eq!(
        rig.current_addresses(),
        vec![ADDR_2.to_owned(), ADDR_1.to_owned()]
    );

    harness.click_a11y(accesskit::Role::TextInput, "Solana address");
    harness.type_text(ADDR_3);
    harness.click_a11y(accesskit::Role::Button, "Add wallet address");
    harness.pump_frames(3, 16.6);
    assert_contains_text(
        harness.window(),
        "The address already exists or the current quota is full",
    );
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Alert,
        "The address already exists or the current quota is full",
    );
    assert_eq!(rig.current_addresses().len(), 2);

    harness.click_a11y(
        accesskit::Role::Button,
        &format!("Delete current wallet: {ADDR_2}"),
    );
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Selected addresses: 1/2"))
    });
    assert_not_contains_text(harness.window(), ADDR_2);
    assert_eq!(rig.current_addresses(), vec![ADDR_1.to_owned()]);
    assert_no_visible_text_overlap(harness.window());

    harness.key_tap(KeyCode::Escape, Modifiers::empty());
    harness.pump_frames(3, 16.6);
    assert!(
        find_node_by_a11y(
            harness.window(),
            accesskit::Role::Dialog,
            "Monitored Solana addresses",
        )
        .is_none()
    );
    assert_contains_text(harness.window(), "No data");
    assert!(harness.pump_until_idle(60).idle);

    harness.set_account(None);
    harness.pump_until(Duration::from_secs(2), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("You need to register or log in"))
    });
    assert!(harness.pump_until_idle(60).idle);
}

#[test]
fn live_transfers_cap_50_wheel_scroll_pixels_and_explorer_copy_actions() {
    let (mut harness, rig) = spawn_harness(vec![wallet_selection(ADDR_1, 1)], 5, None, None, true);

    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t == "No data")
    });
    assert!(harness.pump_until_idle(60).idle);

    let pane_container = harness
        .manager
        .stage()
        .pane_container(&harness.primary_pane)
        .expect("pane container");
    assert_non_zero_area(harness.window(), pane_container);
    let pane_rect = harness.rect_of(pane_container);
    let img_empty = harness.readback();
    assert_not_blank(&img_empty);

    for idx in 1..=55_i64 {
        let (from, to, symbol) = if idx == 54 {
            (None, Some(ADDR_1), "SOL")
        } else if idx % 3 == 0 {
            (Some(ADDR_1), Some(ADDR_1), "SOL")
        } else if idx % 2 == 0 {
            (Some(ADDR_1), Some(ADDR_3), "USDC")
        } else {
            (Some(ADDR_2), Some(ADDR_1), "SOL")
        };
        rig.push_transfer(
            &format!("evt-{idx:02}"),
            &format!("sig-{idx:02}"),
            (from, to),
            &format!("{}.25", 100 + idx),
            symbol,
            1_700_000_000 + idx,
        );
    }

    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("155.25 SOL"))
    });
    assert!(harness.pump_until_idle(120).idle);

    assert_contains_text(harness.window(), "155.25 SOL");
    assert_contains_text(harness.window(), "IN");
    assert_contains_text(harness.window(), "OUT");
    assert_contains_text(harness.window(), "SELF");
    assert_contains_text(harness.window(), ADDR_1);
    assert_contains_text(harness.window(), ADDR_2);
    assert_contains_text(harness.window(), "--");
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::List,
        "Scroll wallet transfers",
    );
    assert_has_a11y_role(harness.window(), accesskit::Role::ListItem, "item 0");
    assert_no_visible_text_overlap(harness.window());

    let newest_node = find_node_by_text(harness.window(), "155.25 SOL").expect("newest transfer");
    assert_contained_within(harness.window(), newest_node.id, pane_container, 2.0);

    let img_populated = harness.readback();
    assert_region_non_uniform(&img_populated, pane_rect);
    assert_region_changed(&img_empty, &img_populated, pane_rect, 0.005);

    harness.click_a11y(accesskit::Role::Button, "Solscan TX: sig-55");
    assert_eq!(
        harness.spy.open_urls(),
        vec![SmolStr::new_static("https://solscan.io/tx/sig-55")]
    );

    harness.click_a11y(
        accesskit::Role::Button,
        &format!("Solscan Account (From): {ADDR_2}"),
    );
    assert!(
        harness
            .spy
            .open_urls()
            .contains(&solscan_account_url(ADDR_2))
    );

    harness.click_a11y(
        accesskit::Role::Button,
        &format!("Copy wallet address (To): {ADDR_1}"),
    );
    assert_eq!(harness.spy.clipboard(), vec![SmolStr::new_static(ADDR_1)]);

    let list_node = find_node_by_a11y(
        harness.window(),
        accesskit::Role::List,
        "Scroll wallet transfers",
    )
    .expect("transfer list node");
    let cx = list_node.x + list_node.width * 0.5;
    let cy = list_node.y + list_node.height * 0.5;

    assert_not_contains_text(harness.window(), "106.25 SOL");
    harness.wheel_px(cx, cy, 0.0, 5000.0, Modifiers::empty());
    harness.pump_frames(3, 16.6);
    assert_contains_text(harness.window(), "106.25 SOL");
    assert_not_contains_text(harness.window(), "105.25 SOL");
    assert_not_contains_text(harness.window(), "101.25 SOL");
    assert_no_visible_text_overlap(harness.window());

    let img_scrolled = harness.readback();
    assert_region_changed(&img_populated, &img_scrolled, pane_rect, 0.005);

    harness.set_reduce_motion(true);
    rig.push_transfer(
        "evt-56",
        "sig-56",
        (Some(ADDR_4), Some(ADDR_1)),
        "99.5",
        "JUP",
        1_700_000_100,
    );
    harness.wheel_px(cx, cy, 0.0, -5000.0, Modifiers::empty());
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("99.5 JUP"))
    });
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
    let tr = thumb_rect.expect("solana_wallet floating 3px thumb");
    let hr = hit_rect.expect("solana_wallet hit target");
    assert!((tr[2] - 3.0).abs() < 0.2, "rest thumb width must be 3px");
    let dx = hr[0] + hr[2] * 0.5;
    let dy = hr[1] + hr[3] * 0.5;
    harness.drag((dx, dy), (dx, dy + 800.0), 6);
    harness.pump_frames(4, 16.6);
    assert_not_contains_text(harness.window(), "99.5 JUP");
    assert_contains_text(harness.window(), "107.25 SOL");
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
    assert!(harness.pump_until_idle(12).idle);
}

#[test]
fn rpc_error_entitlement_required_missing_connector_and_retry_recovery() {
    let (mut harness, rig) = spawn_harness(
        Vec::new(),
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

    rig.set_subscribe_error(Some(KytrixError::EntitlementRequired));
    rig.set_sol_error(None);
    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("The current account is not entitled to this feature"))
    });
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Retry");
    assert_no_visible_text_overlap(harness.window());

    rig.set_subscribe_error(None);
    rig.set_sol_selections(Vec::new());
    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("No monitored wallet addresses"))
    });

    rig.set_sol_selections(vec![wallet_selection(ADDR_1, 1)]);
    harness.click_a11y(accesskit::Role::Button, "Manage monitored wallet addresses");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains(ADDR_1))
    });
    harness.click_a11y(accesskit::Role::Button, "Refresh wallet addresses");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Selected addresses: 1/5"))
    });
    harness.click_a11y(accesskit::Role::Button, "Close");
    harness.pump_frames(3, 16.6);
    assert_contains_text(harness.window(), "No data");

    rig.push_transfer(
        "evt-recover",
        "sig-recover",
        (Some(ADDR_2), Some(ADDR_1)),
        "7.5",
        "SOL",
        1_700_000_200,
    );
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("7.5 SOL"))
    });
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(120).idle);

    let mut offline_harness = WidgetHarness::for_widget::<SolanaWalletWidget>(
        i18n_locales::catalog::embedded(),
        SolanaWalletConfig,
        |_rt, _services, host| {
            host.account.set(Some(SmolStr::new_static("offline-user")));
        },
    );
    assert_contains_text(
        offline_harness.window(),
        "The Kytrix service connector is closed",
    );
    assert_has_a11y_role(offline_harness.window(), accesskit::Role::Button, "Retry");

    let source = Arc::new(TestSource::new(
        vec![wallet_selection(ADDR_1, 1)],
        5,
        None,
        None,
    ));
    offline_harness
        .host
        .services
        .insert::<dyn KytrixDataSource>(source as Arc<dyn KytrixDataSource>);
    offline_harness.set_account(Some("online-user"));
    offline_harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t == "No data")
    });
    assert!(offline_harness.pump_until_idle(60).idle);
}

#[test]
fn timezone_locale_warm_cache_resize_and_standard_ui_gates() {
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<SolanaWalletWidget>()
        .expect("register solana_wallet");

    let ws_a = WorkspaceId::generate();
    let ws_b = WorkspaceId::generate();
    let pane_a = PaneId::generate();
    let encoded_cfg = VersionedWidgetConfig::encode(&SolanaWalletConfig).expect("encode config");

    let document = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_a.clone()),
        entries: vec![
            WorkspaceEntry {
                id: ws_a.clone(),
                name: SmolStr::new_static("Solana"),
                layout: WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: pane_a.clone(),
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new_static("kytrix.solana_wallet"),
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

    let rig_slot: Arc<Mutex<Option<TestRig>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let mut harness = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        document,
        LogicalSize::new(px(1280.0), px(800.0)),
        HeadlessBackend::Auto,
        move |_rt, services, host| {
            let source = Arc::new(TestSource::new(
                vec![wallet_selection(ADDR_1, 1)],
                5,
                None,
                None,
            ));
            let user_id = SmolStr::new_static("sol-test-user");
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
        h.visible_texts().iter().any(|t| t == "No data")
    });

    rig.push_transfer(
        "evt-tz",
        "sig-tz",
        (Some(ADDR_2), Some(ADDR_1)),
        "42.75",
        "SOL",
        1_700_000_000,
    );
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("42.75 SOL"))
    });
    assert_contains_text(harness.window(), "2023-11-14 22:13:20");
    assert!(harness.pump_until_idle(120).idle);

    harness.set_time_zone(UtcOffset::from_hms(8, 0, 0).expect("UTC+8"));
    assert_contains_text(harness.window(), "2023-11-15 06:13:20");
    assert_not_contains_text(harness.window(), "2023-11-14 22:13:20");

    harness.set_time_zone(UtcOffset::from_hms(-5, 0, 0).expect("UTC-5"));
    assert_contains_text(harness.window(), "2023-11-14 17:13:20");

    harness.set_time_zone(UtcOffset::UTC);
    assert_contains_text(harness.window(), "2023-11-14 22:13:20");

    harness.set_language(Locale::ZhCn);
    assert_contains_text(harness.window(), "从");
    assert_contains_text(harness.window(), "至");
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Button,
        "管理监控钱包地址",
    );
    assert_no_visible_text_overlap(harness.window());

    harness.resize(420.0, 340.0);
    assert_no_visible_text_overlap(harness.window());
    assert_not_blank(&harness.readback());
    harness.resize(1280.0, 800.0);

    harness.set_language(Locale::En);
    assert_contains_text(harness.window(), "From");
    assert_contains_text(harness.window(), "To");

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
    assert_not_contains_text(harness.window(), "42.75 SOL");

    rig.set_subscribe_error(Some(KytrixError::UpstreamUnavailable));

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
    assert_contains_text(harness.window(), "42.75 SOL");
    assert_contains_text(harness.window(), ADDR_1);
    assert_contains_text(harness.window(), "2023-11-14 22:13:20");

    rig.set_subscribe_error(None);
    harness.pump_frames(4, 16.6);
    if find_node_by_a11y(harness.window(), accesskit::Role::Button, "Retry").is_some() {
        harness.click_a11y(accesskit::Role::Button, "Retry");
        harness.pump_until(Duration::from_secs(5), |h| {
            find_node_by_a11y(h.window(), accesskit::Role::Button, "Retry").is_none()
        });
        rig.push_transfer(
            "evt-tz",
            "sig-tz",
            (Some(ADDR_2), Some(ADDR_1)),
            "42.75",
            "SOL",
            1_700_000_000,
        );
        harness.pump_until(Duration::from_secs(5), |h| {
            h.visible_texts().iter().any(|t| t.contains("42.75 SOL"))
        });
    }

    harness.run_standard_ui_gates();

    let pane_node = harness
        .manager
        .stage()
        .pane_container(&pane_a)
        .expect("pane container");
    let pane_rect = harness.rect_of(pane_node);
    assert_region_non_uniform(&harness.readback(), pane_rect);

    assert!(harness.pump_until_idle(120).idle);
}
