use std::{
    io::Cursor,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use ahash::AHashMap;
use bytes::Bytes;
use data_core::{
    download::BoxFuture,
    error::LocalizedError as _,
    stream::{DataStream, StreamState},
    time::UnixMillis,
};
use i18n::locale::Locale;
use image::{ImageFormat, Rgba, RgbaImage};
use kytrix_model::{
    domains::{
        CryptoEtfSnapshot, EconomicCalendarSnapshot, FearAndGreedSnapshot, MarketIndexQuote,
        MarketIndicesCatalog, NewsEvent, PentagonPizzaIndexSnapshot, ShippingArea, ShippingUpdate,
        WalletChain, WalletSelection, WalletTransfer, XFeedEvent, XMedia, XPost, XPostContent,
        XPostReference, XPostsBatch, XRepostedPost, XSelection, XSelectionStatus, XTextSegment,
        XUserProfile,
    },
    error::{KytrixError, MutationOutcome},
    memory::InMemoryKytrixHub,
    ports::{KytrixDataSource, MediaStore},
    session::{PlanCode, PlanFeatures, SessionEntitlements},
};
use proptest::prelude::*;
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use ui::{
    event::{InputKind, KeyCode, KeyState, Modifiers},
    headless::HeadlessBackend,
    kit::icon::IconName,
    math::{LogicalRect, LogicalSize, px},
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
use widget_x_feed::{
    config::XFeedConfig,
    media::{
        MEDIA_MAX_BYTES, MEDIA_URL_MAX_BYTES, XMediaError, fetch_and_decode, plausible_media_url,
    },
    model::{
        MAX_SEARCH_QUERY_BYTES, MAX_TWEETS, TweetFeed, extract_entitlement_quota,
        format_absolute_time, format_count, tweet_url, valid_search_query,
    },
    widget::XFeedWidget,
};

const AVATAR_ALICE: &str = "https://pbs.twimg.com/profile_images/alice.png";
const AVATAR_BOB: &str = "https://pbs.twimg.com/profile_images/bob.png";
const AVATAR_CAROL: &str = "https://pbs.twimg.com/profile_images/carol.png";
const MEDIA_PHOTO_1: &str = "https://pbs.twimg.com/media/photo_1.png";
const MEDIA_PHOTO_2: &str = "https://pbs.twimg.com/media/photo_2.png";
const MEDIA_VIDEO_THUMB: &str = "https://video.twimg.com/ext_tw_video_thumb/thumb_1.png";
const MEDIA_FLAKY: &str = "https://pbs.twimg.com/media/flaky_tile.png";
const MEDIA_QUOTE_IMG: &str = "https://pbs.twimg.com/media/quote_img.png";
const LINK_DOCS: &str = "https://docs.kytrix.xyz/x-guide";
const TEST_USER_ID: &str = "00000000-0000-0000-0000-000000000001";

fn unix_secs(secs: i64) -> UnixMillis {
    UnixMillis::from_secs(secs).expect("valid unix secs")
}

fn unix_ms(ms: i64) -> UnixMillis {
    UnixMillis::new(ms).expect("valid unix ms")
}

fn make_png_bytes(width: u32, height: u32, primary: [u8; 4], secondary: [u8; 4]) -> Bytes {
    let mut img = RgbaImage::new(width, height);
    for y in 0..height {
        for x in 0..width {
            let stripe = ((x / 8) + (y / 8)) % 2 == 0;
            let px_val = if stripe { primary } else { secondary };
            img.put_pixel(x, y, Rgba(px_val));
        }
    }
    let mut out = Cursor::new(Vec::new());
    img.write_to(&mut out, ImageFormat::Png)
        .expect("encode test png");
    Bytes::from(out.into_inner())
}

#[derive(Clone)]
enum MockMediaBehavior {
    Bytes(Bytes),
    FailThenBytes {
        remaining_failures: Arc<Mutex<usize>>,
        bytes: Bytes,
    },
}

struct FakeMediaStore {
    routes: Mutex<AHashMap<SmolStr, MockMediaBehavior>>,
    calls: AtomicUsize,
    evictions: Mutex<Vec<SmolStr>>,
}

impl FakeMediaStore {
    fn new() -> Self {
        Self {
            routes: Mutex::new(AHashMap::new()),
            calls: AtomicUsize::new(0),
            evictions: Mutex::new(Vec::new()),
        }
    }

    fn insert_bytes(&self, url: &str, bytes: Bytes) {
        self.routes
            .lock()
            .expect("routes")
            .insert(SmolStr::new(url), MockMediaBehavior::Bytes(bytes));
    }

    fn insert_fail_once(&self, url: &str, bytes: Bytes) {
        self.routes.lock().expect("routes").insert(
            SmolStr::new(url),
            MockMediaBehavior::FailThenBytes {
                remaining_failures: Arc::new(Mutex::new(1)),
                bytes,
            },
        );
    }

    fn call_count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn evicted_urls(&self) -> Vec<SmolStr> {
        self.evictions.lock().expect("evictions").clone()
    }

    fn standard_fixture() -> Arc<Self> {
        let store = Arc::new(Self::new());
        store.insert_bytes(
            AVATAR_ALICE,
            make_png_bytes(48, 48, [45, 165, 255, 255], [15, 70, 145, 255]),
        );
        store.insert_bytes(
            AVATAR_BOB,
            make_png_bytes(48, 48, [255, 130, 60, 255], [140, 40, 15, 255]),
        );
        store.insert_bytes(
            AVATAR_CAROL,
            make_png_bytes(48, 48, [70, 215, 135, 255], [20, 95, 55, 255]),
        );
        store.insert_bytes(
            MEDIA_PHOTO_1,
            make_png_bytes(160, 120, [245, 65, 115, 255], [40, 25, 95, 255]),
        );
        store.insert_bytes(
            MEDIA_PHOTO_2,
            make_png_bytes(160, 120, [50, 225, 195, 255], [18, 60, 88, 255]),
        );
        store.insert_bytes(
            MEDIA_VIDEO_THUMB,
            make_png_bytes(160, 120, [250, 195, 45, 255], [95, 35, 15, 255]),
        );
        store.insert_fail_once(
            MEDIA_FLAKY,
            make_png_bytes(160, 120, [130, 95, 255, 255], [235, 245, 75, 255]),
        );
        store.insert_bytes(
            MEDIA_QUOTE_IMG,
            make_png_bytes(160, 100, [85, 185, 255, 255], [25, 45, 85, 255]),
        );
        store
    }
}

impl MediaStore for FakeMediaStore {
    fn fetch<'a>(
        &'a self,
        url: &'a str,
        _bypass_cache: bool,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Bytes, KytrixError>> {
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Err(KytrixError::Cancelled);
            }
            self.calls.fetch_add(1, Ordering::SeqCst);
            let behavior = self.routes.lock().expect("routes").get(url).cloned();
            match behavior {
                Some(MockMediaBehavior::Bytes(bytes)) => Ok(bytes),
                Some(MockMediaBehavior::FailThenBytes {
                    remaining_failures,
                    bytes,
                }) => {
                    let mut guard = remaining_failures.lock().expect("remaining failures");
                    if *guard > 0 {
                        *guard -= 1;
                        Err(KytrixError::Network {
                            reason: SmolStr::new_static("simulated transient failure"),
                        })
                    } else {
                        Ok(bytes)
                    }
                }
                None => Err(KytrixError::NotFound),
            }
        })
    }

    fn evict<'a>(&'a self, url: &'a str) -> BoxFuture<'a, ()> {
        let key = SmolStr::new(url);
        self.evictions.lock().expect("evictions").push(key);
        Box::pin(async {})
    }
}

