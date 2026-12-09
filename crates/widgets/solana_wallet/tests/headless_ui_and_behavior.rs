use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use app_config::{
    widget::{VersionedWidgetConfig, WidgetConfig, WidgetConfigSchemaVersion},
    workspace::{
        PaneContentSpec, PaneSpec, WORKSPACES_SCHEMA_VERSION, WorkspaceEntry, WorkspaceId,
        WorkspaceLayout, WorkspacesDocument,
    },
};
use i18n::language::codes::LanguageCode;
use kytrix_proto::{
    ServerMessage, SessionState as ProtoSessionState, event as proto_event, server_message,
    types::v1 as proto_types,
};
use kytrix_service_provider::service::{
    connector::KytrixServiceConnector,
    engine::{ErrorCode, SolanaWalletTransfer},
    fake_server::{FakeKytrixServer, FakeServiceState},
};
use smol_str::SmolStr;
use solana_wallet::{
    MAX_TRANSFERS, SolanaAddressValidationError, SolanaWalletConfig, SolanaWalletWidget,
    TransferDirection, TransferFeed, format_transfer_time, solscan_account_url, solscan_tx_url,
    strip_paragraph_markup, validate_solana_address,
};
use time::UtcOffset;
use ui_core::{
    event::{InputKind, KeyCode, KeyState, Modifiers},
    headless::HeadlessBackend,
    math::{LogicalSize, px},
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

const ADDR_1: &str = "TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA";
const ADDR_2: &str = "ATokenGPvbdGVxr1b2hvZbsiqW5xWH25efTNsLJA8knL";
const ADDR_3: &str = "So11111111111111111111111111111111111111112";
const ADDR_4: &str = "BPFLoaderUpgradeab1e11111111111111111111111";
const ADDR_SYSTEM: &str = "11111111111111111111111111111111";

fn proto_selection(address: &str, created_at: i64) -> proto_types::SolanaWalletSelection {
    proto_types::SolanaWalletSelection {
        address: address.to_owned(),
        created_at,
    }
}

fn solana_transfer_event(
    event_id: &str,
    from: &str,
    to: &str,
    amount: &str,
    token_symbol: &str,
    timestamp_secs: i64,
) -> proto_event::Event {
    proto_event::Event::SolanaWalletEvent(proto_types::SolanaWalletEvent {
        event_id: event_id.to_owned(),
        from_address: from.to_owned(),
        to_address: to.to_owned(),
        amount: amount.to_owned(),
        token_symbol: token_symbol.to_owned(),
        timestamp: timestamp_secs,
    })
}

fn session_state_message(revision: u64, solana_limit: u32) -> ServerMessage {
    let limit_val = |v: u32| proto_types::EntitlementFeatureValue {
        value: Some(proto_types::entitlement_feature_value::Value::Limit(v)),
    };
    ServerMessage {
        message: Some(server_message::Message::SessionState(ProtoSessionState {
            entitlement_revision: revision,
            entitlement_plan_code: proto_types::EntitlementPlanCode::Pro as i32,
            entitlement_values: HashMap::from([(
                "solana_wallet_monitoring".to_owned(),
                limit_val(solana_limit),
            )]),
            entitlement_features: vec![proto_types::EntitlementFeature {
                key: "solana_wallet_monitoring".to_owned(),
                display_name_zh: "solana_wallet_monitoring".to_owned(),
                display_name_en: "solana_wallet_monitoring".to_owned(),
                description: String::new(),
                value_type: proto_types::EntitlementFeatureValueType::Limit as i32,
                unit: String::new(),
                min_value: 0,
                max_value: 0,
                sort_order: 0,
            }],
            next_change_at: None,
        })),
    }
}

struct TestRig {
    server: Arc<FakeKytrixServer>,
    user_id: SmolStr,
}

impl TestRig {
    fn set_sol_error(&self, error: Option<ErrorCode>) {
        self.server
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .sol_error = error;
    }

    fn set_subscribe_error(&self, error: Option<ErrorCode>) {
        self.server
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .subscribe_error = error;
    }

    fn set_sol_selections(&self, selections: Vec<proto_types::SolanaWalletSelection>) {
        self.server
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .sol_selections = selections;
    }

    fn current_addresses(&self) -> Vec<String> {
        self.server
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .sol_selections
            .iter()
            .map(|s| s.address.clone())
            .collect()
    }

    fn push_session_quota(&self, revision: u64, limit: u32) {
        self.server
            .push_message(session_state_message(revision, limit));
    }

    fn push_transfer(
        &self,
        event_id: &str,
        from: &str,
        to: &str,
        amount: &str,
        token_symbol: &str,
        timestamp_secs: i64,
    ) {
        self.server.push_event(solana_transfer_event(
            event_id,
            from,
            to,
            amount,
            token_symbol,
            timestamp_secs,
        ));
    }
}

fn clear_text_input(harness: &mut WidgetTestHarness, count: usize) {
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

fn spawn_harness(state: FakeServiceState, signed_in: bool) -> (WidgetTestHarness, TestRig) {
    let rig_slot: Arc<Mutex<Option<TestRig>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let harness = WidgetTestHarness::for_widget::<SolanaWalletWidget>(
        SolanaWalletConfig,
        move |rt, services, host| {
            let server = Arc::new(FakeKytrixServer::spawn_on(rt, state));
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
        WidgetCategory::Monitoring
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
    assert_eq!(encoded.schema_version(), WidgetConfigSchemaVersion::V1);
    assert_eq!(encoded.decode::<SolanaWalletConfig>(), SolanaWalletConfig);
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
        assert!(feed.push(SolanaWalletTransfer {
            event_id: SmolStr::new(format!("tx-{idx:02}")),
            from_address: SmolStr::new_static(ADDR_1),
            to_address: SmolStr::new_static(ADDR_2),
            amount: SmolStr::new(format!("{idx}.5")),
            token_symbol: SmolStr::new_static("SOL"),
            timestamp: idx * 1_000,
        }));
    }
    assert_eq!(feed.len(), MAX_TRANSFERS);
    assert_eq!(feed.items()[0].event_id, "tx-55");
    assert_eq!(feed.items()[MAX_TRANSFERS - 1].event_id, "tx-06");
    assert!(!feed.push(SolanaWalletTransfer {
        event_id: SmolStr::new_static("tx-55"),
        from_address: SmolStr::new_static(ADDR_1),
        to_address: SmolStr::new_static(ADDR_2),
        amount: SmolStr::new_static("99"),
        token_symbol: SmolStr::new_static("SOL"),
        timestamp: 999_000,
    }));
    assert!(!feed.push(SolanaWalletTransfer {
        event_id: SmolStr::new_static("tx-old"),
        from_address: SmolStr::new_static(ADDR_1),
        to_address: SmolStr::new_static(ADDR_2),
        amount: SmolStr::new_static("1"),
        token_symbol: SmolStr::new_static("SOL"),
        timestamp: 1,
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
        TransferDirection::resolve(ADDR_2, ADDR_1, &monitored),
        TransferDirection::Incoming
    );
    assert_eq!(
        TransferDirection::resolve(ADDR_1, ADDR_2, &monitored),
        TransferDirection::Outgoing
    );
    assert_eq!(
        TransferDirection::resolve(ADDR_1, ADDR_1, &monitored),
        TransferDirection::SelfTransfer
    );
    assert_eq!(
        TransferDirection::resolve(ADDR_2, ADDR_3, &monitored),
        TransferDirection::Observed
    );
}

#[test]
fn signed_out_to_sign_in_manage_dialog_base58_quota_add_and_delete() {
    let state = FakeServiceState {
        sol_selections: Vec::new(),
        sol_limit: 5,
        ..FakeServiceState::default()
    };
    let (mut harness, rig) = spawn_harness(state, false);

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
        vec![ADDR_1.to_owned(), ADDR_2.to_owned()]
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
    let state = FakeServiceState {
        sol_selections: vec![proto_selection(ADDR_1, 1)],
        sol_limit: 5,
        ..FakeServiceState::default()
    };
    let (mut harness, rig) = spawn_harness(state, true);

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
        let (from, to, symbol) = if idx % 3 == 0 {
            (ADDR_1, ADDR_1, "SOL")
        } else if idx % 2 == 0 {
            (ADDR_1, ADDR_3, "USDC")
        } else {
            (ADDR_2, ADDR_1, "SOL")
        };
        rig.push_transfer(
            &format!("sig-{idx:02}"),
            from,
            to,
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
    harness.wheel_px(cx, cy, 0.0, -5000.0, Modifiers::empty());
    harness.pump_frames(3, 16.6);
    assert_contains_text(harness.window(), "106.25 SOL");
    assert_not_contains_text(harness.window(), "105.25 SOL");
    assert_not_contains_text(harness.window(), "101.25 SOL");
    assert_no_visible_text_overlap(harness.window());

    let img_scrolled = harness.readback();
    assert_region_changed(&img_populated, &img_scrolled, pane_rect, 0.005);

    harness.set_reduce_motion(true);
    rig.push_transfer("sig-56", ADDR_4, ADDR_1, "99.5", "JUP", 1_700_000_100);
    harness.wheel_px(cx, cy, 0.0, 5000.0, Modifiers::empty());
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("99.5 JUP"))
    });
    assert!(harness.pump_until_idle(12).idle);
}

#[test]
fn rpc_error_entitlement_required_missing_connector_and_retry_recovery() {
    let state = FakeServiceState {
        sol_selections: Vec::new(),
        sol_error: Some(ErrorCode::UpstreamUnavailable),
        ..FakeServiceState::default()
    };
    let (mut harness, rig) = spawn_harness(state, true);

    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Solana wallet monitoring is not configured or is unavailable"))
    });
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Retry");
    assert_no_visible_text_overlap(harness.window());

    rig.set_subscribe_error(Some(ErrorCode::EntitlementRequired));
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

    rig.set_sol_selections(vec![proto_selection(ADDR_1, 1)]);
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

    rig.push_transfer("sig-recover", ADDR_2, ADDR_1, "7.5", "SOL", 1_700_000_200);
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("7.5 SOL"))
    });
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(120).idle);

    let mut offline_harness = WidgetTestHarness::for_widget::<SolanaWalletWidget>(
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

    let server = FakeKytrixServer::spawn_on(
        offline_harness.runtime.handle(),
        FakeServiceState {
            sol_selections: vec![proto_selection(ADDR_1, 1)],
            sol_limit: 5,
            ..FakeServiceState::default()
        },
    );
    let (connector, user_id) = KytrixServiceConnector::spawn_for_test_server(
        offline_harness.runtime.handle(),
        server.url.clone(),
    );
    offline_harness.host.services.insert(Arc::new(connector));
    offline_harness.set_account(Some(user_id.as_str()));
    offline_harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t == "No data")
    });
    assert!(offline_harness.pump_until_idle(60).idle);
    drop(server);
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
    };

    let rig_slot: Arc<Mutex<Option<TestRig>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let mut harness = WidgetTestHarness::for_workspace(
        registry,
        document,
        LogicalSize::new(px(1280.0), px(800.0)),
        HeadlessBackend::CpuReference,
        move |rt, services, host| {
            let server = Arc::new(FakeKytrixServer::spawn_on(
                rt,
                FakeServiceState {
                    sol_selections: vec![proto_selection(ADDR_1, 1)],
                    sol_limit: 5,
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
        h.visible_texts().iter().any(|t| t == "No data")
    });

    rig.push_transfer("sig-tz", ADDR_2, ADDR_1, "42.75", "SOL", 1_700_000_000);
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

    harness.set_language(LanguageCode::ZhCn);
    assert_contains_text(harness.window(), "Solana 钱包");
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

    harness.set_language(LanguageCode::En);
    assert_contains_text(harness.window(), "Solana Wallet");
    assert_contains_text(harness.window(), "From");
    assert_contains_text(harness.window(), "To");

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
    assert_not_contains_text(harness.window(), "42.75 SOL");

    rig.set_subscribe_error(Some(ErrorCode::UpstreamUnavailable));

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
        rig.push_transfer("sig-tz", ADDR_2, ADDR_1, "42.75", "SOL", 1_700_000_000);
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
