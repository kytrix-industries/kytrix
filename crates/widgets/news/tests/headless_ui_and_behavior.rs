use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use app_config::{
    widget::{VersionedWidgetConfig, WidgetConfigSchemaVersion},
    workspace::{
        PaneContentSpec, PaneSpec, WORKSPACES_SCHEMA_VERSION, WorkspaceEntry, WorkspaceId,
        WorkspaceLayout, WorkspacesDocument,
    },
};
use i18n::language::codes::LanguageCode;
use kytrix_proto::{event as proto_event, types::v1 as proto_types};
use kytrix_service_provider::{
    auth::constants::ACCOUNT_ORIGIN,
    service::{
        connector::KytrixServiceConnector,
        engine::{ErrorCode, NewsEvent, NewsKind},
        fake_server::{FakeKytrixServer, FakeServiceState},
    },
};
use news::{
    DefaultNewsSoundPlayer, MAX_NEWS_ITEMS, NewsCategory, NewsConfig, NewsError, NewsFeed,
    NewsSoundPlayer, NewsSoundPlayerHandle, NewsWidget, SOUND_THROTTLE_INTERVAL, SoundThrottle,
    extract_first_url, format_timestamp, sound_toggle_icon, strip_paragraph_markup,
};
use smol_str::SmolStr;
use time::UtcOffset;
use ui_core::{
    event::Modifiers,
    headless::HeadlessBackend,
    math::{LogicalSize, px},
};
use ui_kit::{
    kit::IconName,
    theme::{Appearance, Theme},
};
use widget::{
    prelude::*,
    test_support::{
        WidgetTestHarness, assert_contained_within, assert_contains_text, assert_has_a11y_role,
        assert_no_visible_text_overlap, assert_non_zero_area, assert_not_blank,
        assert_not_contains_text, assert_region_changed, assert_region_non_uniform,
        find_node_by_a11y, find_node_by_text,
    },
};

const BASE_TIMESTAMP_MS: i64 = 1_700_000_000_000;

#[derive(Default)]
struct SpySoundPlayer {
    plays: AtomicUsize,
}

impl SpySoundPlayer {
    fn count(&self) -> usize {
        self.plays.load(Ordering::SeqCst)
    }
}

impl NewsSoundPlayer for SpySoundPlayer {
    fn play(&self) {
        self.plays.fetch_add(1, Ordering::SeqCst);
    }
}

struct TestRig {
    server: Arc<FakeKytrixServer>,
    user_id: SmolStr,
    sound: Arc<SpySoundPlayer>,
}

impl TestRig {
    fn set_subscribe_error(&self, error: Option<ErrorCode>) {
        self.server
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .subscribe_error = error;
    }

    fn push_news(
        &self,
        timestamp: i64,
        kind: proto_types::NewsKind,
        title: Option<&str>,
        content: &str,
    ) {
        self.server
            .push_event(proto_event::Event::News(proto_types::News {
                timestamp,
                title: title.map(ToOwned::to_owned),
                content: content.to_owned(),
                kind: kind as i32,
            }));
    }
}

fn spawn_widget_harness(
    config: NewsConfig,
    subscribe_error: Option<ErrorCode>,
    signed_in: bool,
) -> (WidgetTestHarness, TestRig) {
    let rig_slot: Arc<Mutex<Option<TestRig>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let harness = WidgetTestHarness::for_widget::<NewsWidget>(config, move |rt, services, host| {
        let state = FakeServiceState {
            subscribe_error,
            ..FakeServiceState::default()
        };
        let server = Arc::new(FakeKytrixServer::spawn_on(rt, state));
        let (connector, user_id) =
            KytrixServiceConnector::spawn_for_test_server(rt, server.url.clone());
        let sound = Arc::new(SpySoundPlayer::default());
        services.insert(Arc::new(connector));
        services.insert(Arc::new(NewsSoundPlayerHandle::from_arc(
            Arc::clone(&sound) as Arc<dyn NewsSoundPlayer>,
        )));
        if signed_in {
            host.account.set(Some(user_id.clone()));
        }
        *rig_init.lock().expect("rig slot") = Some(TestRig {
            server,
            user_id,
            sound,
        });
    });
    let rig = rig_slot
        .lock()
        .expect("rig slot")
        .take()
        .expect("test rig initialized");
    (harness, rig)
}

