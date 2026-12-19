use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use data_core::{download::BoxFuture, stream::DataStream, time::UnixMillis};
use i18n::{locale::Locale, translate::Translate};
use kytrix_model::{
    domains::{
        CalendarDate, CalendarEvent as ModelCalendarEvent, CalendarImportance, CryptoEtfSnapshot,
        EconomicCalendarSnapshot, FearAndGreedSnapshot, MarketIndexQuote, MarketIndicesCatalog,
        NewsEvent, PentagonPizzaIndexSnapshot, ShippingArea, ShippingUpdate, WalletChain,
        WalletSelection, WalletTransfer, XFeedEvent, XPostsBatch, XSelection, XUserProfile,
    },
    error::{KytrixError, MutationOutcome},
    memory::InMemoryKytrixHub,
    ports::KytrixDataSource,
    session::{PlanCode, PlanFeatures, SessionEntitlements},
};
use proptest::prelude::*;
use smol_str::SmolStr;
use time::{Date, Month, UtcOffset};
use tokio::sync::{Notify, watch};
use ui::{
    event::{KeyCode, Modifiers},
    headless::HeadlessBackend,
    kit::icon::IconName,
    math::{LogicalPx, LogicalSize, px},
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
use widget_economic_calendar::{
    config::EconomicCalendarConfig,
    model::{
        CalendarEvent, CalendarParseError, CalendarRow, CalendarSnapshot, CalendarTable,
        Importance, day_label_text, format_time, strip_paragraph_markup,
    },
    widget::EconomicCalendarWidget,
};

fn model_timed(
    ymd: (i16, u8, u8),
    hm: (u32, u32),
    country: &str,
    name: &str,
    importance: CalendarImportance,
    reference: Option<&str>,
) -> ModelCalendarEvent {
    ModelCalendarEvent {
        date: CalendarDate {
            year: ymd.0,
            month: ymd.1,
            day: ymd.2,
        },
        seconds_of_day: Some(hm.0 * 3_600 + hm.1 * 60),
        country_code: SmolStr::new(country),
        name: SmolStr::new(name),
        importance,
        reference: reference.map(SmolStr::new),
        actual: None,
        forecast: None,
        previous: None,
    }
}

fn model_timed_with_values(
    ymd: (i16, u8, u8),
    hm: (u32, u32),
    country: &str,
    name: &str,
    importance: CalendarImportance,
    reference: Option<&str>,
    actual: Option<&str>,
    forecast: Option<&str>,
    previous: Option<&str>,
) -> ModelCalendarEvent {
    ModelCalendarEvent {
        date: CalendarDate {
            year: ymd.0,
            month: ymd.1,
            day: ymd.2,
        },
        seconds_of_day: Some(hm.0 * 3_600 + hm.1 * 60),
        country_code: SmolStr::new(country),
        name: SmolStr::new(name),
        importance,
        reference: reference.map(SmolStr::new),
        actual: actual.map(SmolStr::new),
        forecast: forecast.map(SmolStr::new),
        previous: previous.map(SmolStr::new),
    }
}

fn model_all_day(
    year: i16,
    month: u8,
    day: u8,
    country: &str,
    name: &str,
    importance: CalendarImportance,
) -> ModelCalendarEvent {
    ModelCalendarEvent {
        date: CalendarDate { year, month, day },
        seconds_of_day: None,
        country_code: SmolStr::new(country),
        name: SmolStr::new(name),
        importance,
        reference: None,
        actual: None,
        forecast: None,
        previous: None,
    }
}

fn model_calendar(events: Vec<ModelCalendarEvent>) -> EconomicCalendarSnapshot {
    EconomicCalendarSnapshot {
        events,
        updated_at_ms: UnixMillis::new(1_792_900_000_000).expect("valid ts"),
    }
}

struct GatedHub {
    hub: InMemoryKytrixHub,
    fetch_gate: Mutex<Option<Arc<Notify>>>,
}

impl GatedHub {
    fn new(initial: Result<EconomicCalendarSnapshot, KytrixError>) -> Self {
        let hub = InMemoryKytrixHub::new();
        hub.state.write().calendar = initial.map(Some);
        Self {
            hub,
            fetch_gate: Mutex::new(None),
        }
    }

    fn hold_next_fetch(&self) -> Arc<Notify> {
        let notify = Arc::new(Notify::new());
        *self
            .fetch_gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Arc::clone(&notify));
        notify
    }
}