#[derive(Default)]
struct InitialXState {
    x_selections: Vec<XSelection>,
    x_limit: u32,
    x_search_profiles: Vec<XUserProfile>,
    x_posts: XPostsBatch,
    subscribe_error: Option<KytrixError>,
    x_error: Option<KytrixError>,
}

struct TestXSource {
    hub: InMemoryKytrixHub,
    search_catalog: Mutex<Vec<XUserProfile>>,
    subscribe_error: Mutex<Option<KytrixError>>,
    x_error: Mutex<Option<KytrixError>>,
}

impl TestXSource {
    fn new(initial: InitialXState) -> Self {
        let hub = InMemoryKytrixHub::new();
        {
            let mut state = hub.state.write();
            state.x_selections = Ok(initial.x_selections);
            state.x_posts = Ok(initial.x_posts);
        }
        if initial.x_limit > 0 {
            hub.set_entitlements(Some(SessionEntitlements {
                revision: 1,
                plan: PlanCode::Plus,
                features: PlanFeatures {
                    x_feed: initial.x_limit,
                    ..PlanFeatures::default()
                },
                next_change_at: None,
            }));
        }
        Self {
            hub,
            search_catalog: Mutex::new(initial.x_search_profiles),
            subscribe_error: Mutex::new(initial.subscribe_error),
            x_error: Mutex::new(initial.x_error),
        }
    }

    fn push_profile(&self, profile: XUserProfile) {
        let state = self.hub.state.read();
        for producer in &state.x_producers {
            if !producer.is_closed() {
                producer.set_state(StreamState::Live);
                let _ = producer.try_push(XFeedEvent::Profile(profile.clone()));
            }
        }
    }

    fn push_post(&self, post: XPost) {
        self.push_post_with_profiles(post, Vec::new());
    }

    fn push_post_with_profiles(&self, post: XPost, profiles: Vec<XUserProfile>) {
        let state = self.hub.state.read();
        for producer in &state.x_producers {
            if !producer.is_closed() {
                producer.set_state(StreamState::Live);
                let _ = producer.try_push(XFeedEvent::Post {
                    post: post.clone(),
                    profiles: profiles.clone(),
                });
            }
        }
    }

    fn push_session_quota(&self, revision: u64, limit: u32) {
        self.hub.set_entitlements(Some(SessionEntitlements {
            revision,
            plan: PlanCode::Plus,
            features: PlanFeatures {
                x_feed: limit,
                ..PlanFeatures::default()
            },
            next_change_at: None,
        }));
    }

    fn set_x_error(&self, error: Option<KytrixError>) {
        *self
            .x_error
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = error;
    }

    fn set_subscribe_error(&self, error: Option<KytrixError>) {
        *self
            .subscribe_error
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = error;
    }

    fn server_selection_ids(&self) -> Vec<u64> {
        self.hub
            .state
            .read()
            .x_selections
            .as_ref()
            .map(|selections| selections.iter().map(|sel| sel.x_user_id).collect())
            .unwrap_or_default()
    }
}

impl KytrixDataSource for TestXSource {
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
        if let Some(error) = self
            .x_error
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        {
            return Box::pin(async move { Err(error) });
        }
        let needle = query.trim().to_ascii_lowercase();
        let matched: Vec<XUserProfile> = self
            .search_catalog
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|profile| {
                profile.username.to_ascii_lowercase().contains(&needle)
                    || profile.display_name.to_ascii_lowercase().contains(&needle)
            })
            .cloned()
            .collect();
        Box::pin(async move { Ok(matched) })
    }

    fn x_selections(&self) -> BoxFuture<'_, Result<Vec<XSelection>, KytrixError>> {
        if let Some(error) = self
            .x_error
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        {
            return Box::pin(async move { Err(error) });
        }
        self.hub.x_selections()
    }

    fn add_x_selection(&self, x_user_id: u64) -> BoxFuture<'_, MutationOutcome<Vec<XSelection>>> {
        if let Some(error) = self
            .x_error
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        {
            return Box::pin(async move { MutationOutcome::Rejected(error) });
        }
        let catalog_profile = self
            .search_catalog
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .find(|profile| profile.x_user_id == x_user_id)
            .cloned();
        let selection = match catalog_profile {
            Some(profile) => {
                if profile.protected {
                    return Box::pin(async {
                        MutationOutcome::Rejected(KytrixError::ProtectedAccount)
                    });
                }
                XSelection {
                    x_user_id: profile.x_user_id,
                    status: XSelectionStatus::Active,
                    created_at_ms: unix_ms(100),
                    updated_at_ms: unix_ms(100),
                    profile: Some(profile),
                }
            }
            None => XSelection {
                x_user_id,
                status: XSelectionStatus::Pending,
                created_at_ms: unix_ms(100),
                updated_at_ms: unix_ms(100),
                profile: None,
            },
        };
        let mut updated = Vec::new();
        if let Ok(selections) = &mut self.hub.state.write().x_selections {
            selections.retain(|existing| existing.x_user_id != selection.x_user_id);
            selections.push(selection);
            updated = selections.clone();
        }
        Box::pin(async move { MutationOutcome::Confirmed(updated) })
    }

    fn remove_x_selection(
        &self,
        x_user_id: u64,
    ) -> BoxFuture<'_, MutationOutcome<Vec<XSelection>>> {
        if let Some(error) = self
            .x_error
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        {
            return Box::pin(async move { MutationOutcome::Rejected(error) });
        }
        self.hub.remove_x_selection(x_user_id)
    }

    fn fetch_x_posts(
        &self,
        x_user_id: Option<u64>,
        limit: Option<u16>,
    ) -> BoxFuture<'_, Result<XPostsBatch, KytrixError>> {
        if let Some(error) = self
            .x_error
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        {
            return Box::pin(async move { Err(error) });
        }
        self.hub.fetch_x_posts(x_user_id, limit)
    }

    fn subscribe_x(&self) -> BoxFuture<'_, Result<DataStream<XFeedEvent>, KytrixError>> {
        if let Some(error) = self
            .subscribe_error
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        {
            return Box::pin(async move { Err(error) });
        }
        let fut = self.hub.subscribe_x();
        let state = self.hub.state.read();
        if let Some(last) = state.x_producers.last() {
            last.set_state(StreamState::Live);
        }
        drop(state);
        fut
    }
}

