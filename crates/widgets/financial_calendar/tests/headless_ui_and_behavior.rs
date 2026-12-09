use std::{
    rc::Rc,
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
use financial_calendar::{
    CalendarEvent, CalendarParseError, CalendarRow, CalendarSnapshot, CalendarTable,
    FinancialCalendarConfig, FinancialCalendarWidget, Importance, REFRESH_INTERVAL,
    model::{day_label_text, format_countdown, format_time, strip_paragraph_markup},
};
use i18n::{language::codes::LanguageCode, translate::Translate};
use kytrix_proto::types::v1 as proto_types;
use kytrix_service_provider::service::{
    connector::KytrixServiceConnector,
    engine::ErrorCode,
    fake_server::{FakeKytrixServer, FakeServiceState},
};
use smol_str::SmolStr;
use time::{Date, Month, UtcOffset};
use ui_core::{
    event::{KeyCode, Modifiers},
    headless::HeadlessBackend,
    math::{LogicalPx, LogicalSize, px},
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

fn proto_timed(
    ymd: (u32, u32, u32),
    hm: (u32, u32),
    country: &str,
    name: &str,
    importance: proto_types::FinancialCalendarEventImportance,
    reference: Option<&str>,
) -> proto_types::FinancialCalendarEvent {
    proto_types::FinancialCalendarEvent {
        year: ymd.0,
        month: ymd.1,
        day: ymd.2,
        seconds_of_day: Some(hm.0 * 3_600 + hm.1 * 60),
        country_code: country.to_owned(),
        name: name.to_owned(),
        importance: importance as i32,
        reference: reference.map(str::to_owned),
    }
}

fn proto_all_day(
    year: u32,
    month: u32,
    day: u32,
    country: &str,
    name: &str,
    importance: proto_types::FinancialCalendarEventImportance,
) -> proto_types::FinancialCalendarEvent {
    proto_types::FinancialCalendarEvent {
        year,
        month,
        day,
        seconds_of_day: None,
        country_code: country.to_owned(),
        name: name.to_owned(),
        importance: importance as i32,
        reference: None,
    }
}

fn wire_calendar(
    events: Vec<proto_types::FinancialCalendarEvent>,
) -> proto_types::FinancialCalendar {
    proto_types::FinancialCalendar {
        events,
        timestamp: 1_792_900_000_000,
    }
}

fn state_with_calendar(
    result: Result<proto_types::FinancialCalendar, ErrorCode>,
) -> FakeServiceState {
    FakeServiceState {
        financial_calendar: result,
        ..FakeServiceState::default()
    }
}

struct TestRig {
    server: Arc<FakeKytrixServer>,
    user_id: SmolStr,
}

impl TestRig {
    fn set_calendar(&self, result: Result<proto_types::FinancialCalendar, ErrorCode>) {
        self.server
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .financial_calendar = result;
    }
}

fn spawn_widget_harness(
    initial: Result<proto_types::FinancialCalendar, ErrorCode>,
    signed_in: bool,
) -> (WidgetTestHarness, TestRig) {
    let rig_slot: Arc<Mutex<Option<TestRig>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let harness = WidgetTestHarness::for_widget::<FinancialCalendarWidget>(
        FinancialCalendarConfig,
        move |rt, services, host| {
            let server = Arc::new(FakeKytrixServer::spawn_on(rt, state_with_calendar(initial)));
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

fn sample_diverse_events() -> Vec<proto_types::FinancialCalendarEvent> {
    vec![
        proto_all_day(
            2026,
            10,
            25,
            "us",
            "US Bank Holiday",
            proto_types::FinancialCalendarEventImportance::Unspecified,
        ),
        proto_timed(
            (2026, 10, 25),
            (9, 0),
            " de ",
            "DE Ifo Business Climate",
            proto_types::FinancialCalendarEventImportance::Low,
            Some("Oct"),
        ),
        proto_timed(
            (2026, 10, 25),
            (13, 30),
            "US",
            "US Core CPI YoY",
            proto_types::FinancialCalendarEventImportance::High,
            Some("Sep"),
        ),
        proto_timed(
            (2026, 10, 25),
            (15, 0),
            "GB",
            "GB BoE Governor Speech",
            proto_types::FinancialCalendarEventImportance::Medium,
            None,
        ),
        proto_timed(
            (2026, 10, 26),
            (1, 0),
            "JP",
            "JP BoJ Rate Decision",
            proto_types::FinancialCalendarEventImportance::High,
            Some("Q4"),
        ),
        proto_timed(
            (2026, 10, 26),
            (8, 15),
            "FR",
            "FR Consumer Confidence",
            proto_types::FinancialCalendarEventImportance::Low,
            None,
        ),
    ]
}

fn sample_midnight_boundary_events() -> Vec<proto_types::FinancialCalendarEvent> {
    vec![
        proto_all_day(
            2026,
            10,
            25,
            "CA",
            "CA Civic Holiday",
            proto_types::FinancialCalendarEventImportance::Unspecified,
        ),
        proto_timed(
            (2026, 10, 25),
            (9, 0),
            "DE",
            "DE Early PMI",
            proto_types::FinancialCalendarEventImportance::Medium,
            None,
        ),
        proto_timed(
            (2026, 10, 25),
            (23, 0),
            "US",
            "US Late FOMC Minutes",
            proto_types::FinancialCalendarEventImportance::High,
            Some("Oct"),
        ),
    ]
}

#[test]
fn model_metadata_config_validation_grouping_and_cascading_filters() {
    assert_eq!(
        FinancialCalendarWidget::DESCRIPTOR.id.as_str(),
        "kytrix.financial_calendar"
    );
    assert_eq!(
        FinancialCalendarWidget::DESCRIPTOR.display_name_key,
        "widget.names.financial_calendar"
    );
    assert_eq!(
        FinancialCalendarWidget::DESCRIPTOR.description_key,
        Some("widget.descriptions.financial_calendar")
    );
    assert_eq!(
        FinancialCalendarWidget::DESCRIPTOR.category,
        WidgetCategory::Monitoring
    );
    assert_eq!(FinancialCalendarWidget::DESCRIPTOR.icon, IconName::Calendar);
    assert_eq!(
        FinancialCalendarWidget::DESCRIPTOR.instrument_role,
        InstrumentRole::None
    );
    assert_eq!(REFRESH_INTERVAL, Duration::from_secs(600));

    let encoded = VersionedWidgetConfig::encode(&FinancialCalendarConfig).expect("encode config");
    assert_eq!(
        encoded.schema_version(),
        FinancialCalendarConfig::SCHEMA_VERSION
    );
    assert_eq!(
        encoded.decode::<FinancialCalendarConfig>(),
        FinancialCalendarConfig
    );
    let malformed = serde_json::from_str::<VersionedWidgetConfig>(
        r#"{"schema_version":1,"payload":"invalid"}"#,
    )
    .expect("envelope parse");
    assert_eq!(
        malformed.decode::<FinancialCalendarConfig>(),
        FinancialCalendarConfig
    );
    assert_eq!(
        FinancialCalendarConfig::SCHEMA_VERSION,
        WidgetConfigSchemaVersion::V1
    );

    assert_eq!(Importance::from_proto(0).marks(), 0);
    assert_eq!(Importance::from_proto(1).marks(), 1);
    assert_eq!(Importance::from_proto(2).marks(), 2);
    assert_eq!(Importance::from_proto(3).marks(), 3);
    assert_eq!(Importance::from_proto(99).marks(), 0);

    let mut invalid_date = proto_all_day(
        2026,
        13,
        25,
        "US",
        "Bad Date",
        proto_types::FinancialCalendarEventImportance::Low,
    );
    invalid_date.month = 13;
    assert_eq!(
        CalendarSnapshot::from_proto(wire_calendar(vec![invalid_date])),
        Err(CalendarParseError::InvalidDate {
            year: 2026,
            month: 13,
            day: 25,
        })
    );

    let mut invalid_time = proto_timed(
        (2026, 10, 25),
        (9, 0),
        "US",
        "Bad Time",
        proto_types::FinancialCalendarEventImportance::Low,
        None,
    );
    invalid_time.seconds_of_day = Some(86_400);
    assert_eq!(
        CalendarSnapshot::from_proto(wire_calendar(vec![invalid_time])),
        Err(CalendarParseError::InvalidTimeOfDay { seconds: 86_400 })
    );

    let mut blank_ref = proto_timed(
        (2026, 10, 25),
        (9, 0),
        " de ",
        "  Trimmed Event  ",
        proto_types::FinancialCalendarEventImportance::High,
        Some("   "),
    );
    blank_ref.reference = Some("   ".to_owned());
    let parsed_single =
        CalendarSnapshot::from_proto(wire_calendar(vec![blank_ref])).expect("parse");
    assert_eq!(parsed_single.events()[0].country.as_str(), "DE");
    assert_eq!(parsed_single.events()[0].name.as_str(), "Trimmed Event");
    assert_eq!(parsed_single.events()[0].reference, None);

    let snapshot = Arc::new(
        CalendarSnapshot::from_proto(wire_calendar(sample_diverse_events())).expect("parse sample"),
    );
    let mut table = CalendarTable::default();
    assert_eq!(table.empty_message_key(), "common.no_data");
    table.rebuild(Arc::clone(&snapshot), UtcOffset::UTC);
    assert_eq!(table.total_events(), 6);
    assert_eq!(table.matched_events(), 6);

    let day25 = Date::from_calendar_date(2026, Month::October, 25).expect("day25");
    let day26 = Date::from_calendar_date(2026, Month::October, 26).expect("day26");
    assert_eq!(table.available_dates(), &[day25, day26]);
    assert_eq!(
        table.available_importances(),
        &[
            Importance::High,
            Importance::Medium,
            Importance::Low,
            Importance::Unspecified,
        ]
    );

    assert_eq!(table.row(0), Some(CalendarRow::Day(day25)));
    assert_eq!(
        table.event(1).map(|e| e.name.as_str()),
        Some("DE Ifo Business Climate")
    );
    assert_eq!(
        table.event(2).map(|e| e.name.as_str()),
        Some("US Core CPI YoY")
    );
    assert_eq!(
        table.event(3).map(|e| e.name.as_str()),
        Some("GB BoE Governor Speech")
    );
    assert_eq!(
        table.event(4).map(|e| e.name.as_str()),
        Some("US Bank Holiday")
    );
    assert_eq!(table.row(5), Some(CalendarRow::Day(day26)));

    table.select_importance(Some(Importance::High), UtcOffset::UTC);
    assert_eq!(table.available_dates(), &[day25, day26]);
    assert_eq!(
        table.available_countries(),
        &[SmolStr::new_static("JP"), SmolStr::new_static("US")]
    );
    table.select_date(Some(day25), UtcOffset::UTC);
    assert_eq!(table.available_countries(), &[SmolStr::new_static("US")]);
    table.select_country(Some(SmolStr::new_static("US")), UtcOffset::UTC);
    assert_eq!(table.matched_events(), 1);

    table.select_date(Some(day26), UtcOffset::UTC);
    assert_eq!(table.filter().country, None);
    assert_eq!(table.available_countries(), &[SmolStr::new_static("JP")]);
    assert_eq!(table.matched_events(), 1);

    table.select_importance(Some(Importance::Medium), UtcOffset::UTC);
    assert_eq!(table.filter().date, None);
    assert_eq!(table.available_dates(), &[day25]);
    assert_eq!(table.available_countries(), &[SmolStr::new_static("GB")]);

    table.reset_filter(UtcOffset::UTC);
    assert!(table.filter().is_all());
    assert_eq!(table.matched_events(), 6);

    let boundary = Arc::new(
        CalendarSnapshot::from_proto(wire_calendar(sample_midnight_boundary_events()))
            .expect("boundary parse"),
    );
    let mut tz_table = CalendarTable::default();
    tz_table.rebuild(boundary, UtcOffset::UTC);
    assert_eq!(tz_table.available_dates(), &[day25]);
    tz_table.regroup(UtcOffset::from_hms(8, 0, 0).expect("utc+8"));
    assert_eq!(tz_table.available_dates(), &[day25, day26]);
    tz_table.select_date(Some(day26), UtcOffset::from_hms(8, 0, 0).expect("utc+8"));
    assert_eq!(tz_table.matched_events(), 1);
    tz_table.regroup(UtcOffset::UTC);
    assert_eq!(tz_table.filter().date, None);
    assert_eq!(tz_table.matched_events(), 3);

    let bad_instant = CalendarEvent {
        at: i64::MIN,
        utc_date: day25,
        country: SmolStr::new_static("US"),
        name: SmolStr::new_static("Overflow"),
        reference: None,
        importance: Importance::Low,
        all_day: false,
    };
    assert_eq!(format_time(&bad_instant, UtcOffset::UTC).as_str(), "--:--");

    let store = Rc::new(i18n::embedded::load().expect("embedded i18n"));
    let en = Translate::new(Rc::clone(&store), LanguageCode::En);
    let zh = Translate::new(store, LanguageCode::ZhCn);
    assert_eq!(
        day_label_text(day25, &en).as_str(),
        "Sunday, October 25, 2026"
    );
    assert_eq!(day_label_text(day25, &zh).as_str(), "2026年10月25日 星期日");

    assert_eq!(format_countdown(600), "10:00");
    assert_eq!(format_countdown(599), "09:59");
    assert_eq!(format_countdown(5), "00:05");
    assert_eq!(format_countdown(0), "00:00");
    assert_eq!(
        strip_paragraph_markup("<p align=\"center\">Sign in required.</p>"),
        "Sign in required."
    );
}

#[test]
fn signed_out_sign_in_grouped_grid_ordering_and_importance_dots() {
    let (mut harness, rig) =
        spawn_widget_harness(Ok(wire_calendar(sample_diverse_events())), false);

    assert_contains_text(
        harness.window(),
        "You need to register or log in to use this feature.",
    );
    assert_not_contains_text(harness.window(), "<p");
    assert_not_contains_text(harness.window(), "US Core CPI YoY");
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(60).idle);

    harness.set_account(Some(rig.user_id.as_str()));
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("US Core CPI YoY"))
    });

    assert_contains_text(harness.window(), "Importance");
    assert_contains_text(harness.window(), "Time");
    assert_contains_text(harness.window(), "Country");
    assert_contains_text(harness.window(), "Name");
    assert_contains_text(harness.window(), "Sunday, October 25, 2026");
    assert_contains_text(harness.window(), "Monday, October 26, 2026");
    assert_contains_text(harness.window(), "09:00");
    assert_contains_text(harness.window(), "13:30");
    assert_contains_text(harness.window(), "15:00");
    assert_contains_text(harness.window(), "01:00");
    assert_contains_text(harness.window(), "DE Ifo Business Climate");
    assert_contains_text(harness.window(), "US Core CPI YoY");
    assert_contains_text(harness.window(), "GB BoE Governor Speech");
    assert_contains_text(harness.window(), "US Bank Holiday");
    assert_contains_text(harness.window(), "JP BoJ Rate Decision");
    assert_contains_text(harness.window(), "Sep");
    assert_contains_text(harness.window(), "Oct");

    let header25 =
        find_node_by_text(harness.window(), "Sunday, October 25, 2026").expect("day 25 header");
    let ifo = find_node_by_text(harness.window(), "DE Ifo Business Climate").expect("ifo row");
    let cpi = find_node_by_text(harness.window(), "US Core CPI YoY").expect("cpi row");
    let boe = find_node_by_text(harness.window(), "GB BoE Governor Speech").expect("boe row");
    let holiday = find_node_by_text(harness.window(), "US Bank Holiday").expect("holiday row");
    let header26 =
        find_node_by_text(harness.window(), "Monday, October 26, 2026").expect("day 26 header");
    assert!(header25.y < ifo.y);
    assert!(ifo.y < cpi.y);
    assert!(cpi.y < boe.y);
    assert!(boe.y < holiday.y);
    assert!(holiday.y < header26.y);

    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Grid,
        "Financial Calendar",
    );
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::RowHeader,
        "Sunday, October 25, 2026",
    );
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::RowHeader,
        "Monday, October 26, 2026",
    );
    assert_has_a11y_role(harness.window(), accesskit::Role::ComboBox, "Importance");
    assert_has_a11y_role(harness.window(), accesskit::Role::ComboBox, "Time");
    assert_has_a11y_role(harness.window(), accesskit::Role::ComboBox, "Country");
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Refresh");
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Reset");
    assert_has_a11y_role(harness.window(), accesskit::Role::Status, "Next refresh");

    for (label, expected_dots) in [
        ("High", 3_usize),
        ("Medium", 2),
        ("Low", 1),
        ("Unspecified", 0),
    ] {
        let cell = find_node_by_a11y(harness.window(), accesskit::Role::Cell, label)
            .unwrap_or_else(|| panic!("expected importance cell for {label}"));
        let dot_count = harness.window().tree.children(cell.id).count();
        assert_eq!(dot_count, expected_dots);
        for dot in harness.window().tree.children(cell.id) {
            let visual = harness.window().tree.visual_style(dot).expect("dot visual");
            assert_eq!(visual.backdrop_blur, LogicalPx::ZERO);
        }
    }

    for node in harness.dom_nodes() {
        if node.a11y_role == Some(accesskit::Role::Row)
            || node.a11y_role == Some(accesskit::Role::RowHeader)
        {
            let visual = harness
                .window()
                .tree
                .visual_style(node.id)
                .expect("row visual");
            assert_eq!(visual.backdrop_blur, LogicalPx::ZERO);
        }
    }

    let pane_container = harness
        .manager
        .stage()
        .pane_container(&harness.primary_pane)
        .expect("pane container");
    assert_non_zero_area(harness.window(), pane_container);
    assert_contained_within(harness.window(), cpi.id, pane_container, 2.0);
    assert_no_visible_text_overlap(harness.window());

    assert!(harness.pump_until_idle(120).idle);
    let pane_rect = harness.rect_of(pane_container);
    let img = harness.readback();
    assert_not_blank(&img);
    assert_region_non_uniform(&img, pane_rect);

    harness.set_account(None);
    harness.pump_until(Duration::from_secs(2), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("You need to register or log in"))
    });
    assert_not_contains_text(harness.window(), "US Core CPI YoY");
    assert!(harness.pump_until_idle(60).idle);
}

