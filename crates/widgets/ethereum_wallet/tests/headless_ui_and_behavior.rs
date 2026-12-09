use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use ahash::AHashSet;
use app_config::{
    widget::{VersionedWidgetConfig, WidgetConfig, WidgetConfigSchemaVersion, decode_or_default},
    workspace::{
        PaneContentSpec, PaneSpec, WORKSPACES_SCHEMA_VERSION, WorkspaceEntry, WorkspaceId,
        WorkspaceLayout, WorkspacesDocument,
    },
};
use ethereum_wallet::{
    AddressValidationError, ETHEREUM_WALLET_ENTITLEMENT_KEY, EthereumWalletConfig,
    EthereumWalletWidget, MAX_TRANSFERS, TransferDirection, TransferFeed, TransferItem,
    canonicalize_ethereum_address, explorer_url_for_address, extract_tx_hash, format_time,
};
use i18n::language::codes::LanguageCode;
use kytrix_proto::{
    ServerMessage, SessionState, event as proto_event, server_message, types::v1 as proto_types,
};
use kytrix_service_provider::service::{
    connector::KytrixServiceConnector,
    engine::{ErrorCode, EthereumWalletTransfer},
    fake_server::{FakeKytrixServer, FakeServiceState},
};
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui_core::{
    event::{InputKind, KeyCode, KeyState, Modifiers},
    headless::HeadlessBackend,
    math::{LogicalRect, LogicalSize, px},
};
use ui_kit::kit::IconName;
use widget::{
    prelude::*,
    test_support::{
        WidgetTestHarness, assert_contained_within, assert_contains_text, assert_has_a11y_role,
        assert_no_visible_text_overlap, assert_non_zero_area, assert_not_blank,
        assert_not_contains_text, assert_region_changed, assert_region_non_uniform,
        find_node_by_a11y, find_node_by_text,
    },
};

const ADDR_MIXED_A: &str = "0xAbCdEf0123456789aBcDeF0123456789AbCdEf01";
const ADDR_CANON_A: &str = "0xabcdef0123456789abcdef0123456789abcdef01";
const ADDR_CANON_B: &str = "0x2222222222222222222222222222222222222222";
const ADDR_PEER: &str = "0x9999999999999999999999999999999999999999";
const SAMPLE_TX_HASH: &str = "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

struct TestRig {
    server: Arc<FakeKytrixServer>,
    user_id: SmolStr,
}

impl TestRig {
    fn push_transfer(
        &self,
        event_id: &str,
        from_address: &str,
        to_address: &str,
        amount: &str,
        token_symbol: &str,
        timestamp_secs: i64,
    ) {
        self.server
            .push_event(proto_event::Event::EthereumWalletEvent(
                proto_types::EthereumWalletEvent {
                    event_id: event_id.to_owned(),
                    from_address: from_address.to_owned(),
                    to_address: to_address.to_owned(),
                    amount: amount.to_owned(),
                    token_symbol: token_symbol.to_owned(),
                    timestamp: timestamp_secs,
                },
            ));
    }

    fn push_session_quota(&self, revision: u64, limit: u32) {
        let limit_val = |v: u32| proto_types::EntitlementFeatureValue {
            value: Some(proto_types::entitlement_feature_value::Value::Limit(v)),
        };
        let bool_val = |v: bool| proto_types::EntitlementFeatureValue {
            value: Some(proto_types::entitlement_feature_value::Value::Enabled(v)),
        };
        self.server.push_message(ServerMessage {
            message: Some(server_message::Message::SessionState(SessionState {
                entitlement_revision: revision,
                entitlement_plan_code: proto_types::EntitlementPlanCode::Plus as i32,
                entitlement_values: HashMap::from([
                    ("news".to_owned(), bool_val(true)),
                    (ETHEREUM_WALLET_ENTITLEMENT_KEY.to_owned(), limit_val(limit)),
                ]),
                entitlement_features: Vec::new(),
                next_change_at: None,
            })),
        });
    }

    fn set_eth_error(&self, error: Option<ErrorCode>) {
        self.server
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .eth_error = error;
    }

    fn set_subscribe_error(&self, error: Option<ErrorCode>) {
        self.server
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .subscribe_error = error;
    }

    fn server_addresses(&self) -> Vec<String> {
        self.server
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .eth_selections
            .iter()
            .map(|sel| sel.address.clone())
            .collect()
    }
}

fn proto_selection(address: &str, created_at: i64) -> proto_types::EthereumWalletSelection {
    proto_types::EthereumWalletSelection {
        address: address.to_owned(),
        created_at,
    }
}

