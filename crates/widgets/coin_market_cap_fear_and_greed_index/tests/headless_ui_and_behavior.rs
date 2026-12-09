use std::{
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
use coin_market_cap_fear_and_greed_index::{
    CoinMarketCapFearAndGreedIndexConfig, CoinMarketCapFearAndGreedIndexWidget,
    FearAndGreedDataError, FearAndGreedSnapshot, MISSING_VALUE, SentimentLevel,
    model::{
        format_observed_timestamp, format_point_date, format_utc_offset, strip_paragraph_markup,
        validate_score,
    },
    ui::band_colors,
};
use i18n::language::codes::LanguageCode;
use kytrix_proto::types::v1 as proto_types;
use kytrix_service_provider::service::{
    connector::KytrixServiceConnector,
    engine::ErrorCode,
    fake_server::{FakeKytrixServer, FakeServiceState},
};
use smol_str::SmolStr;
use time::UtcOffset;
use ui_core::{
    event::Modifiers,
    headless::HeadlessBackend,
    math::{LogicalSize, px},
};
use ui_kit::theme::Theme;
use widget::{
    prelude::*,
    test_support::{
        WidgetTestHarness, assert_contained_within, assert_contains_text, assert_has_a11y_role,
        assert_no_visible_text_overlap, assert_non_zero_area, assert_not_blank,
        assert_not_contains_text, assert_region_changed, assert_region_non_uniform,
        find_node_by_a11y, find_node_by_text,
    },
};

const COLLECTED_AT_UTC_0600: i64 = 1_792_821_600_000;
const COLLECTED_AT_UTC_0700: i64 = 1_792_825_200_000;

fn wire_point(date: &str, score: u32) -> proto_types::CoinMarketCapFearAndGreedIndexPoint {
    proto_types::CoinMarketCapFearAndGreedIndexPoint {
        date: date.to_owned(),
        score,
    }
}

fn wire_fear_snapshot() -> proto_types::CoinMarketCapFearAndGreedIndex {
    proto_types::CoinMarketCapFearAndGreedIndex {
        current: 22,
        yesterday: Some(wire_point("2026-10-23", 18)),
        last_week: Some(wire_point("2026-10-17", 45)),
        last_month: Some(wire_point("2026-09-24", 63)),
        last_year: Some(wire_point("2025-10-24", 84)),
        yearly_high: Some(wire_point("2025-11-20T22:00:00Z", 91)),
        yearly_low: Some(wire_point("2026-04-15", 11)),
        timestamp: COLLECTED_AT_UTC_0600,
    }
}

fn wire_greed_snapshot() -> proto_types::CoinMarketCapFearAndGreedIndex {
    proto_types::CoinMarketCapFearAndGreedIndex {
        current: 78,
        yesterday: Some(wire_point("2026-10-23", 68)),
        last_week: Some(wire_point("2026-10-17", 52)),
        last_month: Some(wire_point("2026-09-24", 35)),
        last_year: Some(wire_point("2025-10-24", 15)),
        yearly_high: Some(wire_point("2025-11-20T22:00:00Z", 93)),
        yearly_low: Some(wire_point("2026-04-15", 12)),
        timestamp: COLLECTED_AT_UTC_0700,
    }
}

fn state_with_index(
    result: Result<proto_types::CoinMarketCapFearAndGreedIndex, ErrorCode>,
) -> FakeServiceState {
    FakeServiceState {
        fear_and_greed: result,
        ..FakeServiceState::default()
    }
}

struct TestRig {
    server: Arc<FakeKytrixServer>,
    user_id: SmolStr,
}

impl TestRig {
    fn set_index(&self, result: Result<proto_types::CoinMarketCapFearAndGreedIndex, ErrorCode>) {
        self.server
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .fear_and_greed = result;
    }
}

fn spawn_widget_harness(
    initial: Result<proto_types::CoinMarketCapFearAndGreedIndex, ErrorCode>,
    signed_in: bool,
) -> (WidgetTestHarness, TestRig) {
    let rig_slot: Arc<Mutex<Option<TestRig>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let harness = WidgetTestHarness::for_widget::<CoinMarketCapFearAndGreedIndexWidget>(
        CoinMarketCapFearAndGreedIndexConfig,
        move |rt, services, host| {
            let server = Arc::new(FakeKytrixServer::spawn_on(rt, state_with_index(initial)));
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
fn model_validation_config_roundtrip_bands_and_formatting() {
    assert_eq!(
        CoinMarketCapFearAndGreedIndexWidget::DESCRIPTOR.id.as_str(),
        "kytrix.coin_market_cap_fear_and_greed_index"
    );
    assert_eq!(
        CoinMarketCapFearAndGreedIndexWidget::DESCRIPTOR.display_name_key,
        "widget.names.coin_market_cap_fear_and_greed_index"
    );
    assert_eq!(
        CoinMarketCapFearAndGreedIndexWidget::DESCRIPTOR.description_key,
        Some("widget.descriptions.coin_market_cap_fear_and_greed_index")
    );
    assert_eq!(
        CoinMarketCapFearAndGreedIndexWidget::DESCRIPTOR.category,
        WidgetCategory::Market
    );
    assert_eq!(
        CoinMarketCapFearAndGreedIndexWidget::DESCRIPTOR.instrument_role,
        InstrumentRole::None
    );

    let encoded = VersionedWidgetConfig::encode(&CoinMarketCapFearAndGreedIndexConfig)
        .expect("encode config");
    assert_eq!(
        encoded.schema_version(),
        CoinMarketCapFearAndGreedIndexConfig::SCHEMA_VERSION
    );
    assert_eq!(
        encoded.decode::<CoinMarketCapFearAndGreedIndexConfig>(),
        CoinMarketCapFearAndGreedIndexConfig
    );
    let malformed = serde_json::from_str::<VersionedWidgetConfig>(
        r#"{"schema_version":1,"payload":"invalid"}"#,
    )
    .expect("envelope parse");
    assert_eq!(
        malformed.decode::<CoinMarketCapFearAndGreedIndexConfig>(),
        CoinMarketCapFearAndGreedIndexConfig
    );
    assert_eq!(
        CoinMarketCapFearAndGreedIndexConfig::SCHEMA_VERSION,
        WidgetConfigSchemaVersion::V1
    );

    let boundaries = [
        (0_u8, SentimentLevel::ExtremeFear),
        (19, SentimentLevel::ExtremeFear),
        (20, SentimentLevel::Fear),
        (39, SentimentLevel::Fear),
        (40, SentimentLevel::Neutral),
        (59, SentimentLevel::Neutral),
        (60, SentimentLevel::Greed),
        (79, SentimentLevel::Greed),
        (80, SentimentLevel::ExtremeGreed),
        (100, SentimentLevel::ExtremeGreed),
    ];
    for (score, expected) in boundaries {
        assert_eq!(SentimentLevel::from_score(score), expected);
        assert_eq!(validate_score(u32::from(score)), Ok(score));
    }

    for invalid in [101_u32, 255, 1_000, (-1_i32) as u32] {
        assert_eq!(
            validate_score(invalid),
            Err(FearAndGreedDataError::ScoreOutOfRange { value: invalid })
        );
    }

    let empty =
        FearAndGreedSnapshot::from_wire(proto_types::CoinMarketCapFearAndGreedIndex::default())
            .expect("empty response parses");
    assert!(empty.is_empty());

    let parsed = FearAndGreedSnapshot::from_wire(wire_fear_snapshot()).expect("valid snapshot");
    assert!(!parsed.is_empty());
    assert_eq!(parsed.current, 22);
    assert_eq!(parsed.current_level(), SentimentLevel::Fear);

    let mut bad_point = wire_fear_snapshot();
    bad_point.yesterday = Some(wire_point("2026-10-23", 150));
    assert_eq!(
        FearAndGreedSnapshot::from_wire(bad_point),
        Err(FearAndGreedDataError::ScoreOutOfRange { value: 150 })
    );

    for theme in [Theme::dark(), Theme::light()] {
        let colors = band_colors(&theme);
        for i in 0..colors.len() {
            for j in (i + 1)..colors.len() {
                assert_ne!(colors[i], colors[j]);
            }
        }
    }

    assert_eq!(
        format_observed_timestamp(COLLECTED_AT_UTC_0600, UtcOffset::UTC),
        "2026-10-24 06:00"
    );
    assert_eq!(
        format_observed_timestamp(
            COLLECTED_AT_UTC_0600,
            UtcOffset::from_hms(8, 0, 0).expect("utc+8")
        ),
        "2026-10-24 14:00"
    );
    assert_eq!(
        format_observed_timestamp(
            COLLECTED_AT_UTC_0600,
            UtcOffset::from_hms(-5, 0, 0).expect("utc-5")
        ),
        "2026-10-24 01:00"
    );

    assert_eq!(
        format_point_date("2025-11-20T22:00:00Z", UtcOffset::UTC),
        "2025-11-20"
    );
    assert_eq!(
        format_point_date(
            "2025-11-20T22:00:00Z",
            UtcOffset::from_hms(8, 0, 0).expect("utc+8")
        ),
        "2025-11-21"
    );
    assert_eq!(
        format_point_date("2026-04-15", UtcOffset::UTC),
        "2026-04-15"
    );
    assert_eq!(format_point_date("", UtcOffset::UTC), MISSING_VALUE);

    assert_eq!(format_utc_offset(UtcOffset::UTC), "UTC");
    assert_eq!(
        format_utc_offset(UtcOffset::from_hms(8, 0, 0).expect("utc+8")),
        "UTC+08:00"
    );
    assert_eq!(
        format_utc_offset(UtcOffset::from_hms(-5, 0, 0).expect("utc-5")),
        "UTC-05:00"
    );
    assert_eq!(
        strip_paragraph_markup("<p align=\"center\">Sign in required.</p>"),
        "Sign in required."
    );
}

#[test]
fn signed_out_sign_in_live_gauge_manual_refresh_info_toggles_and_pixel_change() {
    let (mut harness, rig) = spawn_widget_harness(Ok(wire_fear_snapshot()), false);

    assert_contains_text(
        harness.window(),
        "You need to register or log in to use this feature.",
    );
    assert_not_contains_text(harness.window(), "<p");
    assert_not_contains_text(harness.window(), "Historical Values");
    assert_no_visible_text_overlap(harness.window());
    let idle_signed_out = harness.pump_until_idle(60);
    assert!(idle_signed_out.idle);

    harness.set_account(Some(rig.user_id.as_str()));

    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t == "22")
    });

    assert_contains_text(harness.window(), "22");
    assert_contains_text(harness.window(), "Fear");
    assert_contains_text(harness.window(), "22/100 · 20–39");
    assert_contains_text(harness.window(), "Historical Values");
    assert_contains_text(harness.window(), "Yesterday");
    assert_contains_text(harness.window(), "Last Week");
    assert_contains_text(harness.window(), "Last Month");
    assert_contains_text(harness.window(), "Last Year");
    assert_contains_text(harness.window(), "Yearly High and Low");
    assert_contains_text(harness.window(), "Yearly High (2025-11-20)");
    assert_contains_text(harness.window(), "Yearly Low (2026-04-15)");
    assert_contains_text(harness.window(), "91");
    assert_contains_text(harness.window(), "11");
    assert_contains_text(harness.window(), "Time · 2026-10-24 06:00");
    assert_contains_text(harness.window(), "UTC");

    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Region,
        "CoinMarketCap Fear & Greed",
    );
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Meter,
        "CoinMarketCap Fear & Greed",
    );
    assert_has_a11y_role(harness.window(), accesskit::Role::Status, "Fear");
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Refresh");
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Button,
        "Historical Values",
    );
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Button,
        "Yearly High and Low",
    );
    assert_has_a11y_role(harness.window(), accesskit::Role::ScrollView, "scroll area");

    let pane_container = harness
        .manager
        .stage()
        .pane_container(&harness.primary_pane)
        .expect("pane container");
    assert_non_zero_area(harness.window(), pane_container);

    let gauge_node = find_node_by_a11y(
        harness.window(),
        accesskit::Role::Meter,
        "CoinMarketCap Fear & Greed",
    )
    .expect("gauge meter node");
    assert_non_zero_area(harness.window(), gauge_node.id);
    assert_contained_within(harness.window(), gauge_node.id, pane_container, 2.0);
    let yearly_row =
        find_node_by_text(harness.window(), "Yearly Low (2026-04-15)").expect("yearly low text");
    assert_contained_within(harness.window(), yearly_row.id, pane_container, 2.0);
    assert_no_visible_text_overlap(harness.window());

    let idle_fear = harness.pump_until_idle(120);
    assert!(idle_fear.idle);

    let gauge_rect = harness.rect_of(gauge_node.id);
    let pane_rect = harness.rect_of(pane_container);
    let img_fear = harness.readback();
    assert_not_blank(&img_fear);
    assert_region_non_uniform(&img_fear, gauge_rect);
    assert_region_non_uniform(&img_fear, pane_rect);

    rig.set_index(Ok(wire_greed_snapshot()));
    harness.click_a11y(accesskit::Role::Button, "Refresh");

    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t == "78")
    });

    assert_contains_text(harness.window(), "78");
    assert_contains_text(harness.window(), "Greed");
    assert_contains_text(harness.window(), "78/100 · 60–79");
    assert_contains_text(harness.window(), "93");
    assert_contains_text(harness.window(), "Time · 2026-10-24 07:00");
    assert_not_contains_text(harness.window(), "22/100");
    assert_no_visible_text_overlap(harness.window());

    let idle_greed = harness.pump_until_idle(120);
    assert!(idle_greed.idle);

    let gauge_after = find_node_by_a11y(
        harness.window(),
        accesskit::Role::Meter,
        "CoinMarketCap Fear & Greed",
    )
    .expect("gauge meter node after refresh");
    let gauge_rect_after = harness.rect_of(gauge_after.id);
    let img_greed = harness.readback();
    assert_region_changed(&img_fear, &img_greed, gauge_rect_after, 0.01);
    assert_region_changed(&img_fear, &img_greed, pane_rect, 0.005);

    harness.click_a11y(accesskit::Role::Button, "Historical Values");
    harness.pump_frame(16.6);
    assert_contains_text(
        harness.window(),
        "Each row is the reading the index service took on its own calendar day",
    );
    assert_no_visible_text_overlap(harness.window());

    harness.click_a11y(accesskit::Role::Button, "Historical Values");
    harness.pump_frame(16.6);
    assert_not_contains_text(
        harness.window(),
        "Each row is the reading the index service took on its own calendar day",
    );

    harness.click_a11y(accesskit::Role::Button, "Yearly High and Low");
    harness.pump_frame(16.6);
    assert_contains_text(harness.window(), "past 365 calendar days");
    assert_no_visible_text_overlap(harness.window());
    harness.click_a11y(accesskit::Role::Button, "Yearly High and Low");
    harness.pump_frame(16.6);

    harness.set_reduce_motion(true);
    let mut extreme_greed = wire_greed_snapshot();
    extreme_greed.current = 92;
    rig.set_index(Ok(extreme_greed));
    harness.click_a11y(accesskit::Role::Button, "Refresh");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t == "92")
    });
    assert_contains_text(harness.window(), "Extreme Greed");
    assert_contains_text(harness.window(), "92/100 · 80–100");
    let idle_reduced = harness.pump_until_idle(10);
    assert!(idle_reduced.idle);

    harness.set_account(None);
    harness.pump_until(Duration::from_secs(2), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("You need to register or log in"))
    });
    assert_not_contains_text(harness.window(), "Historical Values");
    let idle_logged_out = harness.pump_until_idle(60);
    assert!(idle_logged_out.idle);
}