#[test]
fn interactive_cascading_filters_reset_and_escape_dismiss() {
    let (mut harness, _rig) =
        spawn_widget_harness(Ok(wire_calendar(sample_diverse_events())), true);

    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("US Core CPI YoY"))
    });
    assert!(harness.pump_until_idle(120).idle);

    let pane_container = harness
        .manager
        .stage()
        .pane_container(&harness.primary_pane)
        .expect("pane container");
    let pane_rect = harness.rect_of(pane_container);
    let img_all = harness.readback();

    harness.click_a11y(accesskit::Role::ComboBox, "Importance");
    assert_has_a11y_role(harness.window(), accesskit::Role::ListBox, "options");
    assert_has_a11y_role(harness.window(), accesskit::Role::ListBoxOption, "High");
    harness.click_a11y(accesskit::Role::ListBoxOption, "High");

    assert_contains_text(harness.window(), "US Core CPI YoY");
    assert_contains_text(harness.window(), "JP BoJ Rate Decision");
    assert_not_contains_text(harness.window(), "DE Ifo Business Climate");
    assert_not_contains_text(harness.window(), "GB BoE Governor Speech");
    assert_not_contains_text(harness.window(), "US Bank Holiday");
    assert_not_contains_text(harness.window(), "FR Consumer Confidence");
    assert_no_visible_text_overlap(harness.window());

    let img_high = harness.readback();
    assert_region_changed(&img_all, &img_high, pane_rect, 0.004);

    harness.click_a11y(accesskit::Role::ComboBox, "Country");
    assert_has_a11y_role(harness.window(), accesskit::Role::ListBoxOption, "US");
    assert_has_a11y_role(harness.window(), accesskit::Role::ListBoxOption, "JP");
    assert!(find_node_by_a11y(harness.window(), accesskit::Role::ListBoxOption, "FR").is_none());
    assert!(find_node_by_a11y(harness.window(), accesskit::Role::ListBoxOption, "GB").is_none());
    harness.click_a11y(accesskit::Role::ListBoxOption, "US");

    assert_contains_text(harness.window(), "US Core CPI YoY");
    assert_not_contains_text(harness.window(), "JP BoJ Rate Decision");

    harness.click_a11y(accesskit::Role::ComboBox, "Time");
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::ListBoxOption,
        "2026-10-25",
    );
    harness.click_a11y(accesskit::Role::ListBoxOption, "2026-10-25");

    assert_contains_text(harness.window(), "US Core CPI YoY");
    assert_contains_text(harness.window(), "Sunday, October 25, 2026");
    assert_not_contains_text(harness.window(), "Monday, October 26, 2026");

    harness.click_a11y(accesskit::Role::ComboBox, "Importance");
    harness.click_a11y(accesskit::Role::ListBoxOption, "Medium");
    assert_contains_text(harness.window(), "GB BoE Governor Speech");
    assert_not_contains_text(harness.window(), "US Core CPI YoY");

    harness.click_a11y(accesskit::Role::Button, "Reset");
    assert_contains_text(harness.window(), "US Core CPI YoY");
    assert_contains_text(harness.window(), "DE Ifo Business Climate");
    assert_contains_text(harness.window(), "GB BoE Governor Speech");
    assert_contains_text(harness.window(), "US Bank Holiday");
    assert_contains_text(harness.window(), "JP BoJ Rate Decision");
    assert_contains_text(harness.window(), "FR Consumer Confidence");

    harness.click_a11y(accesskit::Role::ComboBox, "Country");
    assert_has_a11y_role(harness.window(), accesskit::Role::ListBox, "options");
    harness.key_tap(KeyCode::Escape, Modifiers::empty());
    assert!(find_node_by_a11y(harness.window(), accesskit::Role::ListBox, "options").is_none());

    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(120).idle);
}

