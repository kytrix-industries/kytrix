use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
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
        MarketIndicesCatalog, NewsEvent, NewsItem as StreamNewsItem, NewsKind, NewsSource,
        PentagonPizzaIndexSnapshot, ShippingArea, ShippingUpdate, WalletChain, WalletSelection,
        WalletTransfer, XFeedEvent, XPostsBatch, XSelection, XUserProfile,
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
    event::Modifiers,
    headless::HeadlessBackend,
    kit::icon::IconName,
    math::{LogicalSize, px},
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
        WidgetConfigSchemaVersion, WorkspaceEntry, WorkspaceId, WorkspaceLayout,
        WorkspacesDocument, decode_or_default,
    },
    registry::WidgetRegistry,
};
use widget_news::{
    config::NewsConfig,
    model::{
        MAX_NEWS_ITEMS, NewsCategory, NewsError, NewsFeed, extract_first_url, format_timestamp,
        strip_paragraph_markup,
    },
    sound::{
        DefaultNewsSoundPlayer, NewsSoundPlayer, NewsSoundPlayerHandle, SOUND_THROTTLE_INTERVAL,
        SoundThrottle,
    },
    ui::sound_toggle_icon,
    widget::NewsWidget,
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

struct TestSource {
    hub: InMemoryKytrixHub,
    subscribe_error: Mutex<Option<KytrixError>>,
    next_id: AtomicU64,
}

impl TestSource {
    fn new(subscribe_error: Option<KytrixError>) -> Self {
        Self {
            hub: InMemoryKytrixHub::new(),
            subscribe_error: Mutex::new(subscribe_error),
            next_id: AtomicU64::new(1),
        }
    }

    fn set_subscribe_error(&self, error: Option<KytrixError>) {
        *self
            .subscribe_error
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = error;
    }

    fn set_news_entitled(&self, entitled: bool) {
        self.hub.set_entitlements(Some(SessionEntitlements {
            revision: 1,
            plan: if entitled {
                PlanCode::Plus
            } else {
                PlanCode::Free
            },
            features: PlanFeatures {
                news: entitled,
                ..PlanFeatures::default()
            },
            next_change_at: None,
        }));
    }

    fn make_item(
        &self,
        timestamp: i64,
        kind: NewsKind,
        source: NewsSource,
        title: Option<&str>,
        content: &str,
        url: Option<&str>,
    ) -> StreamNewsItem {
        let seq = self.next_id.fetch_add(1, Ordering::Relaxed);
        StreamNewsItem {
            id: format_smolstr!("news-{seq}"),
            kind,
            source,
            channel: None,
            title: title.map(SmolStr::new),
            content: SmolStr::new(content),
            url: url.map(SmolStr::new),
            published_at_ms: UnixMillis::new(timestamp).expect("non-negative timestamp"),
        }
    }

    fn push_event(&self, event: NewsEvent) {
        let state = self.hub.state.read();
        for producer in &state.news_producers {
            if !producer.is_closed() {
                let _ = producer.try_push(event.clone());
            }
        }
    }

    fn push_snapshot(&self, items: Vec<StreamNewsItem>) {
        self.push_event(NewsEvent::Snapshot(items));
    }

    fn push_news(&self, timestamp: i64, kind: NewsKind, title: Option<&str>, content: &str) {
        let item = self.make_item(timestamp, kind, NewsSource::Telegram, title, content, None);
        self.push_event(NewsEvent::Item(item));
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
        if let Some(error) = self
            .subscribe_error
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        {
            return Box::pin(async move { Err(error) });
        }
        let fut = self.hub.subscribe_news();
        if let Some(producer) = self.hub.state.read().news_producers.last() {
            producer.set_state(StreamState::Live);
        }
        fut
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
    source: Arc<TestSource>,
    user_id: SmolStr,
    sound: Arc<SpySoundPlayer>,
}

impl TestRig {
    fn set_subscribe_error(&self, error: Option<KytrixError>) {
        self.source.set_subscribe_error(error);
    }

    fn set_news_entitled(&self, entitled: bool) {
        self.source.set_news_entitled(entitled);
    }

    fn push_event(&self, event: NewsEvent) {
        self.source.push_event(event);
    }

    fn push_snapshot(&self, items: Vec<StreamNewsItem>) {
        self.source.push_snapshot(items);
    }

    fn make_item(
        &self,
        timestamp: i64,
        kind: NewsKind,
        source: NewsSource,
        title: Option<&str>,
        content: &str,
        url: Option<&str>,
    ) -> StreamNewsItem {
        self.source
            .make_item(timestamp, kind, source, title, content, url)
    }

    fn push_news(&self, timestamp: i64, kind: NewsKind, title: Option<&str>, content: &str) {
        self.source.push_news(timestamp, kind, title, content);
    }
}

fn spawn_widget_harness(
    config: NewsConfig,
    subscribe_error: Option<KytrixError>,
    signed_in: bool,
) -> (WidgetHarness, TestRig) {
    let rig_slot: Arc<Mutex<Option<TestRig>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let harness = WidgetHarness::for_widget::<NewsWidget>(
        i18n_locales::catalog::embedded(),
        config,
        move |_rt, services, host| {
            let source = Arc::new(TestSource::new(subscribe_error));
            let user_id = SmolStr::new_static("news-test-user");
            let sound = Arc::new(SpySoundPlayer::default());
            services
                .insert::<dyn KytrixDataSource>(Arc::clone(&source) as Arc<dyn KytrixDataSource>);
            services.insert(Arc::new(NewsSoundPlayerHandle::from_arc(
                Arc::clone(&sound) as Arc<dyn NewsSoundPlayer>,
            )));
            if signed_in {
                host.account.set(Some(user_id.clone()));
            }
            *rig_init.lock().expect("rig slot") = Some(TestRig {
                source,
                user_id,
                sound,
            });
        },
    );
    let rig = rig_slot
        .lock()
        .expect("rig slot")
        .take()
        .expect("test rig initialized");
    (harness, rig)
}

fn a11y_value_of(
    window: &ui::app::Window,
    role: accesskit::Role,
    label_needle: &str,
) -> Option<SmolStr> {
    find_node_by_a11y(window, role, label_needle)?
        .a11y_value
        .map(SmolStr::from)
}

fn wait_for_empty_active(harness: &mut WidgetHarness) {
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
    assert_eq!(encoded.schema_version, WidgetConfigSchemaVersion::V1);
    assert_eq!(encoded.decode::<NewsConfig>(), Some(default_cfg));

    let muted_cfg = NewsConfig { sound: false };
    let encoded_muted = VersionedWidgetConfig::encode(&muted_cfg).expect("encode muted config");
    assert_eq!(encoded_muted.decode::<NewsConfig>(), Some(muted_cfg));

    let empty_obj =
        serde_json::from_str::<NewsConfig>("{}").expect("empty object uses sound default");
    assert!(empty_obj.sound);

    let malformed = serde_json::from_str::<VersionedWidgetConfig>(
        r#"{"schema_version":1,"payload":"corrupt"}"#,
    )
    .expect("envelope parses");
    assert_eq!(
        decode_or_default::<NewsConfig>(Some(malformed)),
        NewsConfig::default()
    );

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
        assert!(feed.push(StreamNewsItem {
            id: format_smolstr!("n-{ts}"),
            kind: NewsKind::General,
            source: NewsSource::Telegram,
            channel: None,
            title: Some(format_smolstr!("Title {ts}")),
            content: format_smolstr!("Body {ts}"),
            url: None,
            published_at_ms: UnixMillis::new(ts).expect("valid ts"),
        }));
    }
    assert_eq!(feed.len(), MAX_NEWS_ITEMS);
    assert_eq!(feed.items()[0].timestamp, MAX_NEWS_ITEMS as i64 + 9);
    assert_eq!(feed.items()[MAX_NEWS_ITEMS - 1].timestamp, 10);
    assert!(!feed.push(StreamNewsItem {
        id: SmolStr::new_static("n-stale"),
        kind: NewsKind::Crypto,
        source: NewsSource::Telegram,
        channel: None,
        title: None,
        content: SmolStr::new_static("Stale"),
        url: None,
        published_at_ms: UnixMillis::new(5).expect("valid ts"),
    }));
    assert!(!feed.push(StreamNewsItem {
        id: format_smolstr!("n-{}", MAX_NEWS_ITEMS as i64 + 9),
        kind: NewsKind::General,
        source: NewsSource::Telegram,
        channel: None,
        title: Some(SmolStr::new_static("Duplicate")),
        content: SmolStr::new_static("Duplicate body"),
        url: None,
        published_at_ms: UnixMillis::new(MAX_NEWS_ITEMS as i64 + 99).expect("valid ts"),
    }));

    let mut tied = NewsFeed::new();
    tied.push(StreamNewsItem {
        id: SmolStr::new_static("t-1"),
        kind: NewsKind::General,
        source: NewsSource::Telegram,
        channel: Some(SmolStr::new_static("chan1")),
        title: None,
        content: SmolStr::new_static("First"),
        url: None,
        published_at_ms: UnixMillis::new(100).expect("valid ts"),
    });
    tied.push(StreamNewsItem {
        id: SmolStr::new_static("t-2"),
        kind: NewsKind::Political,
        source: NewsSource::FinancialJuice,
        channel: None,
        title: None,
        content: SmolStr::new_static("Second"),
        url: Some(SmolStr::new_static("https://kytrix.xyz/explicit")),
        published_at_ms: UnixMillis::new(100).expect("valid ts"),
    });
    assert_eq!(tied.len(), 2);
    assert_eq!(tied.items()[0].content.as_str(), "Second");
    assert_eq!(tied.items()[0].category, NewsCategory::Political);
    assert_eq!(tied.items()[0].source, NewsSource::FinancialJuice);
    assert_eq!(
        tied.items()[0].url.as_deref(),
        Some("https://kytrix.xyz/explicit")
    );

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
        let (channels, sample_rate, samples) = widget_news::sound::synthesize_chime_samples();
        assert_eq!(channels.get(), 2);
        assert_eq!(sample_rate.get(), 44_100);
        assert!(!samples.is_empty());
        assert!(samples.iter().all(|s| s.is_finite()));
        assert!(widget_news::sound::decode_wav_samples(b"invalid wav").is_err());
    }
}