impl KytrixDataSource for GatedHub {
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
        let gate = self
            .fetch_gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        Box::pin(async move {
            if let Some(notify) = gate {
                notify.notified().await;
            }
            self.hub.subscribe_economic_calendar().await
        })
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
        self.hub.wallet_selections(chain)
    }

    fn add_wallet_selection(
        &self,
        chain: WalletChain,
        address: SmolStr,
    ) -> BoxFuture<'_, MutationOutcome<Vec<WalletSelection>>> {
        self.hub.add_wallet_selection(chain, address)
    }

    fn remove_wallet_selection(
        &self,
        chain: WalletChain,
        address: SmolStr,
    ) -> BoxFuture<'_, MutationOutcome<Vec<WalletSelection>>> {
        self.hub.remove_wallet_selection(chain, address)
    }

    fn subscribe_wallet_transfers(
        &self,
        chain: WalletChain,
    ) -> BoxFuture<'_, Result<DataStream<WalletTransfer>, KytrixError>> {
        self.hub.subscribe_wallet_transfers(chain)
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
    source: Arc<GatedHub>,
    user_id: SmolStr,
}

impl TestRig {
    fn set_calendar(&self, result: Result<EconomicCalendarSnapshot, KytrixError>) {
        self.source.hub.state.write().calendar = result.map(Some);
    }

    fn push_calendar(&self, snapshot: EconomicCalendarSnapshot) {
        let mut st = self.source.hub.state.write();
        st.calendar = Ok(Some(snapshot.clone()));
        for prod in &st.calendar_producers {
            let _ = prod.try_push(snapshot.clone());
        }
    }

    fn set_economic_calendar_entitled(&self, allowed: bool) {
        self.source.hub.set_entitlements(Some(SessionEntitlements {
            revision: 1,
            plan: if allowed {
                PlanCode::Pro
            } else {
                PlanCode::Free
            },
            features: PlanFeatures {
                economic_calendar: allowed,
                ..PlanFeatures::default()
            },
            next_change_at: None,
        }));
    }

    fn hold_next_fetch(&self) -> Arc<Notify> {
        self.source.hold_next_fetch()
    }
}