struct TestRig {
    source: Arc<TestXSource>,
    user_id: SmolStr,
    media: Arc<FakeMediaStore>,
}

impl TestRig {
    fn push_profile(&self, profile: XUserProfile) {
        self.source.push_profile(profile);
    }

    fn push_post(&self, post: XPost) {
        self.source.push_post(post);
    }

    fn push_post_with_profiles(&self, post: XPost, profiles: Vec<XUserProfile>) {
        self.source.push_post_with_profiles(post, profiles);
    }

    fn push_session_quota(&self, revision: u64, limit: u32) {
        self.source.push_session_quota(revision, limit);
    }

    fn set_x_error(&self, error: Option<KytrixError>) {
        self.source.set_x_error(error);
    }

    fn set_subscribe_error(&self, error: Option<KytrixError>) {
        self.source.set_subscribe_error(error);
    }

    fn server_selection_ids(&self) -> Vec<u64> {
        self.source.server_selection_ids()
    }
}

fn make_profile(
    id: u64,
    username: &str,
    display_name: &str,
    avatar_url: &str,
    counts: (u64, u64),
    flags: (bool, bool),
) -> XUserProfile {
    XUserProfile {
        x_user_id: id,
        username: SmolStr::new(username),
        display_name: SmolStr::new(display_name),
        avatar_url: SmolStr::new(avatar_url),
        description: SmolStr::default(),
        followers_count: counts.0,
        following_count: counts.1,
        protected: flags.0,
        verified: flags.1,
        revision: 1,
    }
}

fn make_selection(profile: XUserProfile) -> XSelection {
    XSelection {
        x_user_id: profile.x_user_id,
        status: XSelectionStatus::Active,
        created_at_ms: unix_ms(100),
        updated_at_ms: unix_ms(100),
        profile: Some(profile),
    }
}

fn make_text_segment(text: &str, url: Option<&str>) -> XTextSegment {
    XTextSegment {
        text: SmolStr::new(text),
        url: url.map(SmolStr::new),
    }
}

fn make_image_media(url: &str, width: u32, height: u32) -> XMedia {
    XMedia::Image {
        image_url: SmolStr::new(url),
        width,
        height,
    }
}

fn make_video_media(playback_url: &str, thumbnail_url: &str, width: u32, height: u32) -> XMedia {
    XMedia::Video {
        playback_url: SmolStr::new(playback_url),
        thumbnail_url: SmolStr::new(thumbnail_url),
        width,
        height,
    }
}

fn spawn_x_harness(
    initial: InitialXState,
    signed_in: bool,
    media: Arc<FakeMediaStore>,
) -> (WidgetHarness, TestRig) {
    let source = Arc::new(TestXSource::new(initial));
    let source_for_host: Arc<dyn KytrixDataSource> =
        Arc::clone(&source) as Arc<dyn KytrixDataSource>;
    let media_for_host: Arc<dyn MediaStore> = Arc::clone(&media) as Arc<dyn MediaStore>;
    let user_id = SmolStr::new_static(TEST_USER_ID);
    let user_id_for_host = user_id.clone();
    let harness = WidgetHarness::for_widget::<XFeedWidget>(
        i18n_locales::catalog::embedded(),
        XFeedConfig,
        move |_rt, services, host| {
            services.insert::<dyn KytrixDataSource>(source_for_host);
            services.insert::<dyn MediaStore>(media_for_host);
            if signed_in {
                host.account.set(Some(user_id_for_host));
            }
        },
    );
    (
        harness,
        TestRig {
            source,
            user_id,
            media,
        },
    )
}

