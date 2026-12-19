use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use data_core::{download::BoxFuture, stream::DataStream, time::UnixMillis};
use i18n::locale::Locale;
use kytrix_model::{
    domains::{
        CalendarDate, CryptoEtfSnapshot, EconomicCalendarSnapshot,
        FearAndGreedPoint as ModelFearAndGreedPoint,
        FearAndGreedSnapshot as ModelFearAndGreedSnapshot, MarketIndexQuote, MarketIndicesCatalog,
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
use time::UtcOffset;
use tokio::sync::{Notify, watch};
use ui::{
    event::Modifiers,
    headless::HeadlessBackend,
    math::{CornerRadii, LogicalSize, px},
    theme::Theme,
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
use widget_fear_and_greed::{
    config::FearAndGreedConfig,
    model::{
        FearAndGreedDataError, FearAndGreedSnapshot, MISSING_VALUE, SentimentLevel,
        format_observed_timestamp, format_point_date, format_utc_offset, strip_paragraph_markup,
        validate_score,
    },
    ui::band_colors,
    widget::FearAndGreedWidget,
};

const COLLECTED_AT_UTC_0600: i64 = 1_792_821_600_000;
const COLLECTED_AT_UTC_0700: i64 = 1_792_825_200_000;

fn model_point(year: i16, month: u8, day: u8, score: u8) -> ModelFearAndGreedPoint {
    ModelFearAndGreedPoint {
        date: CalendarDate { year, month, day },
        score,
    }
}

fn model_fear_snapshot() -> ModelFearAndGreedSnapshot {
    ModelFearAndGreedSnapshot {
        current: 22,
        yesterday: Some(model_point(2026, 10, 23, 18)),
        last_week: Some(model_point(2026, 10, 17, 45)),
        last_month: Some(model_point(2026, 9, 24, 63)),
        last_year: Some(model_point(2025, 10, 24, 84)),
        yearly_high: Some(model_point(2025, 11, 20, 91)),
        yearly_low: Some(model_point(2026, 4, 15, 11)),
        updated_at_ms: UnixMillis::new(COLLECTED_AT_UTC_0600).expect("valid timestamp"),
    }
}

fn model_greed_snapshot() -> ModelFearAndGreedSnapshot {
    ModelFearAndGreedSnapshot {
        current: 78,
        yesterday: Some(model_point(2026, 10, 23, 68)),
        last_week: Some(model_point(2026, 10, 17, 52)),
        last_month: Some(model_point(2026, 9, 24, 35)),
        last_year: Some(model_point(2025, 10, 24, 15)),
        yearly_high: Some(model_point(2025, 11, 20, 93)),
        yearly_low: Some(model_point(2026, 4, 15, 12)),
        updated_at_ms: UnixMillis::new(COLLECTED_AT_UTC_0700).expect("valid timestamp"),
    }
}

struct GatedHub {
    hub: InMemoryKytrixHub,
    fetch_gate: Mutex<Option<Arc<Notify>>>,
}

impl GatedHub {
    fn new(initial: Result<ModelFearAndGreedSnapshot, KytrixError>) -> Self {
        let hub = InMemoryKytrixHub::new();
        hub.state.write().fear_and_greed = initial.map(Some);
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
        self.hub.subscribe_economic_calendar()
    }

    fn subscribe_fear_and_greed(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<ModelFearAndGreedSnapshot>, KytrixError>> {
        let gate = self
            .fetch_gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        Box::pin(async move {
            if let Some(notify) = gate {
                notify.notified().await;
            }
            self.hub.subscribe_fear_and_greed().await
        })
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
    fn set_index(&self, result: Result<ModelFearAndGreedSnapshot, KytrixError>) {
        self.source.hub.state.write().fear_and_greed = result.map(Some);
    }

    fn push_index(&self, snapshot: ModelFearAndGreedSnapshot) {
        let mut st = self.source.hub.state.write();
        st.fear_and_greed = Ok(Some(snapshot));
        for prod in &st.fear_and_greed_producers {
            let _ = prod.try_push(snapshot);
        }
    }

    fn set_fear_and_greed_entitled(&self, allowed: bool) {
        self.source.hub.set_entitlements(Some(SessionEntitlements {
            revision: 1,
            plan: if allowed {
                PlanCode::Pro
            } else {
                PlanCode::Free
            },
            features: PlanFeatures {
                fear_and_greed: allowed,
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
    initial: Result<ModelFearAndGreedSnapshot, KytrixError>,
    signed_in: bool,
) -> (WidgetHarness, TestRig) {
    let rig_slot: Arc<Mutex<Option<TestRig>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let harness = WidgetHarness::for_widget::<FearAndGreedWidget>(
        i18n_locales::catalog::embedded(),
        FearAndGreedConfig,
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

#[test]
fn model_validation_config_roundtrip_bands_and_formatting() {
    assert_eq!(
        FearAndGreedWidget::DESCRIPTOR.id.as_str(),
        "kytrix.fear_and_greed"
    );
    assert_eq!(
        FearAndGreedWidget::DESCRIPTOR.display_name_key,
        "widget.names.fear_and_greed"
    );
    assert_eq!(
        FearAndGreedWidget::DESCRIPTOR.description_key,
        Some("widget.descriptions.fear_and_greed")
    );
    assert_eq!(
        FearAndGreedWidget::DESCRIPTOR.category,
        WidgetCategory::Macro
    );
    assert_eq!(
        FearAndGreedWidget::DESCRIPTOR.instrument_role,
        InstrumentRole::None
    );

    let encoded = VersionedWidgetConfig::encode(&FearAndGreedConfig).expect("encode config");
    assert_eq!(encoded.schema_version, FearAndGreedConfig::SCHEMA_VERSION);
    assert_eq!(
        encoded.decode::<FearAndGreedConfig>(),
        Some(FearAndGreedConfig)
    );
    let malformed = serde_json::from_str::<VersionedWidgetConfig>(
        r#"{"schema_version":1,"payload":"invalid"}"#,
    )
    .expect("envelope parse");
    assert_eq!(malformed.decode::<FearAndGreedConfig>(), None);
    assert_eq!(
        decode_or_default::<FearAndGreedConfig>(Some(malformed)),
        FearAndGreedConfig
    );
    assert_eq!(
        FearAndGreedConfig::SCHEMA_VERSION,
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
        assert_eq!(validate_score(score), Ok(score));
    }

    for invalid in [101_u8, 180, 255] {
        assert_eq!(
            validate_score(invalid),
            Err(FearAndGreedDataError::ScoreOutOfRange { value: invalid })
        );
    }

    let empty = FearAndGreedSnapshot::from_model(ModelFearAndGreedSnapshot::default())
        .expect("empty parses");
    assert!(empty.is_empty());

    let parsed = FearAndGreedSnapshot::from_model(model_fear_snapshot()).expect("valid snapshot");
    assert!(!parsed.is_empty());
    assert_eq!(parsed.current, 22);
    assert_eq!(parsed.current_level(), SentimentLevel::Fear);

    let mut bad_point = model_fear_snapshot();
    bad_point.yesterday = Some(model_point(2026, 10, 23, 150));
    assert_eq!(
        FearAndGreedSnapshot::from_model(bad_point),
        Err(FearAndGreedDataError::ScoreOutOfRange { value: 150 })
    );

    let theme = Theme::dark();
    let colors = band_colors(&theme);
    for i in 0..colors.len() {
        for j in (i + 1)..colors.len() {
            assert_ne!(colors[i], colors[j]);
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
        format_point_date(CalendarDate {
            year: 2025,
            month: 11,
            day: 20
        }),
        "2025-11-20"
    );
    assert_eq!(
        format_point_date(CalendarDate {
            year: 2026,
            month: 4,
            day: 15
        }),
        "2026-04-15"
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
    fn prop_score_validation_and_sentiment_buckets(score in any::<u8>()) {
        if score <= 100 {
            let valid = validate_score(score).expect("0..=100 must validate");
            prop_assert_eq!(valid, score);
            let level = SentimentLevel::from_score(valid);
            let expected = match valid {
                0..=19 => SentimentLevel::ExtremeFear,
                20..=39 => SentimentLevel::Fear,
                40..=59 => SentimentLevel::Neutral,
                60..=79 => SentimentLevel::Greed,
                _ => SentimentLevel::ExtremeGreed,
            };
            prop_assert_eq!(level, expected);
        } else {
            prop_assert_eq!(
                validate_score(score),
                Err(FearAndGreedDataError::ScoreOutOfRange { value: score })
            );
        }
    }

    #[test]
    fn prop_utc_offset_and_observed_timestamp_format(hours in -12i8..=14) {
        let offset = UtcOffset::from_hms(hours, 0, 0).expect("valid offset");
        let tz = format_utc_offset(offset);
        if hours == 0 {
            prop_assert_eq!(tz.as_str(), "UTC");
        } else {
            prop_assert!(tz.starts_with("UTC+") || tz.starts_with("UTC-"));
        }
        let formatted = format_observed_timestamp(COLLECTED_AT_UTC_0600, offset);
        prop_assert_eq!(formatted.len(), 16);
    }
}

#[test]
fn signed_out_loading_sign_in_live_gauge_manual_refresh_info_toggles_and_pixel_change() {
    let (mut harness, rig) = spawn_widget_harness(Ok(model_fear_snapshot()), false);

    assert_contains_text(
        harness.window(),
        "You need to register or log in to use this feature.",
    );
    assert_not_contains_text(harness.window(), "<p");
    assert_not_contains_text(harness.window(), "Historical Values");
    assert_no_visible_text_overlap(harness.window());
    let idle_signed_out = harness.pump_until_idle(60);
    assert!(idle_signed_out.idle);

    let gate = rig.hold_next_fetch();
    let connecting_label = harness.host.language.text("common.connecting");
    harness.set_account(Some(rig.user_id.as_str()));
    harness.pump_frames(2, 16.6);
    assert_contains_text(harness.window(), connecting_label.as_str());
    assert_not_contains_text(harness.window(), "Historical Values");
    assert_no_visible_text_overlap(harness.window());
    gate.notify_one();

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
        "Fear & Greed Index",
    );
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Meter,
        "Fear & Greed Index",
    );
    assert_has_a11y_role(harness.window(), accesskit::Role::Status, "Fear");
    let theme = Theme::dark();
    let status_badge = find_node_by_a11y(harness.window(), accesskit::Role::Status, "Fear")
        .expect("hero sentiment status badge");
    let status_vis = harness
        .window()
        .visual_style(status_badge.id)
        .expect("hero sentiment status badge visual style");
    assert_eq!(
        status_vis.corner_radius,
        CornerRadii::all(theme.radius.base)
    );

    let yesterday_label =
        find_node_by_text(harness.window(), "Yesterday").expect("yesterday label");
    let yesterday_row = harness
        .window()
        .parent(yesterday_label.id)
        .expect("yesterday row");
    let yesterday_right = harness.window().children(yesterday_row)[1];
    let dot_node = harness.window().children(yesterday_right)[0];
    let dot_rect = harness.rect_of(dot_node);
    assert!((dot_rect.size.width.value() - 7.0).abs() < 0.5);
    assert!((dot_rect.size.height.value() - 7.0).abs() < 0.5);
    let dot_vis = harness
        .window()
        .visual_style(dot_node)
        .expect("circular dot visual style");
    assert_eq!(dot_vis.corner_radius, CornerRadii::all(theme.radius.pill));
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
        "Fear & Greed Index",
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

    rig.push_index(model_greed_snapshot());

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
        "Fear & Greed Index",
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
    let mut extreme_greed = model_greed_snapshot();
    extreme_greed.current = 92;
    rig.push_index(extreme_greed);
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
fn empty_state_validation_errors_stream_errors_missing_rows_and_retry_recovery() {
    let empty_model = ModelFearAndGreedSnapshot {
        current: 50,
        updated_at_ms: UnixMillis::ZERO,
        ..ModelFearAndGreedSnapshot::default()
    };
    let (mut harness, rig) = spawn_widget_harness(Ok(empty_model), true);

    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("No data"))
    });
    assert_has_a11y_role(harness.window(), accesskit::Role::Status, "No data");
    assert_no_visible_text_overlap(harness.window());

    harness.set_language(Locale::ZhCn);
    assert_contains_text(harness.window(), "暂无数据");
    harness.set_language(Locale::En);
    assert_contains_text(harness.window(), "No data");

    let invalid_over_100 = ModelFearAndGreedSnapshot {
        current: 101,
        updated_at_ms: UnixMillis::new(COLLECTED_AT_UTC_0600).expect("ts"),
        ..ModelFearAndGreedSnapshot::default()
    };
    rig.push_index(invalid_over_100);
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("invalid score: 101"))
    });
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Retry");
    assert_no_visible_text_overlap(harness.window());

    let invalid_255 = ModelFearAndGreedSnapshot {
        current: 255,
        updated_at_ms: UnixMillis::new(COLLECTED_AT_UTC_0600).expect("ts"),
        ..ModelFearAndGreedSnapshot::default()
    };
    rig.set_index(Ok(invalid_255));
    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("invalid score: 255"))
    });

    rig.set_index(Err(KytrixError::UpstreamUnavailable));
    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("The upstream service is temporarily unavailable"))
    });

    let current_only = ModelFearAndGreedSnapshot {
        current: 46,
        updated_at_ms: UnixMillis::new(COLLECTED_AT_UTC_0600).expect("ts"),
        ..ModelFearAndGreedSnapshot::default()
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

    let mut invalid_point = model_fear_snapshot();
    invalid_point.last_week = Some(model_point(2026, 10, 17, 180));
    rig.push_index(invalid_point);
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

    rig.set_index(Ok(model_fear_snapshot()));
    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t == "22")
    });
    assert_not_contains_text(harness.window(), "invalid score: 180");

    rig.set_fear_and_greed_entitled(false);
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Your current plan does not include this feature"))
    });
    assert_not_contains_text(harness.window(), "Historical Values");

    rig.set_fear_and_greed_entitled(true);
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t == "22")
    });

    let idle = harness.pump_until_idle(120);
    assert!(idle.idle);
}