fn a11y_value_of(
    window: &ui_core::app::Window,
    role: accesskit::Role,
    label_needle: &str,
) -> Option<SmolStr> {
    let node = find_node_by_a11y(window, role, label_needle)?;
    window
        .tree
        .rare(node.id)
        .and_then(|rare| rare.a11y_value.clone())
}

fn wait_for_empty_active(harness: &mut WidgetTestHarness) {
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("No data"))
    });
}

#[test]
fn descriptor_config_model_throttle_timestamp_and_audio_invariants() {
    assert_eq!(NewsWidget::DESCRIPTOR.id.as_str(), "kytrix.news");
    assert_eq!(NewsWidget::DESCRIPTOR.display_name_key, "widget.names.news");
    assert_eq!(
        NewsWidget::DESCRIPTOR.description_key,
        Some("widget.descriptions.news")
    );
    assert_eq!(
        NewsWidget::DESCRIPTOR.category,
        WidgetCategory::Intelligence
    );
    assert_eq!(NewsWidget::DESCRIPTOR.icon, IconName::Bell);
    assert_eq!(NewsWidget::DESCRIPTOR.instrument_role, InstrumentRole::None);

    let default_cfg = NewsConfig::default();
    assert!(default_cfg.sound);
    let encoded = VersionedWidgetConfig::encode(&default_cfg).expect("encode default config");
    assert_eq!(encoded.schema_version(), WidgetConfigSchemaVersion::V1);
    assert_eq!(encoded.decode::<NewsConfig>(), default_cfg);

    let muted_cfg = NewsConfig { sound: false };
    let encoded_muted = VersionedWidgetConfig::encode(&muted_cfg).expect("encode muted config");
    assert_eq!(encoded_muted.decode::<NewsConfig>(), muted_cfg);

    let empty_obj =
        serde_json::from_str::<NewsConfig>("{}").expect("empty object uses sound default");
    assert!(empty_obj.sound);

    let malformed = serde_json::from_str::<VersionedWidgetConfig>(
        r#"{"schema_version":1,"payload":"corrupt"}"#,
    )
    .expect("envelope parses");
    assert_eq!(malformed.decode::<NewsConfig>(), NewsConfig::default());

    assert_eq!(sound_toggle_icon(true), IconName::VolumeOn);
    assert_eq!(sound_toggle_icon(false), IconName::VolumeOff);
    assert_eq!(SOUND_THROTTLE_INTERVAL, Duration::from_secs(10));

    let started = Instant::now();
    let mut throttle = SoundThrottle::new();
    assert!(throttle.allows(started));
    assert!(!throttle.allows(started + Duration::from_secs(9) + Duration::from_millis(999)));
    assert!(throttle.allows(started + Duration::from_secs(10)));
    throttle.reset();
    assert!(throttle.allows(started));

    let default_player = DefaultNewsSoundPlayer::new();
    let _ = &default_player as &dyn NewsSoundPlayer;

    let mut feed = NewsFeed::new();
    for ts in 0..(MAX_NEWS_ITEMS as i64 + 10) {
        assert!(feed.push(NewsEvent {
            timestamp: ts,
            title: Some(SmolStr::new(format!("Title {ts}"))),
            content: SmolStr::new(format!("Body {ts}")),
            category: NewsKind::General,
        }));
    }
    assert_eq!(feed.len(), MAX_NEWS_ITEMS);
    assert_eq!(feed.items()[0].timestamp, MAX_NEWS_ITEMS as i64 + 9);
    assert_eq!(feed.items()[MAX_NEWS_ITEMS - 1].timestamp, 10);
    assert!(!feed.push(NewsEvent {
        timestamp: 5,
        title: None,
        content: SmolStr::new_static("Stale"),
        category: NewsKind::Crypto,
    }));

    let mut tied = NewsFeed::new();
    tied.push(NewsEvent {
        timestamp: 100,
        title: None,
        content: SmolStr::new_static("First"),
        category: NewsKind::General,
    });
    tied.push(NewsEvent {
        timestamp: 100,
        title: None,
        content: SmolStr::new_static("Second"),
        category: NewsKind::Political,
    });
    assert_eq!(tied.len(), 2);
    assert_eq!(tied.items()[0].content.as_str(), "Second");
    assert_eq!(tied.items()[0].category, NewsCategory::Political);

    assert_eq!(
        format_timestamp(BASE_TIMESTAMP_MS, UtcOffset::UTC).as_str(),
        "2023-11-14 22:13:20"
    );
    assert_eq!(
        format_timestamp(
            BASE_TIMESTAMP_MS,
            UtcOffset::from_hms(8, 0, 0).expect("utc+8")
        )
        .as_str(),
        "2023-11-15 06:13:20"
    );
    assert_eq!(format_timestamp(i64::MAX, UtcOffset::UTC).as_str(), "--");

    assert_eq!(
        extract_first_url("Read more at https://kytrix.xyz/news/42. Thanks!").as_deref(),
        Some("https://kytrix.xyz/news/42")
    );
    assert_eq!(extract_first_url("Plain headline without url"), None);
    assert_eq!(
        strip_paragraph_markup("<p align=\"center\">Sign in</p>").as_str(),
        "Sign in"
    );
    assert_eq!(
        NewsError::EntitlementRequired.code(),
        "entitlement_required"
    );
    assert_eq!(NewsError::Unavailable.code(), "unavailable");
    let _ = Theme::dark();

    #[cfg(feature = "audio")]
    {
        let (channels, sample_rate, samples) = news::sound::synthesize_chime_samples();
        assert_eq!(channels.get(), 2);
        assert_eq!(sample_rate.get(), 44_100);
        assert!(!samples.is_empty());
        assert!(samples.iter().all(|s| s.is_finite()));
        assert!(news::sound::decode_wav_samples(b"invalid wav").is_err());
    }
}