fn clear_text_input(harness: &mut WidgetHarness, chars: usize) {
    harness.key_tap(KeyCode::End, Modifiers::empty());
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
fn descriptor_config_allowlist_size_cap_and_media_store_decode_eviction() {
    assert_eq!(XFeedWidget::DESCRIPTOR.id.as_str(), "kytrix.x_feed");
    assert_eq!(
        XFeedWidget::DESCRIPTOR.display_name_key,
        "widget.names.x_feed"
    );
    assert_eq!(
        XFeedWidget::DESCRIPTOR.description_key,
        Some("widget.descriptions.x_feed")
    );
    assert_eq!(
        XFeedWidget::DESCRIPTOR.category,
        WidgetCategory::Intelligence
    );
    assert_eq!(XFeedWidget::DESCRIPTOR.icon, IconName::Globe);
    assert_eq!(
        XFeedWidget::DESCRIPTOR.instrument_role,
        InstrumentRole::None
    );
    assert_eq!(XFeedConfig::SCHEMA_VERSION, WidgetConfigSchemaVersion::V1);

    let encoded = VersionedWidgetConfig::encode(&XFeedConfig).expect("encode config");
    let decoded: XFeedConfig = decode_or_default(Some(encoded));
    assert_eq!(decoded, XFeedConfig);
    let malformed = serde_json::from_str::<VersionedWidgetConfig>(
        r#"{"schema_version":1,"payload":"corrupt"}"#,
    )
    .expect("envelope parse");
    assert_eq!(
        decode_or_default::<XFeedConfig>(Some(malformed)),
        XFeedConfig
    );

    assert!(plausible_media_url("https://pbs.twimg.com/media/abc.png"));
    assert!(plausible_media_url(
        "https://video.twimg.com/ext_tw_video/thumb.jpg"
    ));
    assert!(plausible_media_url(
        "https://pbs.twimg.com:443/media/abc.png"
    ));
    assert!(!plausible_media_url("http://pbs.twimg.com/media/abc.png"));
    assert!(!plausible_media_url(
        "https://pbs.twimg.com.evil.com/media/abc.png"
    ));
    assert!(!plausible_media_url("https://example.com/media/abc.png"));
    assert!(!plausible_media_url(
        "https://user:pass@pbs.twimg.com/media/abc.png"
    ));
    assert!(!plausible_media_url(
        "https://pbs.twimg.com:8443/media/abc.png"
    ));
    assert!(!plausible_media_url(""));
    assert!(!plausible_media_url(&format!(
        "https://pbs.twimg.com/{}",
        "a".repeat(2_100)
    )));

    assert!(valid_search_query("alice"));
    assert!(!valid_search_query("   "));
    assert!(!valid_search_query("bad\nquery"));
    assert!(!valid_search_query(&"a".repeat(101)));
    assert_eq!(
        tweet_url("alice", 123456),
        SmolStr::new_static("https://x.com/alice/status/123456")
    );
    assert_eq!(format_count(42), SmolStr::new_static("42"));
    assert_eq!(format_count(1_250), SmolStr::new_static("1,250"));
    assert_eq!(format_count(1_500_000), SmolStr::new_static("1,500,000"));
    assert_eq!(
        format_absolute_time(1_700_000_000_000, UtcOffset::UTC),
        SmolStr::new_static("2023-11-14 22:13:20")
    );
    assert_eq!(
        format_absolute_time(
            1_700_000_000_000,
            UtcOffset::from_hms(8, 0, 0).expect("offset")
        ),
        SmolStr::new_static("2023-11-15 06:13:20")
    );

    let limited = SessionEntitlements {
        revision: 1,
        plan: PlanCode::Plus,
        features: PlanFeatures {
            x_feed: 5,
            ..PlanFeatures::default()
        },
        next_change_at: None,
    };
    assert_eq!(extract_entitlement_quota(&limited), 5);
    let pro = SessionEntitlements {
        revision: 2,
        plan: PlanCode::Pro,
        features: PlanFeatures {
            x_feed: 50,
            ..PlanFeatures::default()
        },
        next_change_at: None,
    };
    assert_eq!(extract_entitlement_quota(&pro), 50);

    let mut feed = TweetFeed::new();
    for i in 1_u64..=55_u64 {
        assert!(
            feed.push(XPost {
                content: XPostContent {
                    post_id: i,
                    timestamp_ms: unix_ms(1_700_000_000_000 + (i as i64) * 1_000),
                    x_user_id: 100,
                    text_segments: vec![XTextSegment {
                        text: format_smolstr!("post {i}"),
                        url: None,
                    }],
                    media: Vec::new(),
                },
                reference: None,
            })
            .is_some()
        );
    }
    assert_eq!(feed.len(), MAX_TWEETS);
    assert_eq!(feed.get(0).expect("newest").tweet_id, 55);
    assert_eq!(feed.get(MAX_TWEETS - 1).expect("oldest").tweet_id, 6);
    assert!(feed.upsert_profile(XUserProfile {
        x_user_id: 100,
        username: SmolStr::new_static("alice"),
        display_name: SmolStr::new_static("Alice v2"),
        avatar_url: SmolStr::new_static(AVATAR_ALICE),
        verified: true,
        revision: 2,
        description: SmolStr::default(),
        followers_count: 0,
        following_count: 0,
        protected: false,
    }));
    assert!(!feed.upsert_profile(XUserProfile {
        x_user_id: 100,
        username: SmolStr::new_static("alice"),
        display_name: SmolStr::new_static("Alice stale"),
        avatar_url: SmolStr::new_static(AVATAR_ALICE),
        verified: false,
        revision: 1,
        description: SmolStr::default(),
        followers_count: 0,
        following_count: 0,
        protected: false,
    }));
    assert_eq!(feed.author(100).display_name.as_str(), "Alice v2");

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    let handle = rt.handle().clone();
    rt.block_on(async {
        let store = FakeMediaStore::new();
        let png_a = make_png_bytes(32, 32, [200, 40, 40, 255], [40, 200, 40, 255]);
        let url_a = "https://pbs.twimg.com/media/cache_a.png";
        let url_oversized = "https://pbs.twimg.com/media/too_big.png";
        let url_corrupt = "https://pbs.twimg.com/media/corrupt.png";
        store.insert_bytes(url_a, png_a);
        store.insert_bytes(url_oversized, Bytes::from(vec![7u8; MEDIA_MAX_BYTES + 1]));
        store.insert_bytes(url_corrupt, Bytes::from_static(b"not a valid png"));
        let cancel = CancellationToken::new();

        assert_eq!(
            fetch_and_decode(
                &store,
                "https://evil.example.com/x.png",
                false,
                &handle,
                &cancel,
            )
            .await
            .err(),
            Some(XMediaError::InvalidUrl)
        );
        assert_eq!(store.call_count(), 0);

        assert_eq!(
            fetch_and_decode(&store, url_oversized, false, &handle, &cancel)
                .await
                .err(),
            Some(XMediaError::TooLarge)
        );
        assert_eq!(store.call_count(), 1);
        assert!(store.evicted_urls().contains(&SmolStr::new(url_oversized)));

        assert!(matches!(
            fetch_and_decode(&store, url_corrupt, false, &handle, &cancel).await,
            Err(XMediaError::Decode(_))
        ));
        assert!(store.evicted_urls().contains(&SmolStr::new(url_corrupt)));

        let decoded_a = fetch_and_decode(&store, url_a, false, &handle, &cancel)
            .await
            .expect("decode a");
        assert_eq!(decoded_a.image.width, 32);
        assert_eq!(decoded_a.image.height, 32);
    });
}

proptest! {
    #[test]
    fn prop_media_allowlist_search_query_count_and_feed_invariants(
        host in prop_oneof![
            Just("pbs.twimg.com"),
            Just("video.twimg.com"),
            Just("evil.example.com"),
            Just("pbs.twimg.com.evil.com"),
        ],
        path in "[a-zA-Z0-9_/-]{1,32}",
        query in "[a-zA-Z0-9_ ]{0,140}",
        count in 0_u64..=10_000_000_u64,
        timestamps in prop::collection::vec(1_i64..100_000_i64, 1..90),
    ) {
        let encoded = VersionedWidgetConfig::encode(&XFeedConfig).expect("encode");
        prop_assert_eq!(decode_or_default::<XFeedConfig>(Some(encoded)), XFeedConfig);

        let url = format!("https://{host}/{path}.png");
        let http_url = format!("http://{host}/{path}.png");
        let expected_ok = (host == "pbs.twimg.com" || host == "video.twimg.com")
            && url.len() <= MEDIA_URL_MAX_BYTES;
        prop_assert_eq!(plausible_media_url(&url), expected_ok);
        prop_assert!(!plausible_media_url(&http_url));

        let trimmed = query.trim();
        prop_assert_eq!(
            valid_search_query(&query),
            !trimmed.is_empty() && trimmed.len() <= MAX_SEARCH_QUERY_BYTES
        );

        let formatted = format_count(count);
        prop_assert_eq!(formatted.replace(',', ""), count.to_string());

        let mut feed = TweetFeed::new();
        for (idx, ts) in timestamps.iter().enumerate() {
            let _ = feed.push(XPost {
                content: XPostContent {
                    post_id: 1000 + (idx as u64),
                    timestamp_ms: unix_secs(*ts),
                    x_user_id: 100,
                    text_segments: vec![make_text_segment("msg", None)],
                    media: Vec::new(),
                },
                reference: None,
            });
        }
        prop_assert!(feed.len() <= MAX_TWEETS);
        for i in 1..feed.len() {
            let prev = feed.get(i - 1).expect("prev");
            let cur = feed.get(i).expect("cur");
            prop_assert!(prev.timestamp >= cur.timestamp);
        }
    }
}

#[test]
fn signed_out_to_sign_in_and_two_page_account_management_dialog() {
    let alice = make_profile(
        101,
        "alice",
        "Alice Quant",
        AVATAR_ALICE,
        (1_250, 42),
        (false, true),
    );
    let bob = make_profile(102, "bob", "Bob Macro", AVATAR_BOB, (1, 10), (false, false));
    let locked = make_profile(
        103,
        "secret",
        "Locked Desk",
        AVATAR_CAROL,
        (500, 12),
        (true, false),
    );
    let initial = InitialXState {
        x_selections: Vec::new(),
        x_limit: 5,
        x_search_profiles: vec![alice, bob, locked],
        ..InitialXState::default()
    };

    let (mut harness, rig) = spawn_x_harness(initial, false, FakeMediaStore::standard_fixture());
    assert_contains_text(
        harness.window(),
        "You need to register or log in to use this feature.",
    );
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(60).idle);

    let signed_in_id = rig.user_id.clone();
    harness.set_account(Some(signed_in_id.as_str()));
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("No monitored accounts"))
    });
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Button,
        "Manage monitored X accounts",
    );
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(60).idle);

    harness.click_a11y(accesskit::Role::Button, "Manage monitored X accounts");
    harness.pump_until(Duration::from_secs(5), |h| {
        find_node_by_a11y(h.window(), accesskit::Role::Dialog, "Monitored X accounts").is_some()
            && h.visible_texts()
                .iter()
                .any(|t| t.contains("Monitored accounts: 0/5"))
    });
    assert_has_a11y_role(harness.window(), accesskit::Role::TabList, "tabs");
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Tab,
        "Monitored X accounts",
    );
    assert_has_a11y_role(harness.window(), accesskit::Role::Tab, "Add new account");
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Status,
        "Monitored accounts: 0/5",
    );
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::TextInput,
        "Filter accounts",
    );
    assert_no_visible_text_overlap(harness.window());

    harness.click_a11y(accesskit::Role::Tab, "Add new account");
    harness.pump_frames(2, 16.6);
    assert_has_a11y_role(harness.window(), accesskit::Role::TextInput, "username");

    harness.click_a11y(accesskit::Role::TextInput, "username");
    harness.type_text("a");
    harness.click_a11y(accesskit::Role::Button, "Search X accounts");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("Alice Quant"))
            && h.visible_texts()
                .iter()
                .any(|t| t.contains("1,250 followers"))
    });
    assert_contains_text(harness.window(), "@alice");
    assert_contains_text(harness.window(), "1,250 followers · 42 following");
    assert_no_visible_text_overlap(harness.window());

    harness.click_a11y(accesskit::Role::Button, "Add X account @alice");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Account added successfully"))
            && h.visible_texts()
                .iter()
                .any(|t| t.contains("Monitored accounts: 1/5"))
            && h.visible_texts()
                .iter()
                .any(|t| t.contains("Already monitored"))
    });
    assert_eq!(rig.server_selection_ids(), vec![101]);

    rig.push_session_quota(2, 1);
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Monitored accounts: 1/1"))
    });

    harness.click_a11y(accesskit::Role::TextInput, "username");
    clear_text_input(&mut harness, 1);
    harness.type_text("bob");
    harness.key_tap(KeyCode::Enter, Modifiers::empty());
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("Bob Macro"))
            && h.visible_texts()
                .iter()
                .any(|t| t.contains("1 follower · 10 following"))
    });

    harness.click_a11y(accesskit::Role::Button, "Add X account @bob");
    harness.pump_frames(2, 16.6);
    assert_contains_text(
        harness.window(),
        "Your current tier's X account quota is full",
    );
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Alert,
        "Your current tier's X account quota is full",
    );
    assert_eq!(rig.server_selection_ids(), vec![101]);

    rig.push_session_quota(3, 3);
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Monitored accounts: 1/3"))
    });
    harness.click_a11y(accesskit::Role::Button, "Add X account @bob");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Monitored accounts: 2/3"))
    });
    assert_eq!(rig.server_selection_ids(), vec![101, 102]);

    harness.click_a11y(accesskit::Role::TextInput, "username");
    clear_text_input(&mut harness, 3);
    harness.type_text("secret");
    harness.click_a11y(accesskit::Role::Button, "Search X accounts");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("Locked Desk"))
            && h.visible_texts().iter().any(|t| t.contains("Protected"))
    });

    harness.click_a11y(accesskit::Role::Tab, "Monitored X accounts");
    harness.pump_frames(2, 16.6);
    assert_contains_text(harness.window(), "Alice Quant");
    assert_contains_text(harness.window(), "Bob Macro");
    assert_no_visible_text_overlap(harness.window());

    harness.click_a11y(accesskit::Role::TextInput, "Filter accounts");
    harness.type_text("bob");
    harness.pump_frames(2, 16.6);
    assert_contains_text(harness.window(), "Bob Macro");
    assert_not_contains_text(harness.window(), "Alice Quant");

    clear_text_input(&mut harness, 3);
    harness.type_text("zzzzz");
    harness.pump_frames(2, 16.6);
    assert_contains_text(harness.window(), "No matches");

    clear_text_input(&mut harness, 5);
    harness.pump_frames(2, 16.6);
    assert_contains_text(harness.window(), "Alice Quant");

    harness.click_a11y(accesskit::Role::Button, "Delete monitored account @alice");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Monitored accounts: 1/3"))
            && !h.visible_texts().iter().any(|t| t.contains("Alice Quant"))
    });
    assert_eq!(rig.server_selection_ids(), vec![102]);
    assert_no_visible_text_overlap(harness.window());

    harness.click_a11y(accesskit::Role::Button, "Close");
    harness.pump_frames(2, 16.6);
    assert!(
        find_node_by_a11y(
            harness.window(),
            accesskit::Role::Dialog,
            "Monitored X accounts"
        )
        .is_none()
    );
    assert_contains_text(harness.window(), "No data");
    assert!(harness.pump_until_idle(60).idle);
}