fn spawn_widget_harness(
    initial: FakeServiceState,
    signed_in: bool,
) -> (WidgetTestHarness, TestRig) {
    let rig_slot: Arc<Mutex<Option<TestRig>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let harness = WidgetTestHarness::for_widget::<EthereumWalletWidget>(
        EthereumWalletConfig,
        move |rt, services, host| {
            let server = Arc::new(FakeKytrixServer::spawn_on(rt, initial));
            let (connector, user_id) =
                KytrixServiceConnector::spawn_for_test_server(rt, server.url.clone());
            services.insert(Arc::new(connector));
            if signed_in {
                host.account.set(Some(user_id.clone()));
            }
            *rig_init.lock().expect("rig slot") = Some(TestRig { server, user_id });
        },
    );
    let rig = rig_slot
        .lock()
        .expect("rig slot")
        .take()
        .expect("test rig initialized");
    (harness, rig)
}

fn clear_text_input(harness: &mut WidgetTestHarness, chars: usize) {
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
        WidgetCategory::Monitoring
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

    let mut feed = TransferFeed::new();
    for i in 0..55_i64 {
        let inserted = feed.push(EthereumWalletTransfer {
            event_id: format_smolstr!("ev-{i:03}"),
            from_address: SmolStr::new_static(ADDR_PEER),
            to_address: SmolStr::new_static(ADDR_CANON_A),
            amount: format_smolstr!("{i}"),
            token_symbol: SmolStr::new_static("ETH"),
            timestamp: 1_700_000_000_000 + i * 1_000,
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
        feed.push(EthereumWalletTransfer {
            event_id: SmolStr::new_static("ev-054"),
            from_address: SmolStr::new_static(ADDR_PEER),
            to_address: SmolStr::new_static(ADDR_CANON_A),
            amount: SmolStr::new_static("999"),
            token_symbol: SmolStr::new_static("ETH"),
            timestamp: 1_800_000_000_000,
        })
        .is_none()
    );
    assert!(
        feed.push(EthereumWalletTransfer {
            event_id: SmolStr::new_static("ev-old"),
            from_address: SmolStr::new_static(ADDR_PEER),
            to_address: SmolStr::new_static(ADDR_CANON_A),
            amount: SmolStr::new_static("1"),
            token_symbol: SmolStr::new_static("ETH"),
            timestamp: 1_000,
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
        extract_tx_hash(&format!("ethereum:{SAMPLE_TX_HASH}:0")),
        Some(SmolStr::new_static(SAMPLE_TX_HASH))
    );
    assert_eq!(extract_tx_hash("ethereum:short:0"), None);
    assert_eq!(
        explorer_url_for_address(ADDR_CANON_A).as_str(),
        format!("https://etherscan.io/address/{ADDR_CANON_A}")
    );

    let mut monitored = AHashSet::new();
    monitored.insert(SmolStr::new_static(ADDR_CANON_A));
    let incoming = TransferItem {
        event_id: format_smolstr!("ethereum:{SAMPLE_TX_HASH}:1"),
        timestamp: 1_700_000_000_000,
        from_address: SmolStr::new_static(ADDR_PEER),
        to_address: SmolStr::new_static(ADDR_CANON_A),
        amount: SmolStr::new_static("2.5"),
        token_symbol: SmolStr::new_static("ETH"),
    };
    assert_eq!(incoming.direction(&monitored), TransferDirection::Incoming);
    assert_eq!(
        incoming.explorer_url(&monitored).as_str(),
        format!("https://etherscan.io/tx/{SAMPLE_TX_HASH}")
    );
    let outgoing = TransferItem {
        event_id: SmolStr::new_static("evt-2"),
        timestamp: 1_700_000_000_000,
        from_address: SmolStr::new_static(ADDR_CANON_A),
        to_address: SmolStr::new_static(ADDR_PEER),
        amount: SmolStr::new_static("1.0"),
        token_symbol: SmolStr::new_static("USDC"),
    };
    assert_eq!(outgoing.direction(&monitored), TransferDirection::Outgoing);
    assert_eq!(
        outgoing.explorer_url(&monitored).as_str(),
        format!("https://etherscan.io/address/{ADDR_CANON_A}")
    );
}

#[test]
fn signed_out_to_sign_in_and_manage_dialog_validation_canonicalization_quota_and_delete() {
    let (mut harness, rig) = spawn_widget_harness(FakeServiceState::default(), false);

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

    let user_id = rig.user_id.clone();
    harness.set_account(Some(user_id.as_str()));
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
    let initial = FakeServiceState {
        eth_selections: vec![proto_selection(ADDR_CANON_A, 10)],
        eth_limit: 5,
        ..FakeServiceState::default()
    };
    let (mut harness, rig) = spawn_widget_harness(initial, true);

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
        let (from, to, symbol, event_id, amount) = if i == 55 {
            (
                ADDR_PEER.to_owned(),
                ADDR_CANON_A.to_owned(),
                "ETH",
                format!("ethereum:{SAMPLE_TX_HASH}:55"),
                "1055.5".to_owned(),
            )
        } else if i == 53 {
            (
                ADDR_CANON_A.to_owned(),
                ADDR_CANON_A.to_owned(),
                "WETH",
                format!("evt-{i:03}"),
                "1053.5".to_owned(),
            )
        } else if i <= 20 {
            (
                ADDR_CANON_A.to_owned(),
                peer,
                "CHAINLINK",
                format!("evt-{i:03}"),
                format!("{}.123456", 1000 + i),
            )
        } else if i % 2 == 0 {
            (
                ADDR_CANON_A.to_owned(),
                peer,
                "USDC",
                format!("evt-{i:03}"),
                format!("{}.5", 1000 + i),
            )
        } else {
            (
                peer,
                ADDR_CANON_A.to_owned(),
                "ETH",
                format!("evt-{i:03}"),
                format!("{}.5", 1000 + i),
            )
        };
        rig.push_transfer(
            &event_id,
            &from,
            &to,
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
    assert!(harness.pump_until_idle(120).idle);
}

#[test]
fn missing_connector_reports_unavailable_and_recovers_when_injected() {
    let mut harness = WidgetTestHarness::for_widget::<EthereumWalletWidget>(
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

    let server = FakeKytrixServer::spawn_on(
        harness.runtime.handle(),
        FakeServiceState {
            eth_selections: vec![proto_selection(ADDR_CANON_A, 1)],
            eth_limit: 5,
            ..FakeServiceState::default()
        },
    );
    let (connector, user_id) =
        KytrixServiceConnector::spawn_for_test_server(harness.runtime.handle(), server.url.clone());
    harness.host.services.insert(Arc::new(connector));
    harness.set_account(Some(user_id.as_str()));

    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("No data"))
    });
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(60).idle);
    drop(server);
}

#[test]
fn rpc_error_and_entitlement_required_recover_on_retry() {
    let initial = FakeServiceState {
        eth_selections: vec![proto_selection(ADDR_CANON_A, 1)],
        eth_error: Some(ErrorCode::UpstreamUnavailable),
        ..FakeServiceState::default()
    };
    let (mut harness, rig) = spawn_widget_harness(initial, true);

    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Ethereum wallet monitoring is not configured or is unavailable"))
    });
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Retry");
    assert_no_visible_text_overlap(harness.window());

    rig.set_eth_error(None);
    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("No data"))
    });
    assert!(harness.pump_until_idle(60).idle);

    let entitlement_state = FakeServiceState {
        eth_selections: vec![proto_selection(ADDR_CANON_A, 1)],
        subscribe_error: Some(ErrorCode::EntitlementRequired),
        ..FakeServiceState::default()
    };
    let (mut ent_harness, ent_rig) = spawn_widget_harness(entitlement_state, true);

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
        ADDR_PEER,
        ADDR_CANON_A,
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
    };

    let rig_slot: Arc<Mutex<Option<TestRig>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let mut harness = WidgetTestHarness::for_workspace(
        registry,
        doc,
        LogicalSize::new(px(1280.0), px(800.0)),
        HeadlessBackend::CpuReference,
        move |rt, services, host| {
            let server = Arc::new(FakeKytrixServer::spawn_on(
                rt,
                FakeServiceState {
                    eth_selections: vec![proto_selection(ADDR_CANON_A, 1)],
                    eth_limit: 5,
                    ..FakeServiceState::default()
                },
            ));
            let (connector, user_id) =
                KytrixServiceConnector::spawn_for_test_server(rt, server.url.clone());
            services.insert(Arc::new(connector));
            host.account.set(Some(user_id.clone()));
            *rig_init.lock().expect("rig slot") = Some(TestRig { server, user_id });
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
        ADDR_PEER,
        ADDR_CANON_A,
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

    harness.set_language(LanguageCode::ZhCn);
    assert_contains_text(harness.window(), "Ethereum 钱包");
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

    harness.set_language(LanguageCode::En);
    assert_contains_text(harness.window(), "From");
    assert_contains_text(harness.window(), "To");

    harness.set_reduce_motion(true);
    rig.push_transfer(
        "evt-reduce-motion",
        ADDR_CANON_A,
        ADDR_PEER,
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
    assert_not_contains_text(harness.window(), "12.5");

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