#[test]
fn signed_out_sign_in_silent_initial_snapshot_categories_timezone_and_link_open() {
    let (mut harness, rig) = spawn_widget_harness(NewsConfig::default(), None, false);

    assert_contains_text(
        harness.window(),
        "You need to register or log in to use this feature.",
    );
    assert_not_contains_text(harness.window(), "<p");
    assert_no_visible_text_overlap(harness.window());
    assert_eq!(rig.sound.count(), 0);
    assert!(harness.pump_until_idle(60).idle);

    harness.set_account(Some(rig.user_id.as_str()));
    wait_for_empty_active(&mut harness);
    assert_eq!(rig.sound.count(), 0);

    rig.push_news(
        BASE_TIMESTAMP_MS,
        proto_types::NewsKind::General,
        Some("Global Macro Update"),
        "Central bank policy minutes released today.",
    );
    rig.push_news(
        BASE_TIMESTAMP_MS + 60_000,
        proto_types::NewsKind::Crypto,
        Some("Spot ETF Inflows"),
        "Full breakdown available at https://kytrix.xyz/report/etf.",
    );
    rig.push_news(
        BASE_TIMESTAMP_MS + 120_000,
        proto_types::NewsKind::Political,
        Some("Trade Summit Statement"),
        "Ministers concluded talks with a joint communique.",
    );

    harness.pump_until(Duration::from_secs(5), |h| {
        let texts = h.visible_texts();
        texts.iter().any(|t| t.contains("Global Macro Update"))
            && texts.iter().any(|t| t.contains("Spot ETF Inflows"))
            && texts.iter().any(|t| t.contains("Trade Summit Statement"))
    });

    assert_eq!(rig.sound.count(), 0);
    assert_contains_text(harness.window(), "General");
    assert_contains_text(harness.window(), "Crypto");
    assert_contains_text(harness.window(), "Political");
    assert_contains_text(harness.window(), "2023-11-14 22:13:20");
    assert_contains_text(harness.window(), "2023-11-14 22:14:20");
    assert_contains_text(harness.window(), "2023-11-14 22:15:20");
    assert_not_contains_text(harness.window(), "No data");

    let political_node =
        find_node_by_text(harness.window(), "Trade Summit Statement").expect("political title");
    let crypto_node =
        find_node_by_text(harness.window(), "Spot ETF Inflows").expect("crypto title");
    let general_node =
        find_node_by_text(harness.window(), "Global Macro Update").expect("general title");
    assert!(political_node.y < crypto_node.y);
    assert!(crypto_node.y < general_node.y);

    assert_has_a11y_role(harness.window(), accesskit::Role::Region, "News");
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::List,
        "Scroll the news feed vertically",
    );
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::ListItem,
        "Political news at 2023-11-14 22:15:20",
    );
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Button,
        "Mute notification sound",
    );
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Link,
        "https://kytrix.xyz/report/etf",
    );

    let region =
        find_node_by_a11y(harness.window(), accesskit::Role::Region, "News").expect("news region");
    assert_non_zero_area(harness.window(), region.id);
    let pane = harness
        .manager
        .stage()
        .pane_container(&harness.primary_pane)
        .expect("pane container");
    assert_contained_within(harness.window(), region.id, pane, 2.0);
    assert_no_visible_text_overlap(harness.window());

    harness.spy.clear_open_urls();
    harness.click_a11y(accesskit::Role::Link, "https://kytrix.xyz/report/etf");
    assert_eq!(
        harness.spy.open_urls(),
        vec![SmolStr::new_static("https://kytrix.xyz/report/etf")]
    );

    harness.set_time_zone(UtcOffset::from_hms(8, 0, 0).expect("utc+8"));
    assert_contains_text(harness.window(), "2023-11-15 06:13:20");
    assert_contains_text(harness.window(), "2023-11-15 06:14:20");
    assert_contains_text(harness.window(), "2023-11-15 06:15:20");
    assert_no_visible_text_overlap(harness.window());

    harness.set_time_zone(UtcOffset::UTC);
    assert_contains_text(harness.window(), "2023-11-14 22:13:20");

    harness.set_language(LanguageCode::ZhCn);
    assert_contains_text(harness.window(), "新闻");
    assert_contains_text(harness.window(), "综合");
    assert_contains_text(harness.window(), "加密货币");
    assert_contains_text(harness.window(), "政治");
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "禁止提示音");
    assert_has_a11y_role(harness.window(), accesskit::Role::List, "垂直滚动新闻列表");
    assert_no_visible_text_overlap(harness.window());

    harness.set_language(LanguageCode::En);
    assert_contains_text(harness.window(), "General");
    assert_contains_text(harness.window(), "Crypto");
    assert_contains_text(harness.window(), "Political");
    assert!(harness.pump_until_idle(60).idle);
}