#[test]
fn feed_repost_quote_media_grid_retry_links_virtual_scroll_and_cap_50() {
    let alice = make_profile(
        101,
        "alice",
        "Alice Quant",
        AVATAR_ALICE,
        (1_250, 42),
        (false, true),
    );
    let bob = make_profile(
        102,
        "bob",
        "Bob Macro",
        AVATAR_BOB,
        (900, 15),
        (false, false),
    );
    let carol = make_profile(
        103,
        "carol",
        "Carol Desk",
        AVATAR_CAROL,
        (400, 20),
        (false, true),
    );

    let media_post = XPost {
        content: XPostContent {
            post_id: 5003,
            timestamp_ms: unix_secs(1_700_000_300),
            x_user_id: 101,
            text_segments: vec![
                make_text_segment("Read ", None),
                make_text_segment("https://docs.kytrix.xyz/x-guide", Some(LINK_DOCS)),
                make_text_segment(" now", None),
            ],
            media: vec![
                make_image_media(MEDIA_PHOTO_1, 320, 240),
                make_image_media(MEDIA_PHOTO_2, 320, 240),
                make_video_media(
                    "https://video.twimg.com/ext_tw_video/v1.mp4",
                    MEDIA_VIDEO_THUMB,
                    320,
                    240,
                ),
                make_image_media(MEDIA_FLAKY, 320, 240),
            ],
        },
        reference: None,
    };

    let repost_inner = XPostContent {
        post_id: 5001,
        timestamp_ms: unix_secs(1_700_000_200),
        x_user_id: 102,
        text_segments: vec![make_text_segment("Macro CPI headline print", None)],
        media: Vec::new(),
    };
    let repost_outer = XPost {
        content: XPostContent {
            post_id: 5002,
            timestamp_ms: unix_secs(1_700_000_250),
            x_user_id: 101,
            text_segments: Vec::new(),
            media: Vec::new(),
        },
        reference: Some(XPostReference::Repost(XRepostedPost {
            content: repost_inner,
            quote: None,
        })),
    };

    let quoted_inner = XPostContent {
        post_id: 4999,
        timestamp_ms: unix_secs(1_700_000_100),
        x_user_id: 103,
        text_segments: vec![make_text_segment("Quoted thesis from Carol", None)],
        media: vec![make_image_media(MEDIA_QUOTE_IMG, 320, 200)],
    };
    let quote_outer = XPost {
        content: XPostContent {
            post_id: 5000,
            timestamp_ms: unix_secs(1_700_000_150),
            x_user_id: 101,
            text_segments: vec![make_text_segment("Strong agreement on this view", None)],
            media: Vec::new(),
        },
        reference: Some(XPostReference::Quote(quoted_inner)),
    };

    let initial = InitialXState {
        x_selections: vec![make_selection(alice.clone())],
        x_limit: 5,
        x_posts: XPostsBatch {
            posts: vec![media_post, repost_outer, quote_outer],
            profiles: vec![alice, bob, carol],
        },
        ..InitialXState::default()
    };

    let (mut harness, rig) = spawn_x_harness(initial, true, FakeMediaStore::standard_fixture());

    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Read https://docs.kytrix.xyz/x-guide now"))
            && h.visible_texts()
                .iter()
                .any(|t| t.contains("Alice Quant reposted"))
            && h.visible_texts()
                .iter()
                .any(|t| t.contains("Quoted thesis from Carol"))
            && h.visible_texts()
                .iter()
                .any(|t| t.contains("Media failed to load"))
            && find_node_by_a11y(h.window(), accesskit::Role::Image, MEDIA_PHOTO_1).is_some()
            && find_node_by_a11y(h.window(), accesskit::Role::Image, MEDIA_VIDEO_THUMB).is_some()
    });
    assert!(harness.pump_until_idle(120).idle);

    assert_has_a11y_role(harness.window(), accesskit::Role::List, "X Feed");
    assert_has_a11y_role(harness.window(), accesskit::Role::ListItem, "@alice");
    assert_has_a11y_role(harness.window(), accesskit::Role::Image, "Video");
    assert_has_a11y_role(harness.window(), accesskit::Role::Image, MEDIA_PHOTO_1);
    assert_has_a11y_role(harness.window(), accesskit::Role::Image, MEDIA_PHOTO_2);
    assert_has_a11y_role(harness.window(), accesskit::Role::Image, MEDIA_VIDEO_THUMB);
    assert_has_a11y_role(harness.window(), accesskit::Role::Image, "Alice Quant");
    assert_no_visible_text_overlap(harness.window());

    let pane_node = harness
        .manager
        .stage()
        .pane_container(&harness.primary_pane)
        .expect("pane container");
    assert_non_zero_area(harness.window(), pane_node);

    let photo1_node = find_node_by_a11y(harness.window(), accesskit::Role::Image, MEDIA_PHOTO_1)
        .expect("photo 1 image node");
    let photo1_rect = LogicalRect::new(
        px(photo1_node.x),
        px(photo1_node.y),
        px(photo1_node.width),
        px(photo1_node.height),
    );
    assert_contained_within(harness.window(), photo1_node.id, pane_node, 2.0);

    let failed_tile_node = find_node_by_a11y(
        harness.window(),
        accesskit::Role::Group,
        "Media failed to load",
    )
    .expect("failed tile");
    let failed_rect = LogicalRect::new(
        px(failed_tile_node.x),
        px(failed_tile_node.y),
        px(failed_tile_node.width),
        px(failed_tile_node.height),
    );

    let before_retry_img = harness.readback();
    assert_not_blank(&before_retry_img);
    assert_region_non_uniform(&before_retry_img, photo1_rect);

    harness.spy.clear_open_urls();
    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(5), |h| {
        find_node_by_a11y(h.window(), accesskit::Role::Image, MEDIA_FLAKY).is_some()
            && !h
                .visible_texts()
                .iter()
                .any(|t| t.contains("Media failed to load"))
    });
    assert!(harness.pump_until_idle(60).idle);
    assert!(harness.spy.open_urls().is_empty());

    let after_retry_img = harness.readback();
    assert_region_non_uniform(&after_retry_img, failed_rect);
    assert_region_changed(&before_retry_img, &after_retry_img, failed_rect, 0.15);

    let text_node = find_node_by_text(harness.window(), "Read https://docs.kytrix.xyz/x-guide now")
        .expect("link tweet text node");
    harness.click(text_node.x + 110.0, text_node.y + text_node.height * 0.5);
    harness.pump_frames(2, 16.6);
    assert_eq!(
        harness.spy.open_urls(),
        vec![SmolStr::new_static(LINK_DOCS)]
    );

    harness.spy.clear_open_urls();
    harness.click(text_node.x + 8.0, text_node.y + text_node.height * 0.5);
    harness.pump_frames(2, 16.6);
    assert_eq!(
        harness.spy.open_urls(),
        vec![SmolStr::new_static("https://x.com/alice/status/5003")]
    );

    harness.spy.clear_open_urls();
    let header_node = find_node_by_text(harness.window(), "@alice").expect("author handle");
    harness.click(
        header_node.x + header_node.width * 0.5,
        header_node.y + header_node.height * 0.5,
    );
    harness.pump_frames(2, 16.6);
    assert_eq!(
        harness.spy.open_urls(),
        vec![SmolStr::new_static("https://x.com/alice/status/5003")]
    );

    harness.spy.clear_open_urls();
    let quote_text =
        find_node_by_text(harness.window(), "Quoted thesis from Carol").expect("quote text");
    harness.click(
        quote_text.x + quote_text.width * 0.5,
        quote_text.y + quote_text.height * 0.5,
    );
    harness.pump_frames(2, 16.6);
    assert_eq!(
        harness.spy.open_urls(),
        vec![SmolStr::new_static("https://x.com/carol/status/4999")]
    );

    rig.push_profile(make_profile(
        101,
        "alice",
        "Alice Quant",
        AVATAR_ALICE,
        (1_250, 42),
        (false, true),
    ));
    rig.push_profile(make_profile(
        102,
        "bob",
        "Bob Macro",
        AVATAR_BOB,
        (900, 15),
        (false, false),
    ));
    let bundled_profile = make_profile(
        104,
        "dave",
        "Dave Flows",
        AVATAR_CAROL,
        (300, 5),
        (false, false),
    );
    let quote_bundled = XPost {
        content: XPostContent {
            post_id: 5999,
            timestamp_ms: unix_secs(1_700_000_900),
            x_user_id: 101,
            text_segments: Vec::new(),
            media: Vec::new(),
        },
        reference: Some(XPostReference::Repost(XRepostedPost {
            content: XPostContent {
                post_id: 5998,
                timestamp_ms: unix_secs(1_700_000_890),
                x_user_id: 104,
                text_segments: vec![make_text_segment("Bundled Dave quote check", None)],
                media: Vec::new(),
            },
            quote: Some(XPostContent {
                post_id: 5997,
                timestamp_ms: unix_secs(1_700_000_880),
                x_user_id: 102,
                text_segments: vec![make_text_segment("Nested Bob quote", None)],
                media: Vec::new(),
            }),
        })),
    };
    rig.push_post_with_profiles(quote_bundled, vec![bundled_profile]);
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Bundled Dave quote check"))
            && h.visible_texts()
                .iter()
                .any(|t| t.contains("Nested Bob quote"))
            && h.visible_texts().iter().any(|t| t.contains("Dave Flows"))
    });

    for i in 1_u64..=55_u64 {
        let (author_id, text, media) = if i <= 25 {
            let media = if i == 6 || i == 10 {
                vec![make_image_media(MEDIA_PHOTO_2, 320, 240)]
            } else {
                Vec::new()
            };
            (
                102,
                format!(
                    "LIVE_TWEET_{i:02} macro desk liquidity note covering global rates and fx flows"
                ),
                media,
            )
        } else {
            (101, format!("LIVE_TWEET_{i:02}"), Vec::new())
        };
        rig.push_post(XPost {
            content: XPostContent {
                post_id: 6000 + i,
                timestamp_ms: unix_secs(1_700_001_000 + (i as i64) * 10),
                x_user_id: author_id,
                text_segments: vec![make_text_segment(&text, None)],
                media,
            },
            reference: None,
        });
    }
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("LIVE_TWEET_55"))
            && h.visible_texts()
                .iter()
                .any(|t| t.contains("LIVE_TWEET_54"))
    });
    assert!(harness.pump_until_idle(120).idle);

    let newest = find_node_by_text(harness.window(), "LIVE_TWEET_55").expect("newest");
    let second = find_node_by_text(harness.window(), "LIVE_TWEET_54").expect("second");
    assert!(newest.y < second.y);
    assert_no_visible_text_overlap(harness.window());

    let list_node =
        find_node_by_a11y(harness.window(), accesskit::Role::List, "X Feed").expect("list node");
    let list_rect = LogicalRect::new(
        px(list_node.x),
        px(list_node.y),
        px(list_node.width),
        px(list_node.height),
    );
    let cx = list_node.x + list_node.width * 0.5;
    let cy = list_node.y + list_node.height * 0.5;

    let before_scroll = harness.readback();
    let mut saw_oldest_kept = false;
    let mut saw_evicted = false;
    for _ in 0..14 {
        harness.wheel_px(cx, cy, 0.0, 420.0, Modifiers::empty());
        let texts = harness.visible_texts();
        if texts.iter().any(|t| t.contains("LIVE_TWEET_06")) {
            saw_oldest_kept = true;
        }
        if texts.iter().any(|t| t.contains("LIVE_TWEET_05")) {
            saw_evicted = true;
        }
    }
    let after_scroll = harness.readback();
    assert_region_changed(&before_scroll, &after_scroll, list_rect, 0.02);
    assert!(saw_oldest_kept, "expected 50th newest tweet LIVE_TWEET_06");
    assert!(!saw_evicted, "expected evicted tweet LIVE_TWEET_05 absent");
    assert_not_contains_text(harness.window(), "LIVE_TWEET_55");
    assert_no_visible_text_overlap(harness.window());

    let list_after = find_node_by_a11y(harness.window(), accesskit::Role::List, "X Feed")
        .expect("persistent list node");
    assert_eq!(list_after.id, list_node.id);

    harness.wheel_px(cx, cy, 0.0, -7000.0, Modifiers::empty());
    harness.pump_frames(3, 16.6);
    assert_contains_text(harness.window(), "LIVE_TWEET_55");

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
    let tr = thumb_rect.expect("x feed floating 3px thumb");
    let hr = hit_rect.expect("x feed hit target");
    assert!((tr[2] - 3.0).abs() < 0.2, "rest thumb width must be 3px");
    let dx = hr[0] + hr[2] * 0.5;
    let dy = hr[1] + hr[3] * 0.5;
    harness.drag((dx, dy), (dx, dy + 400.0), 6);
    harness.pump_frames(4, 16.6);
    assert_not_contains_text(harness.window(), "LIVE_TWEET_55");
    assert_eq!(
        find_node_by_a11y(harness.window(), accesskit::Role::List, "X Feed")
            .expect("persistent list node after thumb drag")
            .id,
        list_node.id
    );

    assert!(harness.pump_until_idle(60).idle);
    assert!(rig.media.call_count() >= 7);
}

