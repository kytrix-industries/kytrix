use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use data_core::time::UnixMillis;
use i18n::locale::Locale;
use kytrix_model::{
    domains::PentagonPizzaIndex, error::KytrixError, memory::InMemoryKytrixHub,
    ports::KytrixDataSource,
};
use proptest::prelude::*;
use smol_str::SmolStr;
use time::UtcOffset;
use ui::{
    headless::HeadlessBackend,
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
            find_node_by_text,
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
use widget_pentagon_pizza_index::{
    config::PentagonPizzaIndexConfig,
    model::{
        DefconLevel, PentagonPizzaReading, PizzaDataError, format_countdown, format_timestamp,
        format_utc_offset, strip_paragraph_markup,
    },
    widget::PentagonPizzaIndexWidget,
};

const OBSERVED_AT_UTC_0600: i64 = 1_792_821_600_000;
const PUBLISHED_AT_UTC_0601: i64 = 1_792_821_660_000;
const OBSERVED_AT_UTC_0700: i64 = 1_792_825_200_000;
const PUBLISHED_AT_UTC_0701: i64 = 1_792_825_260_000;

fn model_pizza(level: u32, observed_at: i64, timestamp: i64) -> PentagonPizzaIndex {
    PentagonPizzaIndex {
        defcon_level: level,
        observed_at: UnixMillis::new(observed_at).expect("non-negative observed_at"),
        timestamp: UnixMillis::new(timestamp).expect("non-negative timestamp"),
    }
}

struct TestRig {
    hub: Arc<InMemoryKytrixHub>,
    user_id: SmolStr,
}

impl TestRig {
    fn set_pizza(&self, result: Result<PentagonPizzaIndex, KytrixError>) {
        self.hub.state.write().pizza = result;
    }
}

fn spawn_widget_harness(
    initial: Result<PentagonPizzaIndex, KytrixError>,
    signed_in: bool,
) -> (WidgetHarness, TestRig) {
    let rig_slot: Arc<Mutex<Option<TestRig>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let harness = WidgetHarness::for_widget::<PentagonPizzaIndexWidget>(
        i18n_locales::catalog::embedded(),
        PentagonPizzaIndexConfig,
        move |_rt, services, host| {
            let hub = Arc::new(InMemoryKytrixHub::new());
            hub.state.write().pizza = initial;
            let user_id = SmolStr::new_static("test-user");
            services.insert::<dyn KytrixDataSource>(Arc::clone(&hub) as Arc<dyn KytrixDataSource>);
            if signed_in {
                host.account.set(Some(user_id.clone()));
            }
            *rig_init.lock().expect("rig slot") = Some(TestRig { hub, user_id });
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
fn model_validation_config_roundtrip_and_formatting() {
    assert_eq!(
        PentagonPizzaIndexWidget::DESCRIPTOR.id.as_str(),
        "kytrix.pentagon_pizza_index"
    );
    assert_eq!(
        PentagonPizzaIndexWidget::DESCRIPTOR.display_name_key,
        "widget.names.pentagon_pizza_index"
    );
    assert_eq!(
        PentagonPizzaIndexWidget::DESCRIPTOR.description_key,
        Some("widget.descriptions.pentagon_pizza_index")
    );
    assert_eq!(
        PentagonPizzaIndexWidget::DESCRIPTOR.category,
        WidgetCategory::Intelligence
    );
    assert_eq!(
        PentagonPizzaIndexWidget::DESCRIPTOR.instrument_role,
        InstrumentRole::None
    );

    let encoded = VersionedWidgetConfig::encode(&PentagonPizzaIndexConfig).expect("encode config");
    assert_eq!(
        encoded.schema_version,
        PentagonPizzaIndexConfig::SCHEMA_VERSION
    );
    assert_eq!(
        encoded.decode::<PentagonPizzaIndexConfig>(),
        Some(PentagonPizzaIndexConfig)
    );
    let malformed = serde_json::from_str::<VersionedWidgetConfig>(
        r#"{"schema_version":1,"payload":"invalid"}"#,
    )
    .expect("envelope parse");
    assert_eq!(malformed.decode::<PentagonPizzaIndexConfig>(), None);
    assert_eq!(
        decode_or_default::<PentagonPizzaIndexConfig>(Some(malformed)),
        PentagonPizzaIndexConfig
    );
    assert_eq!(
        PentagonPizzaIndexConfig::SCHEMA_VERSION,
        WidgetConfigSchemaVersion::V1
    );

    assert!(DefconLevel::FadeOut < DefconLevel::DoubleTake);
    assert!(DefconLevel::DoubleTake < DefconLevel::RoundHouse);
    assert!(DefconLevel::RoundHouse < DefconLevel::FastPace);
    assert!(DefconLevel::FastPace < DefconLevel::ExerciseTerm);

    for num in 1..=5_u8 {
        let level = DefconLevel::from_number(num).expect("valid defcon rung");
        assert_eq!(level.number(), num);
        let reading = PentagonPizzaReading::from_model(model_pizza(
            u32::from(num),
            OBSERVED_AT_UTC_0600,
            PUBLISHED_AT_UTC_0601,
        ))
        .expect("valid model reading");
        assert_eq!(reading.level, level);
        assert_eq!(reading.observed_at, OBSERVED_AT_UTC_0600);
        assert_eq!(reading.published_at, PUBLISHED_AT_UTC_0601);
    }

    for invalid_level in [0_u32, 6, 7, 256, u32::MAX] {
        assert_eq!(
            PentagonPizzaReading::from_model(model_pizza(
                invalid_level,
                OBSERVED_AT_UTC_0600,
                PUBLISHED_AT_UTC_0601,
            )),
            Err(PizzaDataError::UnknownLevel {
                level: invalid_level
            })
        );
    }

    assert!(UnixMillis::new(-1).is_none());
    assert!(UnixMillis::new(i64::MIN).is_none());
    assert_eq!(
        PentagonPizzaReading::from_model(model_pizza(3, 0, PUBLISHED_AT_UTC_0601)),
        Err(PizzaDataError::MissingObservation)
    );

    assert_eq!(format_countdown(600), "10m");
    assert_eq!(format_countdown(541), "10m");
    assert_eq!(format_countdown(540), "9m");
    assert_eq!(format_countdown(61), "2m");
    assert_eq!(format_countdown(60), "60s");
    assert_eq!(format_countdown(5), "5s");
    assert_eq!(format_countdown(0), "0s");

    assert_eq!(
        format_timestamp(OBSERVED_AT_UTC_0600, UtcOffset::UTC),
        "2026-10-24 06:00"
    );
    assert_eq!(
        format_timestamp(
            OBSERVED_AT_UTC_0600,
            UtcOffset::from_hms(8, 0, 0).expect("utc+8")
        ),
        "2026-10-24 14:00"
    );
    assert_eq!(
        format_timestamp(
            OBSERVED_AT_UTC_0600,
            UtcOffset::from_hms(-5, 0, 0).expect("utc-5")
        ),
        "2026-10-24 01:00"
    );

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

proptest! {
    #[test]
    fn prop_model_reading_and_formatting_boundaries(
        level in 0_u32..=20,
        observed_at in 0_i64..=4_000_000_000_000_i64,
        published_at in 0_i64..=4_000_000_000_000_i64,
        secs in 0_u64..=86_400_u64,
        offset_hours in -12_i8..=14_i8,
    ) {
        let model = model_pizza(level, observed_at, published_at);
        let parsed = PentagonPizzaReading::from_model(model);
        if observed_at == 0 {
            prop_assert_eq!(parsed, Err(PizzaDataError::MissingObservation));
        } else if (1..=5).contains(&level) {
            let reading = parsed.expect("valid reading");
            prop_assert_eq!(u32::from(reading.level.number()), level);
            prop_assert_eq!(reading.observed_at, observed_at);
            prop_assert_eq!(reading.published_at, published_at);
        } else {
            prop_assert_eq!(parsed, Err(PizzaDataError::UnknownLevel { level }));
        }

        let countdown = format_countdown(secs);
        prop_assert!(countdown.ends_with('s') || countdown.ends_with('m'));

        let offset = UtcOffset::from_hms(offset_hours, 0, 0).expect("valid offset");
        let offset_label = format_utc_offset(offset);
        if offset_hours == 0 {
            prop_assert_eq!(offset_label.as_str(), "UTC");
        } else {
            prop_assert!(offset_label.starts_with("UTC+") || offset_label.starts_with("UTC-"));
        }
        let ts_str = format_timestamp(observed_at, offset);
        prop_assert_eq!(ts_str.len(), 16);
    }
}

#[test]
fn signed_out_sign_in_live_levels_manual_refresh_and_pixel_change() {
    let (mut harness, rig) = spawn_widget_harness(
        Ok(model_pizza(5, OBSERVED_AT_UTC_0600, PUBLISHED_AT_UTC_0601)),
        false,
    );

    assert_contains_text(
        harness.window(),
        "You need to register or log in to use this feature.",
    );
    assert_not_contains_text(harness.window(), "<p");
    assert_not_contains_text(harness.window(), "DEFCON");
    assert_no_visible_text_overlap(harness.window());
    let idle_signed_out = harness.pump_until_idle(60);
    assert!(idle_signed_out.idle);

    harness.set_account(Some(rig.user_id.as_str()));

    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("DEFCON 5"))
    });

    assert_contains_text(harness.window(), "Level 5");
    assert_contains_text(harness.window(), "Lowest state of readiness");
    assert_contains_text(harness.window(), "FADE OUT");
    assert_contains_text(harness.window(), "Observed at 2026-10-24 06:00");
    assert_contains_text(harness.window(), "Time · 2026-10-24 06:01");
    assert_contains_text(harness.window(), "UTC");

    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Region,
        "Pentagon Pizza Index",
    );
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::ProgressIndicator,
        "DEFCON",
    );
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Button,
        "Read the index now",
    );
    assert_contains_text(harness.window(), "10m");
    assert_has_a11y_role(harness.window(), accesskit::Role::Status, "Next refresh");

    let pane_container = harness
        .manager
        .stage()
        .pane_container(&harness.primary_pane)
        .expect("pane container");
    assert_non_zero_area(harness.window(), pane_container);
    let title_node =
        find_node_by_text(harness.window(), "Lowest state of readiness").expect("title text node");
    assert_contained_within(harness.window(), title_node.id, pane_container, 2.0);
    assert_no_visible_text_overlap(harness.window());

    let idle_defcon5 = harness.pump_until_idle(120);
    assert!(idle_defcon5.idle);

    let pane_rect = harness.rect_of(pane_container);
    let img_defcon5 = harness.readback();
    assert_not_blank(&img_defcon5);
    assert_region_non_uniform(&img_defcon5, pane_rect);

    rig.set_pizza(Ok(model_pizza(
        2,
        OBSERVED_AT_UTC_0700,
        PUBLISHED_AT_UTC_0701,
    )));
    harness.click_a11y(accesskit::Role::Button, "Read the index now");

    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("DEFCON 2"))
    });

    assert_contains_text(harness.window(), "Level 2");
    assert_contains_text(harness.window(), "Next step to maximum readiness");
    assert_contains_text(harness.window(), "FAST PACE");
    assert_contains_text(harness.window(), "Observed at 2026-10-24 07:00");
    assert_contains_text(harness.window(), "Time · 2026-10-24 07:01");
    assert_not_contains_text(harness.window(), "Lowest state of readiness");
    assert_no_visible_text_overlap(harness.window());

    let idle_defcon2 = harness.pump_until_idle(120);
    assert!(idle_defcon2.idle);

    let img_defcon2 = harness.readback();
    assert_region_changed(&img_defcon5, &img_defcon2, pane_rect, 0.005);

    harness.set_reduce_motion(true);
    rig.set_pizza(Ok(model_pizza(
        1,
        OBSERVED_AT_UTC_0700,
        PUBLISHED_AT_UTC_0701,
    )));
    harness.click_a11y(accesskit::Role::Button, "Read the index now");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("DEFCON 1"))
    });
    assert_contains_text(harness.window(), "Maximum readiness");
    assert_contains_text(harness.window(), "EXERCISE TERM");
    let idle_reduced = harness.pump_until_idle(10);
    assert!(idle_reduced.idle);

    harness.set_account(None);
    harness.pump_until(Duration::from_secs(2), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("You need to register or log in"))
    });
    assert_not_contains_text(harness.window(), "DEFCON 1");
    let idle_logged_out = harness.pump_until_idle(60);
    assert!(idle_logged_out.idle);
}