#[test]
fn live_sound_throttle_mute_toggle_fifty_item_cap_and_virtual_wheel_scroll() {
    let (mut harness, rig) = spawn_widget_harness(NewsConfig::default(), None, true);
    wait_for_empty_active(&mut harness);

    rig.push_news(
        BASE_TIMESTAMP_MS,
        proto_types::NewsKind::General,
        Some("Initial Seed Headline"),
        "Initial baseline feed entry.",
    );
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Initial Seed Headline"))
    });
    assert_eq!(rig.sound.count(), 0);
    assert!(harness.pump_until_idle(60).idle);

    let region =
        find_node_by_a11y(harness.window(), accesskit::Role::Region, "News").expect("news region");
    let body_rect = harness.rect_of(region.id);
    let img_before_live = harness.readback();
    assert_not_blank(&img_before_live);
    assert_region_non_uniform(&img_before_live, body_rect);

    rig.push_news(
        BASE_TIMESTAMP_MS + 10_000,
        proto_types::NewsKind::Crypto,
        Some("Breaking Live Alert One"),
        "First live pushed news item triggers chime.",
    );
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Breaking Live Alert One"))
    });
    assert_eq!(rig.sound.count(), 1);

    rig.push_news(
        BASE_TIMESTAMP_MS - 10_000,
        proto_types::NewsKind::General,
        Some("Older Backfill Entry"),
        "Inserted below the lead item and never chimes.",
    );
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Older Backfill Entry"))
    });
    assert_eq!(rig.sound.count(), 1);

    rig.push_news(
        BASE_TIMESTAMP_MS + 20_000,
        proto_types::NewsKind::Political,
        Some("Breaking Live Alert Two"),
        "Second live item within ten seconds is throttled.",
    );
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Breaking Live Alert Two"))
    });
    assert_eq!(rig.sound.count(), 1);
    assert!(harness.pump_until_idle(90).idle);

    let img_after_live = harness.readback();
    assert_region_changed(&img_before_live, &img_after_live, body_rect, 0.01);
    let top_band = ui_core::math::LogicalRect::new(
        body_rect.origin.x,
        body_rect.origin.y,
        body_rect.size.width,
        px(240.0),
    );
    assert_region_changed(&img_before_live, &img_after_live, top_band, 0.03);

    let sound_btn = find_node_by_a11y(
        harness.window(),
        accesskit::Role::Button,
        "Mute notification sound",
    )
    .expect("sound toggle button");
    let sound_btn_rect = harness.rect_of(sound_btn.id);
    assert_eq!(
        a11y_value_of(
            harness.window(),
            accesskit::Role::Button,
            "Mute notification sound"
        )
        .as_deref(),
        Some("on")
    );
    let img_sound_on = harness.readback();

    harness.click_a11y(accesskit::Role::Button, "Mute notification sound");
    assert!(harness.pump_until_idle(60).idle);
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Button,
        "Unmute notification sound",
    );
    assert_eq!(
        a11y_value_of(
            harness.window(),
            accesskit::Role::Button,
            "Unmute notification sound"
        )
        .as_deref(),
        Some("off")
    );
    let img_sound_off = harness.readback();
    assert_region_changed(&img_sound_on, &img_sound_off, sound_btn_rect, 0.02);

    let saved_doc = harness
        .spy
        .last_saved_document()
        .expect("toggling sound marks config dirty and saves document");
    let saved_cfg = match &saved_doc.entries[0].layout {
        WorkspaceLayout::Pane { pane } => match &pane.content {
            PaneContentSpec::Widget { config, .. } => config
                .clone()
                .expect("encoded widget config")
                .decode::<NewsConfig>(),
            _ => panic!("expected widget pane"),
        },
        _ => panic!("expected single pane layout"),
    };
    assert_eq!(saved_cfg, NewsConfig { sound: false });

    for idx in 1..=55_i64 {
        rig.push_news(
            BASE_TIMESTAMP_MS + 100_000 + idx * 1_000,
            match idx % 3 {
                0 => proto_types::NewsKind::General,
                1 => proto_types::NewsKind::Crypto,
                _ => proto_types::NewsKind::Political,
            },
            Some(&format!("Feed Item {idx:02}")),
            &format!("Chronological payload number {idx:02}."),
        );
    }

    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("Feed Item 55"))
    });
    assert_eq!(rig.sound.count(), 1);

    let newest = find_node_by_text(harness.window(), "Feed Item 55").expect("newest item 55");
    let second_newest =
        find_node_by_text(harness.window(), "Feed Item 54").expect("second newest item 54");
    assert!(newest.y < second_newest.y);
    assert_not_contains_text(harness.window(), "Feed Item 06");
    assert_not_contains_text(harness.window(), "Feed Item 05");

    let list_node = find_node_by_a11y(
        harness.window(),
        accesskit::Role::List,
        "Scroll the news feed vertically",
    )
    .expect("virtual list");
    let cx = list_node.x + list_node.width * 0.5;
    let cy = list_node.y + list_node.height * 0.5;
    harness.wheel_px(cx, cy, 0.0, -5000.0, Modifiers::empty());
    harness.pump_frames(3, 16.6);

    assert_contains_text(harness.window(), "Feed Item 06");
    assert_not_contains_text(harness.window(), "Feed Item 05");
    assert_not_contains_text(harness.window(), "Feed Item 55");
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(60).idle);
}