#[test]
fn empty_tweets_rpc_error_and_entitlement_required_retry_recovery() {
    let alice = make_profile(
        101,
        "alice",
        "Alice Quant",
        AVATAR_ALICE,
        (100, 10),
        (false, false),
    );
    let initial = InitialXState {
        x_selections: vec![make_selection(alice)],
        x_limit: 5,
        x_posts: XPostsBatch::default(),
        subscribe_error: Some(KytrixError::EntitlementRequired),
        ..InitialXState::default()
    };

    let (mut harness, rig) = spawn_x_harness(initial, true, FakeMediaStore::standard_fixture());

    let expected_entitlement_msg = harness
        .host
        .language
        .text(KytrixError::EntitlementRequired.i18n_key());
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains(expected_entitlement_msg.as_str()))
    });
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Retry");
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(60).idle);

    rig.set_subscribe_error(None);
    rig.set_x_error(Some(KytrixError::UpstreamUnavailable));
    harness.click_a11y(accesskit::Role::Button, "Retry");
    let expected_upstream_msg = harness
        .host
        .language
        .text(KytrixError::UpstreamUnavailable.i18n_key());
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains(expected_upstream_msg.as_str()))
    });
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Retry");
    assert_no_visible_text_overlap(harness.window());

    rig.set_x_error(None);
    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("No data"))
    });
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(60).idle);
}

