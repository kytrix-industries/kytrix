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
use cryptocurrency_etf::{
    CryptocurrencyEtfConfig, CryptocurrencyEtfWidget, EtfAsset, EtfFundSelection, EtfParseError,
    EtfWindow,
    model::{
        format_countdown, format_header_date, format_money, format_signed_money,
        strip_paragraph_markup,
    },
    parse_accounting_number, parse_etf,
};
use i18n::language::codes::LanguageCode;
use kytrix_proto::types::v1::{self as proto_types, cryptocurrency_etf as proto_etf};
use kytrix_service_provider::service::{
    connector::KytrixServiceConnector,
    engine::ErrorCode,
    fake_server::{FakeKytrixServer, FakeServiceState},
};
use smol_str::SmolStr;
use time::{Date, Month};
use ui_core::{
    event::InputKind,
    headless::HeadlessBackend,
    math::{LogicalSize, px},
};
use ui_kit::theme::{Appearance, MarketColorScheme};
use widget::{
    prelude::*,
    test_support::{
        WidgetTestHarness, assert_contained_within, assert_contains_text, assert_has_a11y_role,
        assert_no_visible_text_overlap, assert_non_zero_area, assert_not_blank,
        assert_not_contains_text, assert_region_changed, assert_region_non_uniform,
        find_node_by_a11y, find_node_by_text,
    },
};

fn build_rich_wire_etf() -> proto_types::CryptocurrencyEtf {
    let mut btc = HashMap::new();
    let start_julian = Date::from_calendar_date(2026, Month::February, 4)
        .expect("start date")
        .to_julian_day();
    for offset in 0..40_i32 {
        let date = Date::from_julian_day(start_julian + offset).expect("day date");
        let date_str = format_header_date(date).to_string();
        let row = if offset == 39 {
            proto_etf::Btc {
                ibit: "120.5".into(),
                fbtc: "(45.2)".into(),
                ..Default::default()
            }
        } else if offset == 0 {
            proto_etf::Btc {
                ibit: "1,000.0".into(),
                fbtc: "-".into(),
                ..Default::default()
            }
        } else if offset % 3 == 0 {
            proto_etf::Btc {
                ibit: "50.0".into(),
                fbtc: "(80.0)".into(),
                ..Default::default()
            }
        } else {
            proto_etf::Btc {
                ibit: "40.0".into(),
                fbtc: "10.0".into(),
                ..Default::default()
            }
        };
        btc.insert(date_str, row);
    }

    let eth = HashMap::from([
        (
            "2026-03-11".into(),
            proto_etf::Eth {
                etha: "210.0".into(),
                feth: "40.0".into(),
                ..Default::default()
            },
        ),
        (
            "2026-03-12".into(),
            proto_etf::Eth {
                etha: "(30.0)".into(),
                feth: "15.0".into(),
                ..Default::default()
            },
        ),
        (
            "2026-03-13".into(),
            proto_etf::Eth {
                etha: "95.0".into(),
                feth: "-".into(),
                ..Default::default()
            },
        ),
        (
            "2026-03-14".into(),
            proto_etf::Eth {
                etha: "45.0".into(),
                feth: "(15.0)".into(),
                ..Default::default()
            },
        ),
        (
            "2026-03-15".into(),
            proto_etf::Eth {
                etha: "(80.5)".into(),
                feth: "20.0".into(),
                ..Default::default()
            },
        ),
    ]);

    let hype = HashMap::from([(
        "2026-03-15".into(),
        proto_etf::Hype {
            bhyp: "12.5".into(),
            ..Default::default()
        },
    )]);

    proto_types::CryptocurrencyEtf {
        btc,
        eth,
        sol: HashMap::new(),
        hype,
        timestamp: 1_773_532_800_000,
    }
}

fn build_updated_wire_etf() -> proto_types::CryptocurrencyEtf {
    let mut wire = build_rich_wire_etf();
    wire.btc.insert(
        "2026-03-16".into(),
        proto_etf::Btc {
            ibit: "310.0".into(),
            fbtc: "(10.0)".into(),
            ..Default::default()
        },
    );
    wire
}

fn state_with_etf(result: Result<proto_types::CryptocurrencyEtf, ErrorCode>) -> FakeServiceState {
    FakeServiceState {
        etf: result,
        ..FakeServiceState::default()
    }
}

struct TestRig {
    server: Arc<FakeKytrixServer>,
    user_id: SmolStr,
}