#[test]
fn empty_state_validation_errors_rpc_errors_missing_rows_and_retry_recovery() {
    let empty_wire = proto_types::CoinMarketCapFearAndGreedIndex {
        current: 50,
        timestamp: 0,
        ..proto_types::CoinMarketCapFearAndGreedIndex::default()
    };
    let (mut harness, rig) = spawn_widget_harness(Ok(empty_wire), true);

    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("No data"))
    });
    assert_has_a11y_role(harness.window(), accesskit::Role::Status, "No data");
    assert_no_visible_text_overlap(harness.window());

    harness.set_language(LanguageCode::ZhCn);
    assert_contains_text(harness.window(), "暂无数据");
    harness.set_language(LanguageCode::En);
    assert_contains_text(harness.window(), "No data");

    let invalid_over_100 = proto_types::CoinMarketCapFearAndGreedIndex {
        current: 101,
        timestamp: COLLECTED_AT_UTC_0600,
        ..proto_types::CoinMarketCapFearAndGreedIndex::default()
    };
    rig.set_index(Ok(invalid_over_100));
    harness.click_a11y(accesskit::Role::Button, "Refresh");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("invalid score: 101"))
    });
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Retry");
    assert_no_visible_text_overlap(harness.window());

    let invalid_negative_wrapped = proto_types::CoinMarketCapFearAndGreedIndex {
        current: (-1_i32) as u32,
        timestamp: COLLECTED_AT_UTC_0600,
        ..proto_types::CoinMarketCapFearAndGreedIndex::default()
    };
    rig.set_index(Ok(invalid_negative_wrapped));
    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("invalid score: 4294967295"))
    });

    rig.set_index(Err(ErrorCode::UpstreamUnavailable));
    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("The upstream service is unavailable"))
    });

    let current_only = proto_types::CoinMarketCapFearAndGreedIndex {
        current: 46,
        timestamp: COLLECTED_AT_UTC_0600,
        ..proto_types::CoinMarketCapFearAndGreedIndex::default()
    };
    rig.set_index(Ok(current_only));
    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t == "46")
    });
    assert_contains_text(harness.window(), "Neutral");
    assert_contains_text(harness.window(), MISSING_VALUE);
    assert_contains_text(harness.window(), "Yearly High (—)");
    assert_contains_text(harness.window(), "Yearly Low (—)");
    assert_no_visible_text_overlap(harness.window());

    let mut invalid_point = wire_fear_snapshot();
    invalid_point.last_week = Some(wire_point("2026-10-17", 180));
    rig.set_index(Ok(invalid_point));
    harness.click_a11y(accesskit::Role::Button, "Refresh");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("invalid score: 180"))
    });
    assert_contains_text(harness.window(), "46");
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Alert,
        "invalid score: 180",
    );
    assert_no_visible_text_overlap(harness.window());

    rig.set_index(Ok(wire_fear_snapshot()));
    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t == "22")
    });
    assert_not_contains_text(harness.window(), "invalid score: 180");

    rig.set_index(Err(ErrorCode::EntitlementRequired));
    harness.click_a11y(accesskit::Role::Button, "Refresh");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("The current account is not entitled to this feature"))
    });
    assert_not_contains_text(harness.window(), "Historical Values");

    let idle = harness.pump_until_idle(120);
    assert!(idle.idle);
}