#[test]
fn virtualized_grid_wheel_scroll() {
    let mut events = Vec::with_capacity(60);
    for idx in 0..60_u32 {
        let day = 25 + (idx / 20);
        let minute = (idx % 20) * 3;
        let hour = 8 + (idx % 10);
        events.push(proto_timed(
            (2026, 10, day),
            (hour, minute),
            if idx % 2 == 0 { "US" } else { "EU" },
            &format!("Macro Release #{idx:02}"),
            proto_types::FinancialCalendarEventImportance::Medium,
            None,
        ));
    }
    let (mut harness, _rig) = spawn_widget_harness(Ok(wire_calendar(events)), true);

    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Macro Release #00"))
    });
    assert!(harness.pump_until_idle(120).idle);
    assert_not_contains_text(harness.window(), "Macro Release #59");

    let grid = find_node_by_a11y(
        harness.window(),
        accesskit::Role::Grid,
        "Financial Calendar",
    )
    .expect("grid node");
    let grid_rect = harness.rect_of(grid.id);
    let cx = grid_rect.origin.x.value() + grid_rect.size.width.value() * 0.5;
    let cy = grid_rect.origin.y.value() + grid_rect.size.height.value() * 0.5;
    let before_scroll = harness.readback();

    harness.wheel_px(cx, cy, 0.0, 2_400.0, Modifiers::empty());
    harness.pump_frames(3, 16.6);
    assert_not_contains_text(harness.window(), "Macro Release #00");
    assert_contains_text(harness.window(), "Macro Release #59");
    assert_no_visible_text_overlap(harness.window());
    let after_scroll = harness.readback();
    assert_region_changed(&before_scroll, &after_scroll, grid_rect, 0.005);

    harness.wheel_px(cx, cy, 0.0, -3_000.0, Modifiers::empty());
    harness.pump_frames(3, 16.6);
    assert_contains_text(harness.window(), "Macro Release #00");
    assert!(harness.pump_until_idle(120).idle);
}