impl TestRig {
    fn set_etf(&self, result: Result<proto_types::CryptocurrencyEtf, ErrorCode>) {
        self.server
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .etf = result;
    }
}

fn spawn_widget_harness(
    config: CryptocurrencyEtfConfig,
    initial: Result<proto_types::CryptocurrencyEtf, ErrorCode>,
    signed_in: bool,
) -> (WidgetTestHarness, TestRig) {
    let rig_slot: Arc<Mutex<Option<TestRig>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let harness = WidgetTestHarness::for_widget::<CryptocurrencyEtfWidget>(
        config,
        move |rt, services, host| {
            let server = Arc::new(FakeKytrixServer::spawn_on(rt, state_with_etf(initial)));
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

fn set_market_scheme(harness: &mut WidgetTestHarness, scheme: MarketColorScheme) {
    {
        let (window, reactive) = harness
            .headless
            .app
            .window_and_reactive_mut(harness.win)
            .expect("window");
        let mut cfg = harness.host.theme.get_untracked(reactive).config;
        cfg.market_scheme = scheme;
        harness.host.theme.set_config(reactive, cfg);
        harness
            .manager
            .refresh_theme_or_locale(window, reactive, &harness.host);
    }
    harness.pump_frame(16.6);
}

#[test]
fn model_accounting_parsing_validation_and_config_roundtrip() {
    assert_eq!(
        CryptocurrencyEtfWidget::DESCRIPTOR.id.as_str(),
        "kytrix.cryptocurrency_etf"
    );
    assert_eq!(
        CryptocurrencyEtfWidget::DESCRIPTOR.display_name_key,
        "widget.names.cryptocurrency_etf"
    );
    assert_eq!(
        CryptocurrencyEtfWidget::DESCRIPTOR.description_key,
        Some("widget.descriptions.cryptocurrency_etf")
    );
    assert_eq!(
        CryptocurrencyEtfWidget::DESCRIPTOR.category,
        WidgetCategory::Statistics
    );
    assert_eq!(
        CryptocurrencyEtfWidget::DESCRIPTOR.instrument_role,
        InstrumentRole::None
    );

    let custom_cfg = CryptocurrencyEtfConfig {
        asset: EtfAsset::Eth,
        fund: EtfFundSelection::Named(SmolStr::new_static("ETHA")),
        window: EtfWindow::Days180,
    };
    let encoded = VersionedWidgetConfig::encode(&custom_cfg).expect("encode config");
    assert_eq!(
        encoded.schema_version(),
        CryptocurrencyEtfConfig::SCHEMA_VERSION
    );
    assert_eq!(encoded.decode::<CryptocurrencyEtfConfig>(), custom_cfg);
    assert_eq!(
        CryptocurrencyEtfConfig::SCHEMA_VERSION,
        WidgetConfigSchemaVersion::V1
    );

    let empty_payload =
        serde_json::from_str::<CryptocurrencyEtfConfig>("{}").expect("empty object config");
    assert_eq!(empty_payload, CryptocurrencyEtfConfig::default());

    let malformed = serde_json::from_str::<VersionedWidgetConfig>(
        r#"{"schema_version":1,"payload":"corrupt"}"#,
    )
    .expect("envelope parse");
    assert_eq!(
        malformed.decode::<CryptocurrencyEtfConfig>(),
        CryptocurrencyEtfConfig::default()
    );

    assert_eq!(parse_accounting_number(""), Some(0.0));
    assert_eq!(parse_accounting_number("  "), Some(0.0));
    assert_eq!(parse_accounting_number("-"), Some(0.0));
    assert_eq!(parse_accounting_number("123.4"), Some(123.4));
    assert_eq!(parse_accounting_number("+1,234.5"), Some(1_234.5));
    assert_eq!(parse_accounting_number("-45.2"), Some(-45.2));
    assert_eq!(parse_accounting_number("(45.2)"), Some(-45.2));
    assert_eq!(parse_accounting_number("(1,234.5)"), Some(-1_234.5));
    assert_eq!(parse_accounting_number("( 0.0 )"), Some(0.0));
    assert_eq!(parse_accounting_number("(45.2"), None);
    assert_eq!(parse_accounting_number("45.2)"), None);
    assert_eq!(parse_accounting_number("(-45.2)"), None);
    assert_eq!(parse_accounting_number("(-)"), None);
    assert_eq!(parse_accounting_number("NaN"), None);
    assert_eq!(parse_accounting_number("inf"), None);
    assert_eq!(parse_accounting_number("abc"), None);

    let parsed = parse_etf(build_rich_wire_etf()).expect("valid rich snapshot");
    let btc = parsed.dataset(EtfAsset::Btc);
    assert_eq!(btc.days.len(), 40);
    assert_eq!(
        btc.funds.as_ref(),
        &[SmolStr::new_static("IBIT"), SmolStr::new_static("FBTC")]
    );
    assert_eq!(btc.days_for_window(EtfWindow::Days30).len(), 30);
    assert_eq!(btc.days_for_window(EtfWindow::All).len(), 40);

    let latest_btc = btc.days.last().expect("latest btc day");
    assert_eq!(format_header_date(latest_btc.date), "2026-03-15");
    assert!((latest_btc.total_flow - 75.3).abs() < 1e-6);
    assert!((latest_btc.fund_flows[0] - 120.5).abs() < 1e-6);
    assert!((latest_btc.fund_flows[1] - (-45.2)).abs() < 1e-6);
    assert!(parsed.dataset(EtfAsset::Sol).is_empty());

    let mut bad_fund_cfg = CryptocurrencyEtfConfig {
        asset: EtfAsset::Btc,
        fund: EtfFundSelection::Named(SmolStr::new_static("NONEXISTENT")),
        window: EtfWindow::Days30,
    };
    assert!(bad_fund_cfg.sanitize_for_dataset(&btc));
    assert_eq!(bad_fund_cfg.fund, EtfFundSelection::All);

    let mut invalid_date_wire = proto_types::CryptocurrencyEtf::default();
    invalid_date_wire
        .btc
        .insert("2026-02-30".into(), proto_etf::Btc::default());
    assert!(matches!(
        parse_etf(invalid_date_wire),
        Err(EtfParseError::InvalidDate {
            asset: EtfAsset::Btc,
            ..
        })
    ));

    let mut invalid_num_wire = proto_types::CryptocurrencyEtf::default();
    invalid_num_wire.eth.insert(
        "2026-03-15".into(),
        proto_etf::Eth {
            etha: "(bad)".into(),
            ..Default::default()
        },
    );
    assert!(matches!(
        parse_etf(invalid_num_wire),
        Err(EtfParseError::InvalidNumber {
            asset: EtfAsset::Eth,
            ..
        })
    ));

    let mut overflow_wire = proto_types::CryptocurrencyEtf::default();
    overflow_wire.btc.insert(
        "2026-03-15".into(),
        proto_etf::Btc {
            ibit: "1e308".into(),
            fbtc: "1e308".into(),
            ..Default::default()
        },
    );
    assert!(matches!(
        parse_etf(overflow_wire),
        Err(EtfParseError::NonFiniteTotal {
            asset: EtfAsset::Btc,
            ..
        })
    ));

    assert_eq!(format_countdown(28_800), "8h00m");
    assert_eq!(format_countdown(28_799), "8h00m");
    assert_eq!(format_countdown(28_740), "7h59m");
    assert_eq!(format_countdown(3_600), "1h00m");
    assert_eq!(format_countdown(3_540), "59m");
    assert_eq!(format_countdown(61), "2m");
    assert_eq!(format_countdown(60), "60s");
    assert_eq!(format_countdown(0), "0s");

    assert_eq!(format_money(950.5), "$950.50M");
    assert_eq!(format_money(1_250.0), "$1.25B");
    assert_eq!(format_signed_money(75.3), "+$75.30M");
    assert_eq!(format_signed_money(-45.2), "-$45.20M");
    assert_eq!(
        strip_paragraph_markup("<p align=\"center\">Sign in required.</p>"),
        "Sign in required."
    );
}

#[test]
fn signed_out_sign_in_selectors_hover_and_pixel_updates() {
    let (mut harness, rig) = spawn_widget_harness(
        CryptocurrencyEtfConfig::default(),
        Ok(build_rich_wire_etf()),
        false,
    );

    assert_contains_text(
        harness.window(),
        "You need to register or log in to use this feature.",
    );
    assert_not_contains_text(harness.window(), "<p");
    assert_not_contains_text(harness.window(), "+$75.30M");
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(60).idle);

    harness.set_account(Some(rig.user_id.as_str()));

    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("+$75.30M"))
    });

    assert_contains_text(harness.window(), "2026-03-15");
    assert_contains_text(harness.window(), "ETF net inflow");
    assert_contains_text(harness.window(), "Total net assets");
    assert_contains_text(harness.window(), "Daily net inflow/outflow (M)");
    assert_contains_text(harness.window(), "Total net assets (M)");
    assert_contains_text(harness.window(), "8h00m");

    assert_has_a11y_role(harness.window(), accesskit::Role::TabList, "ETF asset");
    assert_has_a11y_role(harness.window(), accesskit::Role::Tab, "BTC");
    assert_has_a11y_role(harness.window(), accesskit::Role::Tab, "ETH");
    assert_has_a11y_role(harness.window(), accesskit::Role::Tab, "SOL");
    assert_has_a11y_role(harness.window(), accesskit::Role::Tab, "HYPE");
    assert_has_a11y_role(harness.window(), accesskit::Role::ComboBox, "ETF fund: All");
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::ComboBox,
        "ETF time window: 30 days",
    );
    assert_has_a11y_role(harness.window(), accesskit::Role::Canvas, "ETF chart");
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Button,
        "Refresh ETF data now",
    );
    assert_has_a11y_role(harness.window(), accesskit::Role::Status, "Next refresh");

    let pane_container = harness
        .manager
        .stage()
        .pane_container(&harness.primary_pane)
        .expect("pane container");
    assert_non_zero_area(harness.window(), pane_container);

    let canvas_dump =
        find_node_by_a11y(harness.window(), accesskit::Role::Canvas, "ETF chart").expect("canvas");
    assert_non_zero_area(harness.window(), canvas_dump.id);
    assert_contained_within(harness.window(), canvas_dump.id, pane_container, 2.0);
    let kpi_node = find_node_by_text(harness.window(), "+$75.30M").expect("kpi value node");
    assert_contained_within(harness.window(), kpi_node.id, pane_container, 2.0);
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(120).idle);

    let pane_rect = harness.rect_of(pane_container);
    let chart_rect = harness.rect_of(canvas_dump.id);
    let img_btc_all_30 = harness.readback();
    assert_not_blank(&img_btc_all_30);
    assert_region_non_uniform(&img_btc_all_30, chart_rect);

    let hover_x = chart_rect.origin.x.value() + chart_rect.size.width.value() * 0.14;
    let hover_y = chart_rect.origin.y.value() + chart_rect.size.height.value() * 0.45;
    harness.hover(hover_x, hover_y);
    harness.pump_frame(16.6);

    assert_not_contains_text(harness.window(), "2026-03-15");
    let feb_date_hits = harness
        .visible_texts()
        .iter()
        .filter(|t| t.starts_with("2026-02-"))
        .count();
    assert!(
        feb_date_hits >= 2,
        "expected both KPI strip and clamped tooltip to display hovered date, got {feb_date_hits} hits: {:?}",
        harness.visible_texts()
    );
    assert_no_visible_text_overlap(harness.window());
    let img_hovered = harness.readback();
    assert_region_changed(&img_btc_all_30, &img_hovered, chart_rect, 0.004);

    harness
        .headless
        .inject_input(harness.win, InputKind::PointerLeave);
    harness.pump_frame(16.6);
    assert_contains_text(harness.window(), "2026-03-15");
    assert_contains_text(harness.window(), "+$75.30M");
    assert_no_visible_text_overlap(harness.window());

    harness.click_a11y(accesskit::Role::ComboBox, "ETF fund: All");
    assert_has_a11y_role(harness.window(), accesskit::Role::ListBox, "options");
    assert_has_a11y_role(harness.window(), accesskit::Role::ListBoxOption, "IBIT");
    assert_has_a11y_role(harness.window(), accesskit::Role::ListBoxOption, "FBTC");
    assert!(
        find_node_by_a11y(harness.window(), accesskit::Role::ListBoxOption, "GBTC").is_none(),
        "inactive fund tickers should be omitted"
    );

    harness.click_a11y(accesskit::Role::ListBoxOption, "FBTC");
    harness.pump_frame(16.6);
    assert_contains_text(harness.window(), "FBTC net outflow");
    assert_contains_text(harness.window(), "-$45.20M");
    assert_not_contains_text(harness.window(), "Total net assets");
    assert_no_visible_text_overlap(harness.window());
    let img_btc_fbtc = harness.readback();
    assert_region_changed(&img_btc_all_30, &img_btc_fbtc, pane_rect, 0.004);

    harness.hover(hover_x, hover_y);
    harness.pump_frame(16.6);
    assert_not_contains_text(harness.window(), "Total net assets");
    assert_no_visible_text_overlap(harness.window());
    harness
        .headless
        .inject_input(harness.win, InputKind::PointerLeave);
    harness.pump_frame(16.6);

    harness.click_a11y(accesskit::Role::ComboBox, "ETF fund: FBTC");
    harness.click_a11y(accesskit::Role::ListBoxOption, "All");
    harness.pump_frame(16.6);
    assert_contains_text(harness.window(), "Total net assets");

    let img_before_window = harness.readback();
    harness.click_a11y(accesskit::Role::ComboBox, "ETF time window: 30 days");
    harness.click_a11y(accesskit::Role::ListBoxOption, "All");
    harness.pump_frame(16.6);
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::ComboBox,
        "ETF time window: All",
    );
    assert_no_visible_text_overlap(harness.window());
    let img_after_window = harness.readback();
    assert_region_changed(&img_before_window, &img_after_window, pane_rect, 0.004);

    harness.click_a11y(accesskit::Role::Tab, "ETH");
    harness.pump_frame(16.6);
    assert_contains_text(harness.window(), "ETF net outflow");
    assert_contains_text(harness.window(), "-$60.50M");
    assert_contains_text(harness.window(), "$299.50M");
    assert_no_visible_text_overlap(harness.window());
    let img_eth = harness.readback();
    assert_region_changed(&img_after_window, &img_eth, pane_rect, 0.004);

    harness.click_a11y(accesskit::Role::Tab, "HYPE");
    harness.pump_frame(16.6);
    assert_contains_text(harness.window(), "+$12.50M");
    assert_contains_text(harness.window(), "$12.50M");
    assert_no_visible_text_overlap(harness.window());

    harness.click_a11y(accesskit::Role::Tab, "SOL");
    harness.pump_frame(16.6);
    assert_contains_text(harness.window(), "The ETF answer contained no trading days");
    assert_has_a11y_role(harness.window(), accesskit::Role::Tab, "BTC");
    assert_no_visible_text_overlap(harness.window());

    harness.click_a11y(accesskit::Role::Tab, "BTC");
    harness.pump_frame(16.6);
    assert_contains_text(harness.window(), "+$75.30M");

    harness.set_account(None);
    harness.pump_until(Duration::from_secs(2), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("You need to register or log in"))
    });
    assert_not_contains_text(harness.window(), "+$75.30M");
    assert!(harness.pump_until_idle(60).idle);
}