fn spawn_widget_harness(
    initial: Result<EconomicCalendarSnapshot, KytrixError>,
    signed_in: bool,
) -> (WidgetHarness, TestRig) {
    let rig_slot: Arc<Mutex<Option<TestRig>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let harness = WidgetHarness::for_widget::<EconomicCalendarWidget>(
        i18n_locales::catalog::embedded(),
        EconomicCalendarConfig,
        move |_rt, services, host| {
            let source = Arc::new(GatedHub::new(initial));
            let user_id = SmolStr::new_static("test-user");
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

fn sample_diverse_events() -> Vec<ModelCalendarEvent> {
    vec![
        model_all_day(
            2026,
            10,
            25,
            "us",
            "US Bank Holiday",
            CalendarImportance::Unspecified,
        ),
        model_timed(
            (2026, 10, 25),
            (9, 0),
            " de ",
            "DE Ifo Business Climate",
            CalendarImportance::Low,
            Some("Oct"),
        ),
        model_timed_with_values(
            (2026, 10, 25),
            (13, 30),
            "US",
            "US Core CPI YoY",
            CalendarImportance::High,
            Some("Sep"),
            Some(" 3.2% "),
            Some("3.1%"),
            Some("3.0%"),
        ),
        model_timed(
            (2026, 10, 25),
            (15, 0),
            "GB",
            "GB BoE Governor Speech",
            CalendarImportance::Medium,
            None,
        ),
        model_timed(
            (2026, 10, 26),
            (1, 0),
            "JP",
            "JP BoJ Rate Decision",
            CalendarImportance::High,
            Some("Q4"),
        ),
        model_timed(
            (2026, 10, 26),
            (8, 15),
            "FR",
            "FR Consumer Confidence",
            CalendarImportance::Low,
            None,
        ),
    ]
}

fn sample_midnight_boundary_events() -> Vec<ModelCalendarEvent> {
    vec![
        model_all_day(
            2026,
            10,
            25,
            "CA",
            "CA Civic Holiday",
            CalendarImportance::Unspecified,
        ),
        model_timed(
            (2026, 10, 25),
            (9, 0),
            "DE",
            "DE Early PMI",
            CalendarImportance::Medium,
            None,
        ),
        model_timed(
            (2026, 10, 25),
            (23, 0),
            "US",
            "US Late FOMC Minutes",
            CalendarImportance::High,
            Some("Oct"),
        ),
    ]
}

#[test]
fn model_metadata_config_validation_grouping_and_cascading_filters() {
    assert_eq!(
        EconomicCalendarWidget::DESCRIPTOR.id.as_str(),
        "kytrix.economic_calendar"
    );
    assert_eq!(
        EconomicCalendarWidget::DESCRIPTOR.display_name_key,
        "widget.names.economic_calendar"
    );
    assert_eq!(
        EconomicCalendarWidget::DESCRIPTOR.description_key,
        Some("widget.descriptions.economic_calendar")
    );
    assert_eq!(
        EconomicCalendarWidget::DESCRIPTOR.category,
        WidgetCategory::Macro
    );
    assert_eq!(EconomicCalendarWidget::DESCRIPTOR.icon, IconName::Calendar);
    assert_eq!(
        EconomicCalendarWidget::DESCRIPTOR.instrument_role,
        InstrumentRole::None
    );

    let encoded = VersionedWidgetConfig::encode(&EconomicCalendarConfig).expect("encode config");
    assert_eq!(
        encoded.schema_version,
        EconomicCalendarConfig::SCHEMA_VERSION
    );
    assert_eq!(
        encoded.decode::<EconomicCalendarConfig>(),
        Some(EconomicCalendarConfig)
    );
    let malformed = serde_json::from_str::<VersionedWidgetConfig>(
        r#"{"schema_version":1,"payload":"invalid"}"#,
    )
    .expect("envelope parse");
    assert_eq!(malformed.decode::<EconomicCalendarConfig>(), None);
    assert_eq!(
        decode_or_default::<EconomicCalendarConfig>(Some(malformed)),
        EconomicCalendarConfig
    );
    assert_eq!(
        EconomicCalendarConfig::SCHEMA_VERSION,
        WidgetConfigSchemaVersion::V1
    );

    assert_eq!(Importance::from(CalendarImportance::Unspecified).marks(), 0);
    assert_eq!(Importance::from(CalendarImportance::Low).marks(), 1);
    assert_eq!(Importance::from(CalendarImportance::Medium).marks(), 2);
    assert_eq!(Importance::from(CalendarImportance::High).marks(), 3);

    let mut invalid_date = model_all_day(2026, 13, 25, "US", "Bad Date", CalendarImportance::Low);
    invalid_date.date.month = 13;
    assert_eq!(
        CalendarSnapshot::from_model(model_calendar(vec![invalid_date])),
        Err(CalendarParseError::InvalidDate {
            year: 2026,
            month: 13,
            day: 25,
        })
    );

    let mut invalid_time = model_timed(
        (2026, 10, 25),
        (9, 0),
        "US",
        "Bad Time",
        CalendarImportance::Low,
        None,
    );
    invalid_time.seconds_of_day = Some(86_400);
    assert_eq!(
        CalendarSnapshot::from_model(model_calendar(vec![invalid_time])),
        Err(CalendarParseError::InvalidTimeOfDay { seconds: 86_400 })
    );

    let mut blank_ref = model_timed(
        (2026, 10, 25),
        (9, 0),
        " de ",
        "  Trimmed Event  ",
        CalendarImportance::High,
        Some("   "),
    );
    blank_ref.reference = Some(SmolStr::new_static("   "));
    let parsed_single =
        CalendarSnapshot::from_model(model_calendar(vec![blank_ref])).expect("parse");
    assert_eq!(parsed_single.events()[0].country.as_str(), "DE");
    assert_eq!(parsed_single.events()[0].name.as_str(), "Trimmed Event");
    assert_eq!(parsed_single.events()[0].reference, None);

    let snapshot = Arc::new(
        CalendarSnapshot::from_model(model_calendar(sample_diverse_events()))
            .expect("parse sample"),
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
        CalendarSnapshot::from_model(model_calendar(sample_midnight_boundary_events()))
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
        actual: None,
        forecast: None,
        previous: None,
        importance: Importance::Low,
        all_day: false,
    };
    assert_eq!(format_time(&bad_instant, UtcOffset::UTC).as_str(), "--:--");

    let store = i18n_locales::catalog::embedded();
    let en = Translate::new(Arc::clone(&store), Locale::En);
    let zh = Translate::new(store, Locale::ZhCn);
    assert_eq!(
        day_label_text(day25, &en).as_str(),
        "Sunday, October 25, 2026"
    );
    assert_eq!(day_label_text(day25, &zh).as_str(), "2026年10月25日 星期日");

    assert_eq!(
        strip_paragraph_markup("<p align=\"center\">Sign in required.</p>"),
        "Sign in required."
    );
}

proptest! {
    #[test]
    fn prop_invalid_calendar_time_and_date_boundaries(
        bad_month in 13u8..50,
        bad_seconds in 86_400u32..200_000,
    ) {
        let invalid_month_ev = model_all_day(2026, bad_month, 1, "US", "Invalid Month", CalendarImportance::Low);
        let parsed = CalendarSnapshot::from_model(model_calendar(vec![invalid_month_ev]));
        prop_assert_eq!(
            parsed,
            Err(CalendarParseError::InvalidDate {
                year: 2026,
                month: bad_month,
                day: 1,
            })
        );

        let mut invalid_sec_ev = model_timed((2026, 10, 25), (0, 0), "US", "Invalid Sec", CalendarImportance::Low, None);
        invalid_sec_ev.seconds_of_day = Some(bad_seconds);
        prop_assert_eq!(
            CalendarSnapshot::from_model(model_calendar(vec![invalid_sec_ev])),
            Err(CalendarParseError::InvalidTimeOfDay { seconds: bad_seconds })
        );
    }

    #[test]
    fn prop_table_cascading_filter_invariants(
        imp_pick in prop::option::of(0usize..4),
        date_pick in prop::option::of(0usize..2),
        country_pick in prop::option::of(0usize..6),
        offset_hours in -12i8..=14,
    ) {
        let zone = UtcOffset::from_hms(offset_hours, 0, 0).expect("valid offset");
        let snapshot = Arc::new(
            CalendarSnapshot::from_model(model_calendar(sample_diverse_events()))
                .expect("parse sample"),
        );
        let mut table = CalendarTable::default();
        table.rebuild(snapshot, zone);

        let imp = imp_pick.and_then(|i| table.available_importances().get(i).copied());
        table.select_importance(imp, zone);
        let date = date_pick.and_then(|i| table.available_dates().get(i).copied());
        table.select_date(date, zone);
        let country = country_pick.and_then(|i| table.available_countries().get(i).cloned());
        table.select_country(country, zone);

        prop_assert!(table.matched_events() <= table.total_events());
        prop_assert_eq!(table.empty_message_key(), if table.filter().is_all() { "common.no_data" } else { "common.no_matches" });

        table.reset_filter(zone);
        prop_assert!(table.filter().is_all());
        prop_assert_eq!(table.matched_events(), table.total_events());
    }
}

#[test]
fn signed_out_loading_sign_in_grouped_grid_ordering_and_importance_dots() {
    let (mut harness, rig) =
        spawn_widget_harness(Ok(model_calendar(sample_diverse_events())), false);

    assert_contains_text(
        harness.window(),
        "You need to register or log in to use this feature.",
    );
    assert_not_contains_text(harness.window(), "<p");
    assert_not_contains_text(harness.window(), "US Core CPI YoY");
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(60).idle);

    let gate = rig.hold_next_fetch();
    let connecting_label = harness.host.language.text("common.connecting");
    harness.set_account(Some(rig.user_id.as_str()));
    harness.pump_frames(2, 16.6);
    assert_contains_text(harness.window(), connecting_label.as_str());
    assert_not_contains_text(harness.window(), "US Core CPI YoY");
    assert_no_visible_text_overlap(harness.window());
    gate.notify_one();

    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("US Core CPI YoY"))
    });

    assert_contains_text(harness.window(), "Importance");
    assert_contains_text(harness.window(), "Time");
    assert_contains_text(harness.window(), "Country");
    assert_contains_text(harness.window(), "Name");
    assert_contains_text(harness.window(), "Actual");
    assert_contains_text(harness.window(), "Forecast");
    assert_contains_text(harness.window(), "Previous");
    assert_contains_text(harness.window(), "Sunday, October 25, 2026");
    assert_contains_text(harness.window(), "Monday, October 26, 2026");
    assert_contains_text(harness.window(), "09:00");
    assert_contains_text(harness.window(), "13:30");
    assert_contains_text(harness.window(), "15:00");
    assert_contains_text(harness.window(), "01:00");
    assert_contains_text(harness.window(), "DE Ifo Business Climate");
    assert_contains_text(harness.window(), "US Core CPI YoY");
    assert_contains_text(harness.window(), "3.2%");
    assert_contains_text(harness.window(), "3.1%");
    assert_contains_text(harness.window(), "3.0%");
    assert_contains_text(harness.window(), "--");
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

    assert_has_a11y_role(harness.window(), accesskit::Role::Grid, "Economic Calendar");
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
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Reset");

    for (label, expected_dots) in [
        ("High", 3_usize),
        ("Medium", 2),
        ("Low", 1),
        ("Unspecified", 0),
    ] {
        let cell = find_node_by_a11y(harness.window(), accesskit::Role::Cell, label)
            .unwrap_or_else(|| panic!("expected importance cell for {label}"));
        let dot_count = harness.window().children(cell.id).len();
        assert_eq!(dot_count, expected_dots);
        for dot in harness.window().children(cell.id) {
            let visual = harness.window().visual_style(dot).expect("dot visual");
            assert_eq!(visual.backdrop_blur, LogicalPx::ZERO);
        }
    }

    for node in harness.dom_nodes() {
        if node.a11y_role == Some(accesskit::Role::Row)
            || node.a11y_role == Some(accesskit::Role::RowHeader)
        {
            let visual = harness.window().visual_style(node.id).expect("row visual");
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
        spawn_widget_harness(Ok(model_calendar(sample_diverse_events())), true);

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
    for idx in 0..60_i16 {
        let day = (25 + (idx / 20)) as u8;
        let minute = ((idx % 20) * 3) as u32;
        let hour = (8 + (idx % 10)) as u32;
        events.push(model_timed(
            (2026, 10, day),
            (hour, minute),
            if idx % 2 == 0 { "US" } else { "EU" },
            &format!("Macro Release #{idx:02}"),
            CalendarImportance::Medium,
            None,
        ));
    }
    let (mut harness, _rig) = spawn_widget_harness(Ok(model_calendar(events)), true);

    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Macro Release #00"))
    });
    assert!(harness.pump_until_idle(120).idle);
    assert_not_contains_text(harness.window(), "Macro Release #59");

    let grid = find_node_by_a11y(harness.window(), accesskit::Role::Grid, "Economic Calendar")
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
    assert_eq!(
        find_node_by_a11y(harness.window(), accesskit::Role::Grid, "Economic Calendar")
            .expect("persistent calendar grid")
            .id,
        grid.id
    );

    let grid_body_host = harness
        .window()
        .children(grid.id)
        .into_iter()
        .last()
        .expect("calendar grid body_host");
    let mut thumb_rect = None;
    let mut hit_rect = None;
    for c in harness.window().children(grid_body_host) {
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
    let tr = thumb_rect.expect("economic_calendar 3px thumb");
    let hr = hit_rect.expect("economic_calendar hit target");
    assert!((tr[2] - 3.0).abs() < 0.2, "rest thumb width must be 3px");
    let dx = hr[0] + hr[2] * 0.5;
    let dy = hr[1] + hr[3] * 0.5;
    harness.drag((dx, dy), (dx, dy + 400.0), 6);
    harness.pump_frames(4, 16.6);
    assert_not_contains_text(harness.window(), "Macro Release #00");
    assert_contains_text(harness.window(), "Macro Release #59");
    assert_eq!(
        find_node_by_a11y(harness.window(), accesskit::Role::Grid, "Economic Calendar")
            .expect("persistent calendar grid after thumb drag")
            .id,
        grid.id
    );
    assert!(harness.pump_until_idle(120).idle);
}