#[test]
fn time_zone_switch_rebuckets_midnight_event_and_updates_times() {
    let (mut harness, _rig) =
        spawn_widget_harness(Ok(wire_calendar(sample_midnight_boundary_events())), true);

    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("US Late FOMC Minutes"))
    });

    assert_contains_text(harness.window(), "Sunday, October 25, 2026");
    assert_not_contains_text(harness.window(), "Monday, October 26, 2026");
    assert_contains_text(harness.window(), "09:00");
    assert_contains_text(harness.window(), "23:00");
    assert_contains_text(harness.window(), "CA Civic Holiday");

    harness.set_time_zone(UtcOffset::from_hms(8, 0, 0).expect("utc+8"));
    assert_contains_text(harness.window(), "Sunday, October 25, 2026");
    assert_contains_text(harness.window(), "Monday, October 26, 2026");
    assert_contains_text(harness.window(), "17:00");
    assert_contains_text(harness.window(), "07:00");
    assert_not_contains_text(harness.window(), "23:00");

    let day25 =
        find_node_by_text(harness.window(), "Sunday, October 25, 2026").expect("day 25 header");
    let early = find_node_by_text(harness.window(), "DE Early PMI").expect("early event");
    let holiday = find_node_by_text(harness.window(), "CA Civic Holiday").expect("all day event");
    let day26 =
        find_node_by_text(harness.window(), "Monday, October 26, 2026").expect("day 26 header");
    let late = find_node_by_text(harness.window(), "US Late FOMC Minutes").expect("late event");
    assert!(day25.y < early.y);
    assert!(early.y < holiday.y);
    assert!(holiday.y < day26.y);
    assert!(day26.y < late.y);
    assert_no_visible_text_overlap(harness.window());

    harness.set_time_zone(UtcOffset::from_hms(-5, 0, 0).expect("utc-5"));
    assert_contains_text(harness.window(), "Sunday, October 25, 2026");
    assert_not_contains_text(harness.window(), "Monday, October 26, 2026");
    assert_contains_text(harness.window(), "04:00");
    assert_contains_text(harness.window(), "18:00");

    harness.set_time_zone(UtcOffset::UTC);
    assert_contains_text(harness.window(), "23:00");
    assert!(harness.pump_until_idle(120).idle);
}