#[test]
fn empty_state_errors_entitlement_retry_and_manual_refresh() {
    let (mut harness, rig) = spawn_widget_harness(
        CryptocurrencyEtfConfig::default(),
        Ok(proto_types::CryptocurrencyEtf::default()),
        true,
    );

    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("The ETF answer contained no trading days"))
    });
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(60).idle);

    rig.set_etf(Ok(build_rich_wire_etf()));
    harness.click_a11y(accesskit::Role::Button, "Refresh ETF data now");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("+$75.30M"))
    });
    assert_no_visible_text_overlap(harness.window());

    rig.set_etf(Err(ErrorCode::UpstreamUnavailable));
    harness.click_a11y(accesskit::Role::Button, "Refresh ETF data now");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("The upstream service is unavailable"))
    });
    assert_contains_text(harness.window(), "+$75.30M");
    assert_has_a11y_role(harness.window(), accesskit::Role::Alert, "unavailable");
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Retry");
    assert_no_visible_text_overlap(harness.window());

    rig.set_etf(Err(ErrorCode::EntitlementRequired));
    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("The current account is not entitled to this feature"))
    });
    assert_not_contains_text(harness.window(), "+$75.30M");
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Retry");

    let mut bad_payload = proto_types::CryptocurrencyEtf::default();
    bad_payload.btc.insert(
        "2026-03-15".into(),
        proto_etf::Btc {
            ibit: "(abc)".into(),
            ..Default::default()
        },
    );
    rig.set_etf(Ok(bad_payload));
    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Invalid ETF number: (abc)"))
    });

    rig.set_etf(Ok(build_updated_wire_etf()));
    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("+$300.00M"))
    });
    assert_contains_text(harness.window(), "2026-03-16");
    assert_not_contains_text(harness.window(), "Invalid ETF number");
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(120).idle);
}