#[test]
fn validation_errors_rpc_error_entitlement_and_retry_recovery() {
    let (mut harness, rig) = spawn_widget_harness(
        Ok(model_pizza(0, OBSERVED_AT_UTC_0600, PUBLISHED_AT_UTC_0601)),
        true,
    );

    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("level this version cannot read (0)"))
    });
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Retry");
    assert_no_visible_text_overlap(harness.window());

    rig.set_pizza(Ok(model_pizza(
        6,
        OBSERVED_AT_UTC_0600,
        PUBLISHED_AT_UTC_0601,
    )));
    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("level this version cannot read (6)"))
    });

    rig.set_pizza(Ok(model_pizza(3, 0, PUBLISHED_AT_UTC_0601)));
    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("has not observed a point yet"))
    });

    rig.set_pizza(Err(KytrixError::UpstreamUnavailable));
    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("The upstream service is unavailable"))
    });

    rig.set_pizza(Err(KytrixError::EntitlementRequired));
    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("The current account is not entitled to this feature"))
    });

    rig.set_pizza(Ok(model_pizza(
        4,
        OBSERVED_AT_UTC_0600,
        PUBLISHED_AT_UTC_0601,
    )));
    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("DEFCON 4"))
    });
    assert_contains_text(harness.window(), "Increased intelligence watch");
    assert_not_contains_text(harness.window(), "not entitled");
    assert_no_visible_text_overlap(harness.window());

    rig.set_pizza(Ok(model_pizza(
        9,
        OBSERVED_AT_UTC_0700,
        PUBLISHED_AT_UTC_0701,
    )));
    harness.click_a11y(accesskit::Role::Button, "Read the index now");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("level this version cannot read (9)"))
    });
    assert_contains_text(harness.window(), "DEFCON 4");
    assert_contains_text(harness.window(), "Increased intelligence watch");
    assert_has_a11y_role(harness.window(), accesskit::Role::Alert, "cannot read (9)");
    assert_no_visible_text_overlap(harness.window());

    rig.set_pizza(Ok(model_pizza(
        3,
        OBSERVED_AT_UTC_0700,
        PUBLISHED_AT_UTC_0701,
    )));
    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("DEFCON 3"))
    });
    assert_not_contains_text(harness.window(), "cannot read (9)");

    rig.set_pizza(Err(KytrixError::EntitlementRequired));
    harness.click_a11y(accesskit::Role::Button, "Read the index now");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("The current account is not entitled to this feature"))
    });
    assert_not_contains_text(harness.window(), "DEFCON 3");

    let idle = harness.pump_until_idle(120);
    assert!(idle.idle);
}