proptest! {
    #[test]
    fn prop_news_config_feed_ordering_and_url_extraction(
        sound in any::<bool>(),
        timestamps in prop::collection::vec(0_i64..=10_000_000_i64, 0..=80),
        slug in "[a-z0-9]{1,12}",
    ) {
        let cfg = NewsConfig { sound };
        let encoded = VersionedWidgetConfig::encode(&cfg).expect("encode news config");
        prop_assert_eq!(encoded.decode::<NewsConfig>(), Some(cfg));

        let mut feed = NewsFeed::new();
        for (idx, ts) in timestamps.iter().copied().enumerate() {
            let kind = match idx % 3 {
                0 => NewsKind::General,
                1 => NewsKind::Crypto,
                _ => NewsKind::Political,
            };
            let _ = feed.push(StreamNewsItem {
                id: format_smolstr!("prop-{idx}"),
                kind,
                source: NewsSource::Telegram,
                channel: None,
                title: Some(format_smolstr!("T{idx}")),
                content: format_smolstr!("Body {idx}"),
                url: None,
                published_at_ms: UnixMillis::new(ts).expect("valid ts"),
            });
        }
        prop_assert!(feed.len() <= MAX_NEWS_ITEMS);
        for pair in feed.items().windows(2) {
            prop_assert!(pair[0].timestamp >= pair[1].timestamp);
        }

        let url_text = format!("Alert (https://kytrix.xyz/{slug}).");
        let extracted = extract_first_url(&url_text);
        let expected = format!("https://kytrix.xyz/{slug}");
        prop_assert_eq!(extracted.as_deref(), Some(expected.as_str()));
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

    let snap_1 = rig.make_item(
        BASE_TIMESTAMP_MS,
        NewsKind::General,
        NewsSource::Telegram,
        Some("Global Macro Update"),
        "Central bank policy minutes released today.",
        None,
    );
    let snap_2 = rig.make_item(
        BASE_TIMESTAMP_MS + 60_000,
        NewsKind::Crypto,
        NewsSource::Telegram,
        Some("Spot ETF Inflows"),
        "Full breakdown available in report.",
        Some("https://kytrix.xyz/report/etf"),
    );
    let snap_3 = rig.make_item(
        BASE_TIMESTAMP_MS + 120_000,
        NewsKind::Political,
        NewsSource::FinancialJuice,
        Some("Trade Summit Statement"),
        "Ministers concluded talks with a joint communique.",
        None,
    );
    rig.push_snapshot(vec![snap_1, snap_2.clone(), snap_3]);
    rig.push_event(NewsEvent::Item(snap_2));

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

    harness.set_language(Locale::ZhCn);
    assert_contains_text(harness.window(), "综合");
    assert_contains_text(harness.window(), "加密货币");
    assert_contains_text(harness.window(), "政治");
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "禁止提示音");
    assert_has_a11y_role(harness.window(), accesskit::Role::List, "垂直滚动新闻列表");
    assert_no_visible_text_overlap(harness.window());

    harness.set_language(Locale::En);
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
        NewsKind::General,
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
        NewsKind::Crypto,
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
        NewsKind::General,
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
        NewsKind::Political,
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
    let top_band = ui::math::LogicalRect::new(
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
            PaneContentSpec::Widget { config, .. } => {
                decode_or_default::<NewsConfig>(config.clone())
            }
            _ => panic!("expected widget pane"),
        },
        _ => panic!("expected single pane layout"),
    };
    assert_eq!(saved_cfg, NewsConfig { sound: false });

    for idx in 1..=55_i64 {
        rig.push_news(
            BASE_TIMESTAMP_MS + 100_000 + idx * 1_000,
            match idx % 3 {
                0 => NewsKind::General,
                1 => NewsKind::Crypto,
                _ => NewsKind::Political,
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
    harness.wheel_px(cx, cy, 0.0, 5000.0, Modifiers::empty());
    harness.pump_frames(3, 16.6);

    assert_contains_text(harness.window(), "Feed Item 06");
    assert_not_contains_text(harness.window(), "Feed Item 05");
    assert_not_contains_text(harness.window(), "Feed Item 55");
    assert_no_visible_text_overlap(harness.window());

    harness.wheel_px(cx, cy, 0.0, -5000.0, Modifiers::empty());
    harness.pump_frames(3, 16.6);
    assert_contains_text(harness.window(), "Feed Item 55");
    assert_not_contains_text(harness.window(), "Feed Item 06");
    assert_no_visible_text_overlap(harness.window());

    let list_after_wheel = find_node_by_a11y(
        harness.window(),
        accesskit::Role::List,
        "Scroll the news feed vertically",
    )
    .expect("persistent virtual list");
    assert_eq!(list_after_wheel.id, list_node.id);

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
    let tr = thumb_rect.expect("news floating 3px thumb");
    let hr = hit_rect.expect("news hit target");
    assert!((tr[2] - 3.0).abs() < 0.2, "rest thumb width must be 3px");
    let dx = hr[0] + hr[2] * 0.5;
    let dy = hr[1] + hr[3] * 0.5;
    harness.drag((dx, dy), (dx, dy + 800.0), 6);
    harness.pump_frames(4, 16.6);
    assert_contains_text(harness.window(), "Feed Item 06");
    assert_not_contains_text(harness.window(), "Feed Item 55");
    assert_eq!(
        find_node_by_a11y(
            harness.window(),
            accesskit::Role::List,
            "Scroll the news feed vertically",
        )
        .expect("list node must stay persistent across thumb drag")
        .id,
        list_node.id
    );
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
        NewsKind::General,
        Some("Muted Seed"),
        "Initial snapshot while muted.",
    );
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("Muted Seed"))
    });
    assert_eq!(rig.sound.count(), 0);

    rig.push_news(
        BASE_TIMESTAMP_MS + 10_000,
        NewsKind::Crypto,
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
        NewsKind::Political,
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
        Some(KytrixError::EntitlementRequired),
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
        vec![SmolStr::new(rig.source.account_portal_url())]
    );

    harness.set_account(None);
    assert_contains_text(
        harness.window(),
        "You need to register or log in to use this feature.",
    );

    let expected_upstream = harness
        .host
        .language
        .text(KytrixError::UpstreamUnavailable.i18n_key());
    rig.set_subscribe_error(Some(KytrixError::UpstreamUnavailable));
    harness.set_account(Some(rig.user_id.as_str()));
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains(expected_upstream.as_str()))
    });
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Retry");
    assert_no_visible_text_overlap(harness.window());

    rig.set_subscribe_error(None);
    harness.click_a11y(accesskit::Role::Button, "Retry");
    wait_for_empty_active(&mut harness);
    assert_contains_text(harness.window(), "No data");
    assert_not_contains_text(harness.window(), expected_upstream.as_str());
    assert_no_visible_text_overlap(harness.window());

    rig.set_news_entitled(false);
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("News access requires an active subscription"))
    });
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "View plans");
    rig.set_news_entitled(true);
    wait_for_empty_active(&mut harness);
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(60).idle);
}