#[test]
fn muted_config_suppresses_live_sound_until_unmuted() {
    let (mut harness, rig) = spawn_widget_harness(NewsConfig { sound: false }, None, true);
    wait_for_empty_active(&mut harness);
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Button,
        "Unmute notification sound",
    );

    rig.push_news(
        BASE_TIMESTAMP_MS,
        proto_types::NewsKind::General,
        Some("Muted Seed"),
        "Initial snapshot while muted.",
    );
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("Muted Seed"))
    });
    assert_eq!(rig.sound.count(), 0);

    rig.push_news(
        BASE_TIMESTAMP_MS + 10_000,
        proto_types::NewsKind::Crypto,
        Some("Muted Live Item"),
        "Must stay silent while muted.",
    );
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Muted Live Item"))
    });
    assert_eq!(rig.sound.count(), 0);

    harness.click_a11y(accesskit::Role::Button, "Unmute notification sound");
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Button,
        "Mute notification sound",
    );

    harness.set_reduce_motion(true);
    rig.push_news(
        BASE_TIMESTAMP_MS + 20_000,
        proto_types::NewsKind::Political,
        Some("Unmuted Live Item"),
        "Chimes after unmuting.",
    );
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Unmuted Live Item"))
    });
    assert_eq!(rig.sound.count(), 1);
    assert!(harness.pump_until_idle(5).idle);
}