#[test]
fn theme_locale_timezone_resize_standard_gates_and_warm_cache_restore() {
    let alice = make_profile(
        101,
        "alice",
        "Alice Quant",
        AVATAR_ALICE,
        (1_250, 42),
        (false, true),
    );
    let bob = make_profile(
        102,
        "bob",
        "Bob Macro",
        AVATAR_BOB,
        (500, 10),
        (false, false),
    );
    let inner = XPostContent {
        post_id: 7001,
        timestamp_ms: unix_secs(1_700_000_000),
        x_user_id: 102,
        text_segments: vec![make_text_segment("Warm cache persistence check", None)],
        media: vec![make_image_media(MEDIA_PHOTO_1, 320, 240)],
    };
    let repost = XPost {
        content: XPostContent {
            post_id: 7002,
            timestamp_ms: unix_secs(1_700_000_000),
            x_user_id: 101,
            text_segments: Vec::new(),
            media: Vec::new(),
        },
        reference: Some(XPostReference::Repost(XRepostedPost {
            content: inner,
            quote: None,
        })),
    };

    let initial = InitialXState {
        x_selections: vec![make_selection(alice.clone())],
        x_limit: 5,
        x_posts: XPostsBatch {
            posts: vec![repost],
            profiles: vec![alice, bob],
        },
        ..InitialXState::default()
    };

    let source = Arc::new(TestXSource::new(initial));
    let source_for_host: Arc<dyn KytrixDataSource> =
        Arc::clone(&source) as Arc<dyn KytrixDataSource>;
    let media = FakeMediaStore::standard_fixture();
    let media_for_host: Arc<dyn MediaStore> = Arc::clone(&media) as Arc<dyn MediaStore>;

    let ws1 = WorkspaceId::generate();
    let ws2 = WorkspaceId::generate();
    let pane1 = PaneId::generate();
    let pane2 = PaneId::generate();
    let encoded = VersionedWidgetConfig::encode(&XFeedConfig).expect("encode config");
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws1.clone()),
        entries: vec![
            WorkspaceEntry {
                id: ws1.clone(),
                name: SmolStr::new_static("WS1"),
                layout: WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: pane1,
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new_static("kytrix.x_feed"),
                            config: Some(encoded.clone()),
                        },
                        follow_group: None,
                    },
                },
            },
            WorkspaceEntry {
                id: ws2.clone(),
                name: SmolStr::new_static("WS2"),
                layout: WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: pane2,
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new_static("kytrix.x_feed"),
                            config: Some(encoded),
                        },
                        follow_group: None,
                    },
                },
            },
        ],
        widget_defaults: Default::default(),
    };

    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<XFeedWidget>()
        .expect("register XFeedWidget");

    let mut harness = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        LogicalSize::new(px(1280.0), px(800.0)),
        HeadlessBackend::Auto,
        move |_rt, services, host| {
            services.insert::<dyn KytrixDataSource>(source_for_host);
            services.insert::<dyn MediaStore>(media_for_host);
            host.account.set(Some(SmolStr::new_static(TEST_USER_ID)));
        },
    );

    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Warm cache persistence check"))
            && h.visible_texts()
                .iter()
                .any(|t| t.contains("Alice Quant reposted"))
            && h.visible_texts().iter().any(|t| t.contains("1/5"))
            && find_node_by_a11y(h.window(), accesskit::Role::Image, MEDIA_PHOTO_1).is_some()
    });
    assert!(harness.pump_until_idle(120).idle);

    assert_contains_text(harness.window(), "2023-11-14 22:13:20");
    harness.set_time_zone(UtcOffset::from_hms(8, 0, 0).expect("utc+8"));
    assert_contains_text(harness.window(), "2023-11-15 06:13:20");
    assert_not_contains_text(harness.window(), "2023-11-14 22:13:20");
    harness.set_time_zone(UtcOffset::UTC);
    assert_contains_text(harness.window(), "2023-11-14 22:13:20");

    harness.set_language(Locale::ZhCn);
    assert_contains_text(harness.window(), "Alice Quant 已转贴");
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "管理 X 监控账号");
    assert_no_visible_text_overlap(harness.window());
    harness.set_language(Locale::En);
    assert_contains_text(harness.window(), "Alice Quant reposted");

    harness.run_standard_ui_gates();
    harness.resize(420.0, 340.0);
    assert_no_visible_text_overlap(harness.window());
    harness.resize(1280.0, 800.0);
    assert_no_visible_text_overlap(harness.window());

    {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("window");
        assert!(harness.manager.switch_workspace(
            &ws2,
            window,
            reactive,
            &harness.registry,
            &harness.host,
        ));
    }
    harness.pump_frame(16.6);
    {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("window");
        assert!(harness.manager.switch_workspace(
            &ws1,
            window,
            reactive,
            &harness.registry,
            &harness.host,
        ));
    }
    harness.pump_frame(16.6);
    assert_contains_text(harness.window(), "Warm cache persistence check");
    assert_contains_text(harness.window(), "1/5");
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(120).idle);
}