#[test]
fn empty_state_rpc_error_entitlement_retry_and_manual_refresh() {
    let (mut harness, rig) = spawn_widget_harness(Ok(wire_calendar(Vec::new())), true);

    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("No data"))
    });
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(120).idle);

    rig.set_calendar(Err(ErrorCode::UpstreamUnavailable));
    harness.click_a11y(accesskit::Role::Button, "Refresh");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("The upstream service is unavailable"))
    });
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Retry");

    rig.set_calendar(Ok(wire_calendar(vec![proto_timed(
        (2026, 10, 25),
        (12, 15),
        "EU",
        "EU ECB Rate Decision",
        proto_types::FinancialCalendarEventImportance::High,
        None,
    )])));
    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("EU ECB Rate Decision"))
    });
    assert_not_contains_text(harness.window(), "The upstream service is unavailable");

    rig.set_calendar(Err(ErrorCode::EntitlementRequired));
    harness.click_a11y(accesskit::Role::Button, "Refresh");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("The current account is not entitled to this feature"))
    });
    assert_not_contains_text(harness.window(), "EU ECB Rate Decision");

    rig.set_calendar(Ok(wire_calendar(vec![proto_timed(
        (2026, 10, 25),
        (14, 0),
        "US",
        "US Nonfarm Payrolls",
        proto_types::FinancialCalendarEventImportance::High,
        Some("Oct"),
    )])));
    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("US Nonfarm Payrolls"))
    });
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(120).idle);
}