#[test]
fn entitlement_view_plans_rpc_error_retry_and_empty_state() {
    let (mut harness, rig) = spawn_widget_harness(
        NewsConfig::default(),
        Some(ErrorCode::EntitlementRequired),
        true,
    );

    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("News access requires an active subscription"))
    });
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "View plans");
    assert_no_visible_text_overlap(harness.window());

    harness.spy.clear_open_urls();
    harness.click_a11y(accesskit::Role::Button, "View plans");
    assert_eq!(
        harness.spy.open_urls(),
        vec![SmolStr::new_static(ACCOUNT_ORIGIN)]
    );

    harness.set_account(None);
    assert_contains_text(
        harness.window(),
        "You need to register or log in to use this feature.",
    );

    rig.set_subscribe_error(Some(ErrorCode::UpstreamUnavailable));
    harness.set_account(Some(rig.user_id.as_str()));
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("The upstream service is unavailable"))
    });
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Retry");
    assert_no_visible_text_overlap(harness.window());

    rig.set_subscribe_error(None);
    harness.click_a11y(accesskit::Role::Button, "Retry");
    wait_for_empty_active(&mut harness);
    assert_contains_text(harness.window(), "No data");
    assert_not_contains_text(harness.window(), "upstream service is unavailable");
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(60).idle);
}

#[test]
fn missing_connector_reports_error_and_recovers_on_retry() {
    let mut harness = WidgetTestHarness::for_widget::<NewsWidget>(
        NewsConfig::default(),
        |_rt, _services, host| {
            host.account.set(Some(SmolStr::new_static(
                "11111111-1111-4111-8111-111111111111",
            )));
        },
    );

    assert_contains_text(harness.window(), "The Kytrix service connector is closed");
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Retry");
    assert_no_visible_text_overlap(harness.window());

    let server = FakeKytrixServer::spawn_on(harness.runtime.handle(), FakeServiceState::default());
    let (connector, _) =
        KytrixServiceConnector::spawn_for_test_server(harness.runtime.handle(), server.url.clone());
    harness.host.services.insert(Arc::new(connector));
    harness.click_a11y(accesskit::Role::Button, "Retry");

    wait_for_empty_active(&mut harness);
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(60).idle);
    drop(server);
}