#[test]
fn time_zone_switch_rebuckets_midnight_event_and_updates_times() {
    let (mut harness, _rig) =
        spawn_widget_harness(Ok(model_calendar(sample_midnight_boundary_events())), true);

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
fn empty_state_stream_error_entitlement_push_and_retry() {
    let (mut harness, rig) = spawn_widget_harness(Ok(model_calendar(Vec::new())), true);

    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("No data"))
    });
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(120).idle);

    rig.push_calendar(model_calendar(vec![model_timed_with_values(
        (2026, 10, 25),
        (12, 15),
        "EU",
        "EU ECB Rate Decision",
        CalendarImportance::High,
        None,
        Some("3.50%"),
        Some("3.50%"),
        Some("3.75%"),
    )]));
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("EU ECB Rate Decision"))
    });
    assert_contains_text(harness.window(), "3.50%");
    assert_contains_text(harness.window(), "3.75%");

    rig.set_economic_calendar_entitled(false);
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Your current plan does not include this feature"))
    });
    assert_not_contains_text(harness.window(), "EU ECB Rate Decision");

    rig.set_calendar(Err(KytrixError::UpstreamUnavailable));
    rig.set_economic_calendar_entitled(true);
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("The upstream service is temporarily unavailable"))
    });
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Retry");

    rig.set_calendar(Ok(model_calendar(vec![model_timed(
        (2026, 10, 25),
        (14, 0),
        "US",
        "US Nonfarm Payrolls",
        CalendarImportance::High,
        Some("Oct"),
    )])));
    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("US Nonfarm Payrolls"))
    });
    assert_not_contains_text(
        harness.window(),
        "The upstream service is temporarily unavailable",
    );
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(120).idle);
}