#[test]
fn missing_connector_reports_unavailable_and_recovers_when_injected() {
    let mut harness = WidgetTestHarness::for_widget::<FinancialCalendarWidget>(
        FinancialCalendarConfig,
        |_rt, _services, host| {
            host.account.set(Some(SmolStr::new_static("offline-user")));
        },
    );

    assert_contains_text(
        harness.window(),
        "The financial calendar stream is unavailable",
    );
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Retry");

    let server = FakeKytrixServer::spawn_on(
        harness.runtime.handle(),
        state_with_calendar(Ok(wire_calendar(vec![proto_timed(
            (2026, 10, 25),
            (11, 0),
            "US",
            "US Retail Sales",
            proto_types::FinancialCalendarEventImportance::High,
            None,
        )]))),
    );
    let (connector, _) =
        KytrixServiceConnector::spawn_for_test_server(harness.runtime.handle(), server.url.clone());
    harness.host.services.insert(Arc::new(connector));
    harness.click_a11y(accesskit::Role::Button, "Retry");

    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("US Retail Sales"))
    });
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(120).idle);
    drop(server);
}

#[test]
fn locale_dark_light_resize_standard_gates_and_warm_cache_workspace_switch() {
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<FinancialCalendarWidget>()
        .expect("register calendar widget");

    let encoded = VersionedWidgetConfig::encode(&FinancialCalendarConfig).expect("encode");
    let pane_a = PaneId::generate();
    let ws_a = WorkspaceId::generate();
    let ws_b = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_a.clone()),
        entries: vec![
            WorkspaceEntry {
                id: ws_a.clone(),
                name: SmolStr::new_static("Calendar"),
                layout: WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: pane_a.clone(),
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new(
                                FinancialCalendarWidget::DESCRIPTOR.id.as_str(),
                            ),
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
                state_with_calendar(Ok(wire_calendar(sample_diverse_events()))),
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
        h.visible_texts()
            .iter()
            .any(|t| t.contains("US Core CPI YoY"))
    });

    harness.click_a11y(accesskit::Role::ComboBox, "Importance");
    harness.click_a11y(accesskit::Role::ListBoxOption, "High");
    assert_contains_text(harness.window(), "US Core CPI YoY");
    assert_not_contains_text(harness.window(), "DE Ifo Business Climate");

    harness.set_language(LanguageCode::ZhCn);
    assert_contains_text(harness.window(), "财经日历");
    assert_contains_text(harness.window(), "重要性");
    assert_contains_text(harness.window(), "时间");
    assert_contains_text(harness.window(), "国家");
    assert_contains_text(harness.window(), "名称");
    assert_contains_text(harness.window(), "2026年10月25日 星期日");
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "刷新");
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "重置");
    assert_no_visible_text_overlap(harness.window());

    harness.resize(420.0, 340.0);
    assert_no_visible_text_overlap(harness.window());
    assert_not_blank(&harness.readback());
    harness.resize(1280.0, 800.0);

    harness.set_language(LanguageCode::En);
    assert_contains_text(harness.window(), "Sunday, October 25, 2026");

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
    assert_not_contains_text(harness.window(), "US Core CPI YoY");

    rig.set_calendar(Err(ErrorCode::UpstreamUnavailable));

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
    assert_contains_text(harness.window(), "US Core CPI YoY");
    assert_contains_text(harness.window(), "JP BoJ Rate Decision");
    assert_not_contains_text(harness.window(), "DE Ifo Business Climate");
    assert_not_contains_text(harness.window(), "The upstream service is unavailable");

    rig.set_calendar(Ok(wire_calendar(sample_diverse_events())));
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

    assert!(harness.pump_until_idle(120).idle);
}
