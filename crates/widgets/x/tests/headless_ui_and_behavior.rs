use std::{
    collections::HashMap,
    io::Cursor,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use ahash::AHashMap;
use app_config::{
    widget::{VersionedWidgetConfig, WidgetConfig, WidgetConfigSchemaVersion, decode_or_default},
    workspace::{
        PaneContentSpec, PaneSpec, WORKSPACES_SCHEMA_VERSION, WorkspaceEntry, WorkspaceId,
        WorkspaceLayout, WorkspacesDocument,
    },
};
use bytes::Bytes;
use i18n::language::codes::LanguageCode;
use image::{ImageFormat, Rgba, RgbaImage};
use kytrix_proto::{
    ServerMessage, SessionState, event as proto_event, server_message, types::v1 as proto_types,
};
use kytrix_service_provider::service::{
    connector::KytrixServiceConnector,
    engine::{ErrorCode, XProfileEvent, XTweetEvent, XTweetTextSegment},
    fake_server::{FakeKytrixServer, FakeServiceState},
};
use smol_str::{SmolStr, format_smolstr};
use tempfile::TempDir;
use time::UtcOffset;
use tokio_util::sync::CancellationToken;
use ui_core::{
    event::{InputKind, KeyCode, KeyState, Modifiers},
    headless::HeadlessBackend,
    math::{LogicalRect, LogicalSize, px},
};
use ui_kit::{kit::IconName, theme::Appearance};
use url::Url;
use widget::{
    prelude::*,
    test_support::{
        WidgetTestHarness, assert_contained_within, assert_contains_text, assert_has_a11y_role,
        assert_no_visible_text_overlap, assert_non_zero_area, assert_not_blank,
        assert_not_contains_text, assert_region_changed, assert_region_non_uniform,
        find_node_by_a11y, find_node_by_text,
    },
};
use x::{
    MAX_TWEETS, MEDIA_MAX_BYTES, TweetFeed, X_ENTITLEMENT_KEY, XConfig, XMediaCache,
    XMediaCacheConfig, XMediaDownloader, XMediaError, XMediaFuture, XMediaTransport,
    XMediaTransportHandle, XWidget, cache_key_for_url, format_absolute_time, format_count,
    plausible_media_url, tweet_url, valid_search_query, valid_x_media_url,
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

#[derive(Clone)]
struct FakeMediaTransport {
    routes: Arc<Mutex<AHashMap<SmolStr, MockMediaBehavior>>>,
    calls: Arc<AtomicUsize>,
}

impl FakeMediaTransport {
    fn new() -> Self {
        Self {
            routes: Arc::new(Mutex::new(AHashMap::new())),
            calls: Arc::new(AtomicUsize::new(0)),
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

    fn standard_fixture() -> Self {
        let transport = Self::new();
        transport.insert_bytes(
            AVATAR_ALICE,
            make_png_bytes(48, 48, [45, 165, 255, 255], [15, 70, 145, 255]),
        );
        transport.insert_bytes(
            AVATAR_BOB,
            make_png_bytes(48, 48, [255, 130, 60, 255], [140, 40, 15, 255]),
        );
        transport.insert_bytes(
            AVATAR_CAROL,
            make_png_bytes(48, 48, [70, 215, 135, 255], [20, 95, 55, 255]),
        );
        transport.insert_bytes(
            MEDIA_PHOTO_1,
            make_png_bytes(160, 120, [245, 65, 115, 255], [40, 25, 95, 255]),
        );
        transport.insert_bytes(
            MEDIA_PHOTO_2,
            make_png_bytes(160, 120, [50, 225, 195, 255], [18, 60, 88, 255]),
        );
        transport.insert_bytes(
            MEDIA_VIDEO_THUMB,
            make_png_bytes(160, 120, [250, 195, 45, 255], [95, 35, 15, 255]),
        );
        transport.insert_fail_once(
            MEDIA_FLAKY,
            make_png_bytes(160, 120, [130, 95, 255, 255], [235, 245, 75, 255]),
        );
        transport.insert_bytes(
            MEDIA_QUOTE_IMG,
            make_png_bytes(160, 100, [85, 185, 255, 255], [25, 45, 85, 255]),
        );
        transport
    }
}

impl XMediaTransport for FakeMediaTransport {
    fn fetch<'a>(
        &'a self,
        url: &'a Url,
        _max_bytes: u64,
        cancellation: &'a CancellationToken,
    ) -> XMediaFuture<'a> {
        let url_str = SmolStr::new(url.as_str());
        let routes = Arc::clone(&self.routes);
        let calls = Arc::clone(&self.calls);
        Box::pin(async move {
            if cancellation.is_cancelled() {
                return Err(XMediaError::Cancelled);
            }
            calls.fetch_add(1, Ordering::SeqCst);
            let behavior = routes.lock().expect("routes").get(&url_str).cloned();
            match behavior {
                Some(MockMediaBehavior::Bytes(bytes)) => Ok(bytes),
                Some(MockMediaBehavior::FailThenBytes {
                    remaining_failures,
                    bytes,
                }) => {
                    let mut guard = remaining_failures.lock().expect("remaining failures");
                    if *guard > 0 {
                        *guard -= 1;
                        Err(XMediaError::Network(SmolStr::new_static(
                            "simulated transient failure",
                        )))
                    } else {
                        Ok(bytes)
                    }
                }
                None => Err(XMediaError::Network(SmolStr::new_static(
                    "unmapped media URL",
                ))),
            }
        })
    }
}

struct TestRig {
    server: Arc<FakeKytrixServer>,
    user_id: SmolStr,
    _cache_dir: TempDir,
    media: FakeMediaTransport,
}

impl TestRig {
    fn push_profile(&self, profile: proto_types::XUserProfile) {
        self.server
            .push_event(proto_event::Event::XUserProfile(profile));
    }

    fn push_post(&self, post: proto_types::XPost) {
        self.server.push_event(proto_event::Event::XPost(post));
    }

    fn push_session_quota(&self, revision: u64, limit: u32) {
        let limit_val = |v: u32| proto_types::EntitlementFeatureValue {
            value: Some(proto_types::entitlement_feature_value::Value::Limit(v)),
        };
        self.server.push_message(ServerMessage {
            message: Some(server_message::Message::SessionState(SessionState {
                entitlement_revision: revision,
                entitlement_plan_code: proto_types::EntitlementPlanCode::Plus as i32,
                entitlement_values: HashMap::from([(
                    X_ENTITLEMENT_KEY.to_owned(),
                    limit_val(limit),
                )]),
                entitlement_features: Vec::new(),
                next_change_at: None,
            })),
        });
    }

    fn set_x_error(&self, error: Option<ErrorCode>) {
        self.server
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .x_error = error;
    }

    fn set_subscribe_error(&self, error: Option<ErrorCode>) {
        self.server
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .subscribe_error = error;
    }

    fn server_selection_ids(&self) -> Vec<String> {
        self.server
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .x_selections
            .iter()
            .map(|sel| sel.x_user_id.clone())
            .collect()
    }
}

fn proto_profile(
    id: &str,
    username: &str,
    display_name: &str,
    avatar_url: &str,
    counts: (u64, u64),
    flags: (bool, bool),
) -> proto_types::XUserProfile {
    proto_types::XUserProfile {
        x_user_id: id.to_owned(),
        username: username.to_owned(),
        display_name: display_name.to_owned(),
        avatar_url: avatar_url.to_owned(),
        description: String::new(),
        followers_count: counts.0,
        following_count: counts.1,
        protected: flags.0,
        verified: flags.1,
        revision: 1,
    }
}

fn proto_selection(profile: proto_types::XUserProfile) -> proto_types::XUserSelection {
    proto_types::XUserSelection {
        x_user_id: profile.x_user_id.clone(),
        selection_status: proto_types::XUserSelectionStatus::Active as i32,
        created_at: 100,
        updated_at: 100,
        profile: Some(profile),
    }
}

fn proto_text_segment(text: &str, url: Option<&str>) -> proto_types::XPostTextSegment {
    proto_types::XPostTextSegment {
        text: text.to_owned(),
        url: url.map(str::to_owned),
    }
}

fn proto_image_media(url: &str, width: u32, height: u32) -> proto_types::XPostMedia {
    proto_types::XPostMedia {
        content: Some(proto_types::x_post_media::Content::Image(
            proto_types::x_post_media::Image {
                image_url: url.to_owned(),
                width,
                height,
            },
        )),
    }
}

fn proto_video_media(
    playback_url: &str,
    thumbnail_url: &str,
    width: u32,
    height: u32,
) -> proto_types::XPostMedia {
    proto_types::XPostMedia {
        content: Some(proto_types::x_post_media::Content::Video(
            proto_types::x_post_media::Video {
                playback_url: playback_url.to_owned(),
                thumbnail_url: thumbnail_url.to_owned(),
                width,
                height,
            },
        )),
    }
}

type ServerRigInit = Arc<Mutex<Option<(Arc<FakeKytrixServer>, SmolStr)>>>;

fn spawn_x_harness(
    initial: FakeServiceState,
    signed_in: bool,
    media: FakeMediaTransport,
) -> (WidgetTestHarness, TestRig) {
    let cache_dir = TempDir::new().expect("temp cache dir");
    let cache_path = cache_dir.path().to_path_buf();
    let media_for_service = media.clone();
    let rig_slot: ServerRigInit = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let harness = WidgetTestHarness::for_widget::<XWidget>(XConfig, move |rt, services, host| {
        let server = Arc::new(FakeKytrixServer::spawn_on(rt, initial));
        let (connector, user_id) =
            KytrixServiceConnector::spawn_for_test_server(rt, server.url.clone());
        services.insert(Arc::new(connector));
        services.insert(Arc::new(XMediaTransportHandle::new(media_for_service)));
        services.insert(Arc::new(XMediaCacheConfig::new(
            cache_path,
            512,
            512 * 1_024 * 1_024,
        )));
        if signed_in {
            host.account.set(Some(user_id.clone()));
        }
        *rig_init.lock().expect("rig slot") = Some((server, user_id));
    });
    let (server, user_id) = rig_slot
        .lock()
        .expect("rig slot")
        .take()
        .expect("test rig initialized");
    (
        harness,
        TestRig {
            server,
            user_id,
            _cache_dir: cache_dir,
            media,
        },
    )
}

fn clear_text_input(harness: &mut WidgetTestHarness, chars: usize) {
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
fn descriptor_config_allowlist_size_cap_and_sha256_disk_cache_eviction() {
    assert_eq!(XWidget::DESCRIPTOR.id.as_str(), "kytrix.x");
    assert_eq!(XWidget::DESCRIPTOR.display_name_key, "widget.names.x");
    assert_eq!(
        XWidget::DESCRIPTOR.description_key,
        Some("widget.descriptions.x")
    );
    assert_eq!(XWidget::DESCRIPTOR.category, WidgetCategory::Intelligence);
    assert_eq!(XWidget::DESCRIPTOR.icon, IconName::Globe);
    assert_eq!(XWidget::DESCRIPTOR.instrument_role, InstrumentRole::None);
    assert_eq!(XConfig::SCHEMA_VERSION, WidgetConfigSchemaVersion::V1);

    let encoded = VersionedWidgetConfig::encode(&XConfig).expect("encode config");
    let decoded: XConfig = decode_or_default(Some(encoded));
    assert_eq!(decoded, XConfig);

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
    assert!(valid_x_media_url(
        &Url::parse("https://pbs.twimg.com/media/ok.png").expect("url")
    ));
    assert!(!valid_x_media_url(
        &Url::parse("https://cdn.example.net/bad.png").expect("url")
    ));

    assert!(valid_search_query("alice"));
    assert!(!valid_search_query("   "));
    assert!(!valid_search_query("bad\nquery"));
    assert!(!valid_search_query(&"a".repeat(101)));
    assert_eq!(
        tweet_url("alice", "123456"),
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

    let mut feed = TweetFeed::new();
    for i in 1_i64..=55_i64 {
        assert!(
            feed.push(XTweetEvent {
                tweet_id: format_smolstr!("{i}"),
                timestamp: 1_700_000_000_000 + i * 1_000,
                x_user_id: SmolStr::new_static("100"),
                text_segments: vec![XTweetTextSegment {
                    text: format_smolstr!("post {i}"),
                    url: None,
                }],
                reference: None,
                media: Vec::new(),
            })
            .is_some()
        );
    }
    assert_eq!(feed.len(), MAX_TWEETS);
    assert_eq!(feed.get(0).expect("newest").tweet_id.as_str(), "55");
    assert_eq!(
        feed.get(MAX_TWEETS - 1).expect("oldest").tweet_id.as_str(),
        "6"
    );
    assert!(feed.upsert_profile(XProfileEvent {
        x_user_id: SmolStr::new_static("100"),
        username: SmolStr::new_static("alice"),
        display_name: SmolStr::new_static("Alice v2"),
        avatar_url: SmolStr::new_static(AVATAR_ALICE),
        verified: true,
        revision: 2,
    }));
    assert!(!feed.upsert_profile(XProfileEvent {
        x_user_id: SmolStr::new_static("100"),
        username: SmolStr::new_static("alice"),
        display_name: SmolStr::new_static("Alice stale"),
        avatar_url: SmolStr::new_static(AVATAR_ALICE),
        verified: false,
        revision: 1,
    }));
    assert_eq!(feed.author("100").display_name.as_str(), "Alice v2");

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    let handle = rt.handle().clone();
    rt.block_on(async {
        let dir = TempDir::new().expect("temp dir");
        std::fs::write(dir.path().join("stale.tmp"), b"leftover").expect("write stale tmp");
        let transport = FakeMediaTransport::new();
        let png_a = make_png_bytes(32, 32, [200, 40, 40, 255], [40, 200, 40, 255]);
        let png_b = make_png_bytes(32, 32, [40, 40, 200, 255], [200, 200, 40, 255]);
        let png_c = make_png_bytes(32, 32, [200, 40, 200, 255], [40, 200, 200, 255]);
        let url_a = "https://pbs.twimg.com/media/cache_a.png";
        let url_b = "https://pbs.twimg.com/media/cache_b.png";
        let url_c = "https://video.twimg.com/media/cache_c.png";
        let url_oversized = "https://pbs.twimg.com/media/too_big.png";
        transport.insert_bytes(url_a, png_a.clone());
        transport.insert_bytes(url_b, png_b.clone());
        transport.insert_bytes(url_c, png_c.clone());
        transport.insert_bytes(
            url_oversized,
            Bytes::from(vec![7u8; (MEDIA_MAX_BYTES + 1) as usize]),
        );

        let cache = XMediaCache::from_config(XMediaCacheConfig::new(
            dir.path().to_path_buf(),
            2,
            10 * 1_024 * 1_024,
        ));
        let downloader =
            XMediaDownloader::new(XMediaTransportHandle::new(transport.clone()), cache);
        let cancel = CancellationToken::new();

        assert_eq!(
            downloader
                .fetch_bytes("https://evil.example.com/x.png", false, &cancel)
                .await,
            Err(XMediaError::InvalidUrl)
        );
        assert_eq!(transport.call_count(), 0);

        assert_eq!(
            downloader.fetch_bytes(url_oversized, false, &cancel).await,
            Err(XMediaError::TooLarge)
        );
        assert_eq!(transport.call_count(), 1);
        let oversized_key = cache_key_for_url(&Url::parse(url_oversized).expect("url"));
        assert!(!dir.path().join(oversized_key.as_str()).exists());

        let (path_a, bytes_a) = downloader
            .fetch_bytes(url_a, false, &cancel)
            .await
            .expect("fetch a");
        assert_eq!(bytes_a, png_a);
        assert_eq!(transport.call_count(), 2);
        assert!(!dir.path().join("stale.tmp").exists());
        let expected_key_a = cache_key_for_url(&Url::parse(url_a).expect("url"));
        assert_eq!(
            path_a.file_name().and_then(|n| n.to_str()),
            Some(expected_key_a.as_str())
        );

        let (path_a_hit, bytes_a_hit) = downloader
            .fetch_bytes(url_a, false, &cancel)
            .await
            .expect("cache hit a");
        assert_eq!(path_a_hit, path_a);
        assert_eq!(bytes_a_hit, png_a);
        assert_eq!(transport.call_count(), 2);

        let decoded_a = downloader
            .fetch_and_decode(url_a, false, &handle, &cancel)
            .await
            .expect("decode a");
        assert_eq!(decoded_a.image.width, 32);
        assert_eq!(decoded_a.image.height, 32);
        assert_eq!(transport.call_count(), 2);

        tokio::time::sleep(Duration::from_millis(25)).await;
        let (path_b, _) = downloader
            .fetch_bytes(url_b, false, &cancel)
            .await
            .expect("fetch b");
        tokio::time::sleep(Duration::from_millis(25)).await;
        let (path_c, _) = downloader
            .fetch_bytes(url_c, false, &cancel)
            .await
            .expect("fetch c");

        assert!(path_c.exists());
        assert!(path_b.exists());
        assert!(!path_a.exists());

        let remaining_tmps = std::fs::read_dir(dir.path())
            .expect("read dir")
            .filter_map(Result::ok)
            .filter(|e| e.path().extension().is_some_and(|ext| ext == "tmp"))
            .count();
        assert_eq!(remaining_tmps, 0);
    });
}

#[test]
fn signed_out_to_sign_in_and_two_page_account_management_dialog() {
    let alice = proto_profile(
        "101",
        "alice",
        "Alice Quant",
        AVATAR_ALICE,
        (1_250, 42),
        (false, true),
    );
    let bob = proto_profile(
        "102",
        "bob",
        "Bob Macro",
        AVATAR_BOB,
        (1, 10),
        (false, false),
    );
    let locked = proto_profile(
        "103",
        "secret",
        "Locked Desk",
        AVATAR_CAROL,
        (500, 12),
        (true, false),
    );
    let initial = FakeServiceState {
        x_selections: Vec::new(),
        x_limit: 5,
        x_search_profiles: vec![alice, bob, locked],
        ..FakeServiceState::default()
    };

    let (mut harness, rig) =
        spawn_x_harness(initial, false, FakeMediaTransport::standard_fixture());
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
    assert_eq!(rig.server_selection_ids(), vec!["101".to_owned()]);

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
    assert_eq!(rig.server_selection_ids(), vec!["101".to_owned()]);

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
    assert_eq!(
        rig.server_selection_ids(),
        vec!["101".to_owned(), "102".to_owned()]
    );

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
    assert_eq!(rig.server_selection_ids(), vec!["102".to_owned()]);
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
    let alice = proto_profile(
        "101",
        "alice",
        "Alice Quant",
        AVATAR_ALICE,
        (1_250, 42),
        (false, true),
    );
    let bob = proto_profile(
        "102",
        "bob",
        "Bob Macro",
        AVATAR_BOB,
        (900, 15),
        (false, false),
    );
    let carol = proto_profile(
        "103",
        "carol",
        "Carol Desk",
        AVATAR_CAROL,
        (400, 20),
        (false, true),
    );

    let media_post = proto_types::XPost {
        post_id: "5003".to_owned(),
        timestamp: 1_700_000_300,
        x_user_id: "101".to_owned(),
        text_segments: vec![
            proto_text_segment("Read ", None),
            proto_text_segment("https://docs.kytrix.xyz/x-guide", Some(LINK_DOCS)),
            proto_text_segment(" now", None),
        ],
        reference: None,
        media: vec![
            proto_image_media(MEDIA_PHOTO_1, 320, 240),
            proto_image_media(MEDIA_PHOTO_2, 320, 240),
            proto_video_media(
                "https://video.twimg.com/ext_tw_video/v1.mp4",
                MEDIA_VIDEO_THUMB,
                320,
                240,
            ),
            proto_image_media(MEDIA_FLAKY, 320, 240),
        ],
    };

    let repost_inner = proto_types::XPost {
        post_id: "5001".to_owned(),
        timestamp: 1_700_000_200,
        x_user_id: "102".to_owned(),
        text_segments: vec![proto_text_segment("Macro CPI headline print", None)],
        reference: None,
        media: Vec::new(),
    };
    let repost_outer = proto_types::XPost {
        post_id: "5002".to_owned(),
        timestamp: 1_700_000_250,
        x_user_id: "101".to_owned(),
        text_segments: Vec::new(),
        reference: Some(proto_types::x_post::Reference::Repost(Box::new(
            repost_inner,
        ))),
        media: Vec::new(),
    };

    let quoted_inner = proto_types::XPost {
        post_id: "4999".to_owned(),
        timestamp: 1_700_000_100,
        x_user_id: "103".to_owned(),
        text_segments: vec![proto_text_segment("Quoted thesis from Carol", None)],
        reference: None,
        media: vec![proto_image_media(MEDIA_QUOTE_IMG, 320, 200)],
    };
    let quote_outer = proto_types::XPost {
        post_id: "5000".to_owned(),
        timestamp: 1_700_000_150,
        x_user_id: "101".to_owned(),
        text_segments: vec![proto_text_segment("Strong agreement on this view", None)],
        reference: Some(proto_types::x_post::Reference::Quote(Box::new(
            quoted_inner,
        ))),
        media: Vec::new(),
    };

    let initial = FakeServiceState {
        x_selections: vec![proto_selection(alice.clone())],
        x_limit: 5,
        x_posts: proto_types::XPosts {
            posts: vec![media_post, repost_outer, quote_outer],
            profiles: vec![alice, bob, carol],
        },
        ..FakeServiceState::default()
    };

    let (mut harness, rig) = spawn_x_harness(initial, true, FakeMediaTransport::standard_fixture());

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

    assert_has_a11y_role(harness.window(), accesskit::Role::List, "X (Twitter) Posts");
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

    rig.push_profile(proto_profile(
        "101",
        "alice",
        "Alice Quant",
        AVATAR_ALICE,
        (1_250, 42),
        (false, true),
    ));
    rig.push_profile(proto_profile(
        "102",
        "bob",
        "Bob Macro",
        AVATAR_BOB,
        (900, 15),
        (false, false),
    ));
    for i in 1_i64..=55_i64 {
        let (author_id, text, media) = if i <= 25 {
            let media = if i == 6 || i == 10 {
                vec![proto_image_media(MEDIA_PHOTO_2, 320, 240)]
            } else {
                Vec::new()
            };
            (
                "102",
                format!(
                    "LIVE_TWEET_{i:02} macro desk liquidity note covering global rates and fx flows"
                ),
                media,
            )
        } else {
            ("101", format!("LIVE_TWEET_{i:02}"), Vec::new())
        };
        rig.push_post(proto_types::XPost {
            post_id: format!("{}", 6000 + i),
            timestamp: 1_700_001_000 + i * 10,
            x_user_id: author_id.to_owned(),
            text_segments: vec![proto_text_segment(&text, None)],
            reference: None,
            media,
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

    let list_node = find_node_by_a11y(harness.window(), accesskit::Role::List, "X (Twitter) Posts")
        .expect("list node");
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
    assert!(harness.pump_until_idle(60).idle);
    assert!(rig.media.call_count() >= 7);
}

#[test]
fn empty_tweets_rpc_error_and_entitlement_required_retry_recovery() {
    let alice = proto_profile(
        "101",
        "alice",
        "Alice Quant",
        AVATAR_ALICE,
        (100, 10),
        (false, false),
    );
    let initial = FakeServiceState {
        x_selections: vec![proto_selection(alice.clone())],
        x_limit: 5,
        x_posts: proto_types::XPosts::default(),
        subscribe_error: Some(ErrorCode::EntitlementRequired),
        ..FakeServiceState::default()
    };

    let (mut harness, rig) = spawn_x_harness(initial, true, FakeMediaTransport::standard_fixture());

    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("The current account is not entitled to this feature"))
    });
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Retry");
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(60).idle);

    rig.set_subscribe_error(None);
    rig.set_x_error(Some(ErrorCode::UpstreamUnavailable));
    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("The upstream service is unavailable"))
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
    let alice = proto_profile(
        "101",
        "alice",
        "Alice Quant",
        AVATAR_ALICE,
        (1_250, 42),
        (false, true),
    );
    let bob = proto_profile(
        "102",
        "bob",
        "Bob Macro",
        AVATAR_BOB,
        (500, 10),
        (false, false),
    );
    let inner = proto_types::XPost {
        post_id: "7001".to_owned(),
        timestamp: 1_700_000_000,
        x_user_id: "102".to_owned(),
        text_segments: vec![proto_text_segment("Warm cache persistence check", None)],
        reference: None,
        media: vec![proto_image_media(MEDIA_PHOTO_1, 320, 240)],
    };
    let repost = proto_types::XPost {
        post_id: "7002".to_owned(),
        timestamp: 1_700_000_000,
        x_user_id: "101".to_owned(),
        text_segments: Vec::new(),
        reference: Some(proto_types::x_post::Reference::Repost(Box::new(inner))),
        media: Vec::new(),
    };

    let initial = FakeServiceState {
        x_selections: vec![proto_selection(alice.clone())],
        x_limit: 5,
        x_posts: proto_types::XPosts {
            posts: vec![repost],
            profiles: vec![alice, bob],
        },
        ..FakeServiceState::default()
    };

    let cache_dir = TempDir::new().expect("temp cache dir");
    let cache_path = cache_dir.path().to_path_buf();
    let media = FakeMediaTransport::standard_fixture();

    let ws1 = WorkspaceId::generate();
    let ws2 = WorkspaceId::generate();
    let pane1 = PaneId::generate();
    let pane2 = PaneId::generate();
    let encoded = VersionedWidgetConfig::encode(&XConfig).expect("encode config");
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
                            widget_id: SmolStr::new_static("kytrix.x"),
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
                            widget_id: SmolStr::new_static("kytrix.x"),
                            config: Some(encoded),
                        },
                        follow_group: None,
                    },
                },
            },
        ],
    };

    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<XWidget>()
        .expect("register XWidget");

    let server_slot: Arc<Mutex<Option<Arc<FakeKytrixServer>>>> = Arc::new(Mutex::new(None));
    let server_init = Arc::clone(&server_slot);
    let mut harness = WidgetTestHarness::for_workspace(
        registry,
        doc,
        LogicalSize::new(px(1280.0), px(800.0)),
        HeadlessBackend::CpuReference,
        move |rt, services, host| {
            let server = Arc::new(FakeKytrixServer::spawn_on(rt, initial));
            let (connector, user_id) =
                KytrixServiceConnector::spawn_for_test_server(rt, server.url.clone());
            services.insert(Arc::new(connector));
            services.insert(Arc::new(XMediaTransportHandle::new(media)));
            services.insert(Arc::new(XMediaCacheConfig::new(
                cache_path,
                512,
                512 * 1_024 * 1_024,
            )));
            host.account.set(Some(user_id));
            *server_init.lock().expect("server slot") = Some(server);
        },
    );
    let _server_guard = server_slot.lock().expect("server slot").take();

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

    harness.set_language(LanguageCode::ZhCn);
    assert_contains_text(harness.window(), "Alice Quant 已转贴");
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "管理 X 监控账号");
    assert_no_visible_text_overlap(harness.window());
    harness.set_language(LanguageCode::En);
    assert_contains_text(harness.window(), "Alice Quant reposted");

    harness.set_appearance(Appearance::Light);
    assert_no_visible_text_overlap(harness.window());
    harness.set_appearance(Appearance::Dark);

    harness.run_standard_ui_gates();
    harness.resize(420.0, 340.0);
    assert_no_visible_text_overlap(harness.window());
    harness.resize(1280.0, 800.0);
    assert_no_visible_text_overlap(harness.window());

    {
        let (window, reactive) = harness
            .headless
            .app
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
            .app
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