#[test]
fn timezone_locale_warm_cache_resize_and_standard_ui_gates() {
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<CoinMarketCapFearAndGreedIndexWidget>()
        .expect("register coin_market_cap_fear_and_greed_index");

    let ws_a = WorkspaceId::generate();
    let ws_b = WorkspaceId::generate();
    let pane_a = PaneId::generate();
    let encoded_cfg = VersionedWidgetConfig::encode(&CoinMarketCapFearAndGreedIndexConfig)
        .expect("encode config");

    let document = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_a.clone()),
        entries: vec![
            WorkspaceEntry {
                id: ws_a.clone(),
                name: SmolStr::new_static("Sentiment"),
                layout: WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: pane_a.clone(),
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new_static(
                                "kytrix.coin_market_cap_fear_and_greed_index",
                            ),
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
                state_with_index(Ok(wire_fear_snapshot())),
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
        h.visible_texts().iter().any(|t| t == "22")
    });
    assert_contains_text(harness.window(), "Yearly High (2025-11-20)");
    assert_contains_text(harness.window(), "Time · 2026-10-24 06:00");
    assert_contains_text(harness.window(), "UTC");

    harness.set_time_zone(UtcOffset::from_hms(8, 0, 0).expect("utc+8"));
    assert_contains_text(harness.window(), "Yearly High (2025-11-21)");
    assert_contains_text(harness.window(), "Time · 2026-10-24 14:00");
    assert_contains_text(harness.window(), "UTC+08:00");
    assert_not_contains_text(harness.window(), "2026-10-24 06:00");

    harness.set_time_zone(UtcOffset::from_hms(-5, 0, 0).expect("utc-5"));
    assert_contains_text(harness.window(), "Yearly High (2025-11-20)");
    assert_contains_text(harness.window(), "Time · 2026-10-24 01:00");
    assert_contains_text(harness.window(), "UTC-05:00");

    harness.set_time_zone(UtcOffset::UTC);
    assert_contains_text(harness.window(), "Time · 2026-10-24 06:00");

    harness.set_language(LanguageCode::ZhCn);
    assert_contains_text(harness.window(), "恐惧");
    assert_contains_text(harness.window(), "历史数据");
    assert_contains_text(harness.window(), "昨天");
    assert_contains_text(harness.window(), "上周");
    assert_contains_text(harness.window(), "上月");
    assert_contains_text(harness.window(), "去年");
    assert_contains_text(harness.window(), "年度最高与最低值");
    assert_contains_text(harness.window(), "年度最高值（2025-11-20）");
    assert_contains_text(harness.window(), "年度最低值（2026-04-15）");
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "刷新");
    assert_no_visible_text_overlap(harness.window());

    harness.resize(420.0, 340.0);
    harness.wheel_px(210.0, 200.0, 0.0, -80.0, Modifiers::empty());
    assert_no_visible_text_overlap(harness.window());
    assert_not_blank(&harness.readback());
    harness.resize(1280.0, 800.0);

    harness.set_language(LanguageCode::En);
    assert_contains_text(harness.window(), "Historical Values");
    assert_contains_text(harness.window(), "Yearly High (2025-11-20)");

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
    assert_not_contains_text(harness.window(), "Historical Values");

    rig.set_index(Err(ErrorCode::UpstreamUnavailable));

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
    assert_contains_text(harness.window(), "22");
    assert_contains_text(harness.window(), "Fear");
    assert_contains_text(harness.window(), "Yearly High (2025-11-20)");

    rig.set_index(Ok(wire_fear_snapshot()));
    harness.run_standard_ui_gates();

    harness.resize(420.0, 340.0);
    assert_no_visible_text_overlap(harness.window());
    harness.resize(1280.0, 800.0);

    let pane_node = harness
        .manager
        .stage()
        .pane_container(&pane_a)
        .expect("pane container");
    let pane_rect = harness.rect_of(pane_node);
    let img = harness.readback();
    assert_region_non_uniform(&img, pane_rect);

    let idle = harness.pump_until_idle(120);
    assert!(idle.idle);
}

#[test]
fn missing_connector_reports_unavailable_and_recovers_when_injected() {
    let mut harness = WidgetTestHarness::for_widget::<CoinMarketCapFearAndGreedIndexWidget>(
        CoinMarketCapFearAndGreedIndexConfig,
        |_rt, _services, host| {
            host.account.set(Some(SmolStr::new_static("offline-user")));
        },
    );

    assert_contains_text(
        harness.window(),
        "The fear and greed service did not accept the refresh request",
    );
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Retry");

    let server = FakeKytrixServer::spawn_on(
        harness.runtime.handle(),
        state_with_index(Ok(wire_greed_snapshot())),
    );
    let (connector, _) =
        KytrixServiceConnector::spawn_for_test_server(harness.runtime.handle(), server.url.clone());
    harness.host.services.insert(Arc::new(connector));
    harness.click_a11y(accesskit::Role::Button, "Retry");

    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t == "78")
    });
    assert_contains_text(harness.window(), "Greed");
    assert_no_visible_text_overlap(harness.window());
    let idle = harness.pump_until_idle(120);
    assert!(idle.idle);
    drop(server);
}