#[test]
fn missing_connector_reports_error_and_recovers_on_retry() {
    let mut harness = WidgetHarness::for_widget::<NewsWidget>(
        i18n_locales::catalog::embedded(),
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

    let source = Arc::new(TestSource::new(None));
    harness
        .host
        .services
        .insert::<dyn KytrixDataSource>(source as Arc<dyn KytrixDataSource>);
    harness.click_a11y(accesskit::Role::Button, "Retry");

    wait_for_empty_active(&mut harness);
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(60).idle);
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
            let source = Arc::new(TestSource::new(None));
            let user_id = SmolStr::new_static("news-test-user");
            let sound = Arc::new(SpySoundPlayer::default());
            services
                .insert::<dyn KytrixDataSource>(Arc::clone(&source) as Arc<dyn KytrixDataSource>);
            services.insert(Arc::new(NewsSoundPlayerHandle::from_arc(
                Arc::clone(&sound) as Arc<dyn NewsSoundPlayer>,
            )));
            host.account.set(Some(user_id.clone()));
            *rig_init.lock().expect("rig slot") = Some(TestRig {
                source,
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
        NewsKind::General,
        Some("Warm Cached General Story"),
        "Must survive workspace switch without flashing.",
    );
    rig.push_news(
        BASE_TIMESTAMP_MS + 30_000,
        NewsKind::Crypto,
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