#[test]
fn timezone_locale_warm_cache_resize_and_standard_ui_gates() {
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<FearAndGreedWidget>()
        .expect("register fear_and_greed");

    let ws_a = WorkspaceId::generate();
    let ws_b = WorkspaceId::generate();
    let pane_a = PaneId::generate();
    let encoded_cfg = VersionedWidgetConfig::encode(&FearAndGreedConfig).expect("encode config");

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
                            widget_id: SmolStr::new_static("kytrix.fear_and_greed"),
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
            let source = Arc::new(GatedHub::new(Ok(model_fear_snapshot())));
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
        h.visible_texts().iter().any(|t| t == "22")
    });
    assert_contains_text(harness.window(), "Yearly High (2025-11-20)");
    assert_contains_text(harness.window(), "Time · 2026-10-24 06:00");
    assert_contains_text(harness.window(), "UTC");

    harness.set_time_zone(UtcOffset::from_hms(8, 0, 0).expect("utc+8"));
    assert_contains_text(harness.window(), "Yearly High (2025-11-20)");
    assert_contains_text(harness.window(), "Time · 2026-10-24 14:00");
    assert_contains_text(harness.window(), "UTC+08:00");
    assert_not_contains_text(harness.window(), "2026-10-24 06:00");

    harness.set_time_zone(UtcOffset::from_hms(-5, 0, 0).expect("utc-5"));
    assert_contains_text(harness.window(), "Yearly High (2025-11-20)");
    assert_contains_text(harness.window(), "Time · 2026-10-24 01:00");
    assert_contains_text(harness.window(), "UTC-05:00");

    harness.set_time_zone(UtcOffset::UTC);
    assert_contains_text(harness.window(), "Time · 2026-10-24 06:00");

    harness.set_language(Locale::ZhCn);
    assert_contains_text(harness.window(), "恐惧");
    assert_contains_text(harness.window(), "历史数据");
    assert_contains_text(harness.window(), "昨天");
    assert_contains_text(harness.window(), "上周");
    assert_contains_text(harness.window(), "上月");
    assert_contains_text(harness.window(), "去年");
    assert_contains_text(harness.window(), "年度最高与最低值");
    assert_contains_text(harness.window(), "年度最高值（2025-11-20）");
    assert_contains_text(harness.window(), "年度最低值（2026-04-15）");
    assert_no_visible_text_overlap(harness.window());

    harness.resize(420.0, 340.0);
    harness.pump_frames(3, 16.6);
    let scroll_node =
        find_node_by_a11y(harness.window(), accesskit::Role::ScrollView, "scroll area")
            .expect("scroll area");
    let scroll_outer = harness
        .window()
        .parent(scroll_node.id)
        .expect("scroll area outer");
    let mut thumb_rect = None;
    let mut hit_rect = None;
    for c in harness.window().children(scroll_outer) {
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
    let tr = thumb_rect.expect("fear and greed floating 3px thumb");
    let hr = hit_rect.expect("fear and greed floating hit target");
    assert!((tr[2] - 3.0).abs() < 0.2, "rest thumb width must be 3px");
    let dx = hr[0] + hr[2] * 0.5;
    let dy = hr[1] + hr[3] * 0.5;
    harness.drag((dx, dy), (dx, dy + 60.0), 4);
    harness.pump_frames(3, 16.6);
    assert!(harness.window().scroll_offset(scroll_node.id).y.value() > 0.0);
    harness.wheel_px(210.0, 200.0, 0.0, -400.0, Modifiers::empty());
    assert!(
        harness
            .window()
            .scroll_offset(scroll_node.id)
            .y
            .value()
            .abs()
            < 0.5
    );
    assert_no_visible_text_overlap(harness.window());
    assert_not_blank(&harness.readback());
    harness.resize(1280.0, 800.0);

    harness.set_language(Locale::En);
    assert_contains_text(harness.window(), "Historical Values");
    assert_contains_text(harness.window(), "Yearly High (2025-11-20)");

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
    assert_not_contains_text(harness.window(), "Historical Values");

    rig.set_index(Err(KytrixError::UpstreamUnavailable));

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
    assert_contains_text(harness.window(), "22");
    assert_contains_text(harness.window(), "Fear");
    assert_contains_text(harness.window(), "Yearly High (2025-11-20)");

    rig.set_index(Ok(model_fear_snapshot()));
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
    let mut harness = WidgetHarness::for_widget::<FearAndGreedWidget>(
        i18n_locales::catalog::embedded(),
        FearAndGreedConfig,
        |_rt, _services, host| {
            host.account.set(Some(SmolStr::new_static("offline-user")));
        },
    );

    assert_contains_text(
        harness.window(),
        "The fear and greed service did not accept the refresh request",
    );
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Retry");

    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.state.write().fear_and_greed = Ok(Some(model_greed_snapshot()));
    harness
        .host
        .services
        .insert::<dyn KytrixDataSource>(hub as Arc<dyn KytrixDataSource>);
    harness.click_a11y(accesskit::Role::Button, "Retry");

    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t == "78")
    });
    assert_contains_text(harness.window(), "Greed");
    assert_no_visible_text_overlap(harness.window());
    let idle = harness.pump_until_idle(120);
    assert!(idle.idle);
}