#[test]
fn timezone_locale_warm_cache_and_standard_ui_gates() {
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<PentagonPizzaIndexWidget>()
        .expect("register pentagon_pizza_index");

    let ws_a = WorkspaceId::generate();
    let ws_b = WorkspaceId::generate();
    let pane_a = PaneId::generate();
    let encoded_cfg =
        VersionedWidgetConfig::encode(&PentagonPizzaIndexConfig).expect("encode config");

    let document = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_a.clone()),
        entries: vec![
            WorkspaceEntry {
                id: ws_a.clone(),
                name: SmolStr::new_static("Monitor"),
                layout: WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: pane_a.clone(),
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new_static("kytrix.pentagon_pizza_index"),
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
            let hub = Arc::new(InMemoryKytrixHub::new());
            hub.state.write().pizza =
                Ok(model_pizza(3, OBSERVED_AT_UTC_0600, PUBLISHED_AT_UTC_0601));
            let user_id = SmolStr::new_static("test-user");
            services.insert::<dyn KytrixDataSource>(Arc::clone(&hub) as Arc<dyn KytrixDataSource>);
            host.account.set(Some(user_id.clone()));
            *rig_init.lock().expect("rig slot") = Some(TestRig { hub, user_id });
        },
    );
    let rig = rig_slot
        .lock()
        .expect("rig slot")
        .take()
        .expect("rig initialized");

    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("DEFCON 3"))
    });
    assert_contains_text(harness.window(), "Observed at 2026-10-24 06:00");
    assert_contains_text(harness.window(), "Time · 2026-10-24 06:01");
    assert_contains_text(harness.window(), "UTC");

    harness.set_time_zone(UtcOffset::from_hms(8, 0, 0).expect("utc+8"));
    assert_contains_text(harness.window(), "Observed at 2026-10-24 14:00");
    assert_contains_text(harness.window(), "Time · 2026-10-24 14:01");
    assert_contains_text(harness.window(), "UTC+08:00");
    assert_not_contains_text(harness.window(), "2026-10-24 06:00");

    harness.set_time_zone(UtcOffset::from_hms(-5, 0, 0).expect("utc-5"));
    assert_contains_text(harness.window(), "Observed at 2026-10-24 01:00");
    assert_contains_text(harness.window(), "UTC-05:00");
    harness.set_time_zone(UtcOffset::UTC);
    assert_contains_text(harness.window(), "Observed at 2026-10-24 06:00");

    harness.set_language(Locale::ZhCn);
    assert_contains_text(harness.window(), "等级 3");
    assert_contains_text(harness.window(), "战备等级提升");
    assert_contains_text(harness.window(), "观测于 2026-10-24 06:00");
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Button,
        "立即重新读取指数",
    );
    assert_no_visible_text_overlap(harness.window());

    harness.resize(420.0, 340.0);
    assert_no_visible_text_overlap(harness.window());
    assert_not_blank(&harness.readback());
    harness.resize(1280.0, 800.0);

    harness.set_language(Locale::En);
    assert_contains_text(harness.window(), "Level 3");
    assert_contains_text(harness.window(), "Increase in force readiness");
    assert_contains_text(harness.window(), "Observed at 2026-10-24 06:00");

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
    assert_not_contains_text(harness.window(), "DEFCON 3");

    rig.set_pizza(Err(KytrixError::UpstreamUnavailable));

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
    assert_contains_text(harness.window(), "DEFCON 3");
    assert_contains_text(harness.window(), "Increase in force readiness");
    assert_contains_text(harness.window(), "Observed at 2026-10-24 06:00");

    rig.set_pizza(Ok(model_pizza(
        3,
        OBSERVED_AT_UTC_0600,
        PUBLISHED_AT_UTC_0601,
    )));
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
    let mut harness = WidgetHarness::for_widget::<PentagonPizzaIndexWidget>(
        i18n_locales::catalog::embedded(),
        PentagonPizzaIndexConfig,
        |_rt, _services, host| {
            host.account.set(Some(SmolStr::new_static("offline-user")));
        },
    );

    assert_contains_text(
        harness.window(),
        "The Pentagon Pizza Index is not connected",
    );
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Retry");

    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.state.write().pizza = Ok(model_pizza(4, OBSERVED_AT_UTC_0600, PUBLISHED_AT_UTC_0601));
    harness
        .host
        .services
        .insert::<dyn KytrixDataSource>(hub as Arc<dyn KytrixDataSource>);
    harness.click_a11y(accesskit::Role::Button, "Retry");

    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("DEFCON 4"))
    });
    assert_contains_text(harness.window(), "Increased intelligence watch");
    assert_no_visible_text_overlap(harness.window());
    let idle = harness.pump_until_idle(120);
    assert!(idle.idle);
}