#[test]
fn warm_cache_frame_one_restore_theme_resize_and_standard_ui_gates() {
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<NewsWidget>()
        .expect("register news");

    let ws_a = WorkspaceId::generate();
    let ws_b = WorkspaceId::generate();
    let pane_a = PaneId::generate();
    let encoded_cfg =
        VersionedWidgetConfig::encode(&NewsConfig::default()).expect("encode news config");

    let document = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_a.clone()),
        entries: vec![
            WorkspaceEntry {
                id: ws_a.clone(),
                name: SmolStr::new_static("NewsFeed"),
                layout: WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: pane_a.clone(),
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new_static("kytrix.news"),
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
            let server = Arc::new(FakeKytrixServer::spawn_on(rt, FakeServiceState::default()));
            let (connector, user_id) =
                KytrixServiceConnector::spawn_for_test_server(rt, server.url.clone());
            let sound = Arc::new(SpySoundPlayer::default());
            services.insert(Arc::new(connector));
            services.insert(Arc::new(NewsSoundPlayerHandle::from_arc(
                Arc::clone(&sound) as Arc<dyn NewsSoundPlayer>,
            )));
            host.account.set(Some(user_id.clone()));
            *rig_init.lock().expect("rig slot") = Some(TestRig {
                server,
                user_id,
                sound,
            });
        },
    );
    let rig = rig_slot
        .lock()
        .expect("rig slot")
        .take()
        .expect("rig initialized");

    wait_for_empty_active(&mut harness);
    rig.push_news(
        BASE_TIMESTAMP_MS,
        proto_types::NewsKind::General,
        Some("Warm Cached General Story"),
        "Must survive workspace switch without flashing.",
    );
    rig.push_news(
        BASE_TIMESTAMP_MS + 30_000,
        proto_types::NewsKind::Crypto,
        Some("Warm Cached Crypto Story"),
        "Restored immediately on frame one.",
    );
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Warm Cached Crypto Story"))
    });
    assert_eq!(rig.sound.count(), 0);
    assert!(harness.pump_until_idle(60).idle);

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
    assert_not_contains_text(harness.window(), "Warm Cached Crypto Story");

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
    assert_contains_text(harness.window(), "Warm Cached Crypto Story");
    assert_contains_text(harness.window(), "Warm Cached General Story");
    assert_eq!(rig.sound.count(), 0);

    let pane_node = harness
        .manager
        .stage()
        .pane_container(&pane_a)
        .expect("pane container");
    let pane_rect = harness.rect_of(pane_node);
    let dark_img = harness.readback();
    assert_not_blank(&dark_img);
    assert_region_non_uniform(&dark_img, pane_rect);

    harness.set_appearance(Appearance::Light);
    let light_img = harness.readback();
    assert_not_blank(&light_img);
    assert_region_changed(&dark_img, &light_img, pane_rect, 0.25);
    assert_no_visible_text_overlap(harness.window());
    harness.set_appearance(Appearance::Dark);

    harness.run_standard_ui_gates();

    harness.resize(420.0, 340.0);
    assert_no_visible_text_overlap(harness.window());
    assert_not_blank(&harness.readback());
    harness.resize(1280.0, 800.0);
    assert_no_visible_text_overlap(harness.window());

    let restored_node =
        find_node_by_text(harness.window(), "Warm Cached Crypto Story").expect("restored title");
    assert_contained_within(harness.window(), restored_node.id, pane_node, 2.0);
    assert!(harness.pump_until_idle(120).idle);
}