#[test]
fn theme_market_scheme_locale_warm_cache_resize_and_standard_ui_gates() {
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<CryptocurrencyEtfWidget>()
        .expect("register cryptocurrency_etf");

    let ws_a = WorkspaceId::generate();
    let ws_b = WorkspaceId::generate();
    let pane_a = PaneId::generate();
    let encoded_cfg =
        VersionedWidgetConfig::encode(&CryptocurrencyEtfConfig::default()).expect("encode config");

    let document = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_a.clone()),
        entries: vec![
            WorkspaceEntry {
                id: ws_a.clone(),
                name: SmolStr::new_static("ETF"),
                layout: WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: pane_a.clone(),
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new_static("kytrix.cryptocurrency_etf"),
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
                state_with_etf(Ok(build_rich_wire_etf())),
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
        h.visible_texts().iter().any(|t| t.contains("+$75.30M"))
    });

    let canvas =
        find_node_by_a11y(harness.window(), accesskit::Role::Canvas, "ETF chart").expect("canvas");
    let chart_rect = harness.rect_of(canvas.id);

    let img_intl = harness.readback();
    set_market_scheme(&mut harness, MarketColorScheme::Asia);
    let img_asia = harness.readback();
    assert_region_changed(&img_intl, &img_asia, chart_rect, 0.004);
    set_market_scheme(&mut harness, MarketColorScheme::International);

    let img_dark = harness.readback();
    harness.set_appearance(Appearance::Light);
    let img_light = harness.readback();
    assert_region_changed(&img_dark, &img_light, chart_rect, 0.25);
    assert_no_visible_text_overlap(harness.window());
    harness.set_appearance(Appearance::Dark);

    harness.set_language(LanguageCode::ZhCn);
    assert_contains_text(harness.window(), "加密货币 ETF");
    assert_contains_text(harness.window(), "日期");
    assert_contains_text(harness.window(), "总净资产");
    assert_contains_text(harness.window(), "30 天");
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Button,
        "立即刷新 ETF 数据",
    );
    let zh_hover_x = chart_rect.origin.x.value() + chart_rect.size.width.value() * 0.35;
    let zh_hover_y = chart_rect.origin.y.value() + chart_rect.size.height.value() * 0.45;
    harness.hover(zh_hover_x, zh_hover_y);
    harness.pump_frame(16.6);
    assert_no_visible_text_overlap(harness.window());
    harness
        .headless
        .inject_input(harness.win, InputKind::PointerLeave);
    harness.pump_frame(16.6);
    harness.set_language(LanguageCode::En);

    harness.click_a11y(accesskit::Role::Tab, "ETH");
    harness.pump_frame(16.6);
    assert_contains_text(harness.window(), "-$60.50M");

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
    assert_not_contains_text(harness.window(), "-$60.50M");

    rig.set_etf(Err(ErrorCode::UpstreamUnavailable));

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
    assert_contains_text(harness.window(), "-$60.50M");
    assert_contains_text(harness.window(), "$299.50M");

    harness.set_time_zone(time::UtcOffset::from_hms(8, 0, 0).expect("utc+8"));
    assert_no_visible_text_overlap(harness.window());
    harness.set_time_zone(time::UtcOffset::UTC);

    rig.set_etf(Ok(build_rich_wire_etf()));
    harness.run_standard_ui_gates();

    harness.resize(420.0, 340.0);
    harness.pump_frame(16.6);
    assert_no_visible_text_overlap(harness.window());
    assert_not_blank(&harness.readback());
    harness.resize(1280.0, 800.0);
    harness.pump_frame(16.6);
    assert_no_visible_text_overlap(harness.window());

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

#[test]
fn missing_connector_reports_unavailable_and_recovers_when_injected() {
    let mut harness = WidgetTestHarness::for_widget::<CryptocurrencyEtfWidget>(
        CryptocurrencyEtfConfig::default(),
        |_rt, _services, host| {
            host.account.set(Some(SmolStr::new_static("offline-user")));
        },
    );

    assert_contains_text(harness.window(), "The ETF data stream is unavailable");
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Retry");

    let server = FakeKytrixServer::spawn_on(
        harness.runtime.handle(),
        state_with_etf(Ok(build_rich_wire_etf())),
    );
    let (connector, _) =
        KytrixServiceConnector::spawn_for_test_server(harness.runtime.handle(), server.url.clone());
    harness.host.services.insert(Arc::new(connector));
    harness.click_a11y(accesskit::Role::Button, "Retry");

    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("+$75.30M"))
    });
    assert_contains_text(harness.window(), "2026-03-15");
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(120).idle);
    drop(server);
}