#[test]
fn missing_connector_reports_unavailable_and_recovers_when_injected() {
    let mut harness = WidgetHarness::for_widget::<EconomicCalendarWidget>(
        i18n_locales::catalog::embedded(),
        EconomicCalendarConfig,
        |_rt, _services, host| {
            host.account.set(Some(SmolStr::new_static("offline-user")));
        },
    );

    assert_contains_text(
        harness.window(),
        "The economic calendar stream is unavailable",
    );
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Retry");

    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.state.write().calendar = Ok(Some(model_calendar(vec![model_timed(
        (2026, 10, 25),
        (11, 0),
        "US",
        "US Retail Sales",
        CalendarImportance::High,
        None,
    )])));
    harness
        .host
        .services
        .insert::<dyn KytrixDataSource>(hub as Arc<dyn KytrixDataSource>);
    harness.click_a11y(accesskit::Role::Button, "Retry");

    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("US Retail Sales"))
    });
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(120).idle);
}

#[test]
fn locale_dark_light_resize_standard_gates_and_warm_cache_workspace_switch() {
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<EconomicCalendarWidget>()
        .expect("register calendar widget");

    let encoded = VersionedWidgetConfig::encode(&EconomicCalendarConfig).expect("encode");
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
                            widget_id: SmolStr::new(EconomicCalendarWidget::DESCRIPTOR.id.as_str()),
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
            let source = Arc::new(GatedHub::new(Ok(model_calendar(sample_diverse_events()))));
            let user_id = SmolStr::new_static("test-user");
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
        h.visible_texts()
            .iter()
            .any(|t| t.contains("US Core CPI YoY"))
    });

    harness.click_a11y(accesskit::Role::ComboBox, "Importance");
    harness.click_a11y(accesskit::Role::ListBoxOption, "High");
    assert_contains_text(harness.window(), "US Core CPI YoY");
    assert_not_contains_text(harness.window(), "DE Ifo Business Climate");

    harness.set_language(Locale::ZhCn);
    assert_contains_text(harness.window(), "重要性");
    assert_contains_text(harness.window(), "时间");
    assert_contains_text(harness.window(), "国家");
    assert_contains_text(harness.window(), "名称");
    assert_contains_text(harness.window(), "2026年10月25日 星期日");
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "重置");
    assert_no_visible_text_overlap(harness.window());

    harness.resize(420.0, 340.0);
    assert_no_visible_text_overlap(harness.window());
    assert_not_blank(&harness.readback());
    harness.resize(1280.0, 800.0);

    harness.set_language(Locale::En);
    assert_contains_text(harness.window(), "Sunday, October 25, 2026");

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
    assert_not_contains_text(harness.window(), "US Core CPI YoY");

    rig.set_calendar(Err(KytrixError::UpstreamUnavailable));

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
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("The upstream service is temporarily unavailable"))
    });
    assert_contains_text(harness.window(), "US Core CPI YoY");
    assert_contains_text(harness.window(), "JP BoJ Rate Decision");
    assert_not_contains_text(harness.window(), "DE Ifo Business Climate");

    rig.set_calendar(Ok(model_calendar(sample_diverse_events())));
    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(5), |h| {
        find_node_by_a11y(h.window(), accesskit::Role::Button, "Retry").is_none()
    });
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
