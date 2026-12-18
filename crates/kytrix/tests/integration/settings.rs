use std::{collections::BTreeMap, sync::Arc, time::Duration};

use config::{
    schema::{
        AppConfig, DataTimeZone, MarketColorScheme, NamedProxyConfig, ProxyProtocol, ProxyRoute,
    },
    secret::{SecretKey, SecretStore},
};
use data_core::download::{DownloadManager, ReleaseFormat, ReleaseManifest, ReleasePlatformAsset};
use i18n::{locale::Locale, translate::Translate};
use jiff::Timestamp;
use kytrix::{
    app::services::build_proxy_table,
    settings::{
        account::{generate_gaze_avatar_svg, rasterize_svg_rgba, shorten_wallet_address},
        search::{SettingsPageId, filter_nav_items},
    },
    updater::controller::{UpdaterPhase, current_platform_key},
};
use kytrix_model::session::{
    AccountIdentity, AuthSessionState, EntitlementFeature, EntitlementValue, PlanCode,
    SessionEntitlements, WalletKind,
};
use semver::Version;
use smol_str::SmolStr;
use transport::proxy::router::{ProxyRule, RouteKey};
use ui::theme::MarketColorScheme as KitMarketColorScheme;
use url::Url;
use zeroize::Zeroizing;

use crate::harness::TestHarness;

#[test]
fn settings_search_live_theme_proxy_venues_and_account() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);

    let store = i18n_locales::catalog::embedded();
    let tr_en = Translate::new(Arc::clone(&store), Locale::En);
    let tr_zh = Translate::new(store, Locale::ZhCn);

    let proxy_hits = filter_nav_items("proxy", &tr_en);
    assert!(proxy_hits.contains(&SettingsPageId::ProxyServers));
    assert!(proxy_hits.contains(&SettingsPageId::ProxyRoutes));

    assert!(filter_nav_items("动效", &tr_zh).contains(&SettingsPageId::Appearance));
    assert!(filter_nav_items("时区", &tr_zh).contains(&SettingsPageId::TimeZone));
    assert!(filter_nav_items("长桥", &tr_zh).contains(&SettingsPageId::MarketSources));
    assert!(filter_nav_items("xyz_no_match", &tr_en).is_empty());

    h.shell
        .settings_modal_mut()
        .open(SettingsPageId::Appearance);
    h.step_ms(16.0);
    assert!(h.shell.settings_modal().is_open());

    h.shell
        .services()
        .config
        .update(|cfg: &mut AppConfig| {
            cfg.market_color_scheme = MarketColorScheme::Asia;
            cfg.reduce_motion = true;
            cfg.locale = Locale::ZhCn;
            cfg.data_time_zone = DataTimeZone::new(8).expect("utc+8");
            Ok(())
        })
        .expect("update config");
    h.sync_config();
    h.step_ms(16.0);

    let theme = h.shell.host().current_theme(h.headless.reactive());
    assert_eq!(theme.config.market_scheme, KitMarketColorScheme::Asia);
    assert!(theme.config.reduce_motion);
    assert_eq!(h.shell.host().language.translate().locale(), Locale::ZhCn);
    assert_eq!(
        h.shell
            .host()
            .current_time_zone(h.headless.reactive())
            .whole_hours(),
        8
    );

    h.rt.block_on(async {
        h.secrets
            .set(
                &SecretKey::ProxyPassword(SmolStr::new_static("corp")),
                Zeroizing::new("s3cr3t".to_owned()),
            )
            .await
            .expect("set proxy pw");
        h.secrets
            .set(
                &SecretKey::VenueCredential {
                    venue: SmolStr::new_static("longbridge"),
                    slot: SmolStr::new_static("app_key"),
                },
                Zeroizing::new("lb-key".to_owned()),
            )
            .await
            .expect("set lb key");
        h.secrets
            .set(
                &SecretKey::VenueCredential {
                    venue: SmolStr::new_static("longbridge"),
                    slot: SmolStr::new_static("app_secret"),
                },
                Zeroizing::new("lb-secret".to_owned()),
            )
            .await
            .expect("set lb secret");
        h.secrets
            .set(
                &SecretKey::VenueCredential {
                    venue: SmolStr::new_static("longbridge"),
                    slot: SmolStr::new_static("access_token"),
                },
                Zeroizing::new("lb-token".to_owned()),
            )
            .await
            .expect("set lb token");
    });

    let mut net = h.shell.services().config.current().network.clone();
    net.proxies.insert(
        SmolStr::new_static("corp"),
        NamedProxyConfig {
            protocol: ProxyProtocol::Socks5,
            host: SmolStr::new_static("127.0.0.1"),
            port: 1080,
            username: Some(SmolStr::new_static("alice")),
            has_password: true,
            resolve_dns_at_remote: true,
        },
    );
    net.default_route = ProxyRoute::System;
    net.route_overrides.insert(
        SmolStr::new_static("venue:binance"),
        ProxyRoute::Named {
            name: SmolStr::new_static("corp"),
        },
    );
    let table =
        h.rt.block_on(build_proxy_table(&net, h.secrets.as_ref(), 42));
    assert_eq!(table.generation, 42);
    assert!(matches!(table.default, ProxyRule::System));
    match table.overrides.get(&RouteKey::new_static("venue:binance")) {
        Some(ProxyRule::Socks5(ep)) => {
            assert_eq!(ep.host.as_str(), "127.0.0.1");
            assert_eq!(ep.port, 1080);
            assert!(ep.resolve_dns_at_remote);
            let auth = ep.auth.as_ref().expect("auth");
            assert_eq!(auth.username.as_str(), "alice");
            assert_eq!(auth.password.as_str(), "s3cr3t");
        }
        other => panic!("expected socks5 proxy rule, got {other:?}"),
    }

    h.shell.services().config.bump_venue_credentials();

    let eth_short = shorten_wallet_address(
        WalletKind::Ethereum,
        "0x1234567890abcdef1234567890abcdef12345678",
    );
    assert_eq!(eth_short.as_str(), "0x12345678...12345678");
    let sol_short = shorten_wallet_address(
        WalletKind::Solana,
        "So11111111111111111111111111111111111111112",
    );
    assert_eq!(sol_short.as_str(), "So111111...11111112");

    let svg = generate_gaze_avatar_svg("user-42");
    assert!(svg.contains("<svg"));
    let (rw, rh, rgba) = rasterize_svg_rgba(&svg, 64).expect("rasterize avatar");
    assert_eq!((rw, rh), (64, 64));
    assert_eq!(rgba.len(), 64 * 64 * 4);
    assert!(rgba.as_chunks::<4>().0.iter().any(|px| px[3] > 0));

    let identity = AccountIdentity {
        user_id: SmolStr::new_static("user-42"),
        wallet_kind: WalletKind::Ethereum,
        wallet_address: SmolStr::new_static("0x1234567890abcdef1234567890abcdef12345678"),
        plan: PlanCode::Pro,
    };
    h.kytrix.set_session(AuthSessionState::SignedIn(identity));
    let mut values = BTreeMap::new();
    values.insert(SmolStr::new_static("x"), EntitlementValue::Limit(50));
    h.kytrix.set_entitlements(Some(SessionEntitlements {
        revision: 1,
        plan: PlanCode::Pro,
        values,
        catalog: vec![EntitlementFeature {
            key: SmolStr::new_static("x"),
            display_name_en: SmolStr::new_static("X Accounts"),
            display_name_zh: SmolStr::new_static("X 账号跟踪"),
            description: SmolStr::new_static("Tracked X profiles"),
            unit: SmolStr::new_static("accounts"),
            min_value: 0,
            max_value: 100,
            sort_order: 1,
        }],
        next_change_at: None,
    }));
    h.shell.settings_modal_mut().open(SettingsPageId::Account);
    h.step_ms(16.0);
    assert_eq!(h.shell.host().account.current().as_deref(), Some("user-42"));
    assert_eq!(
        h.shell
            .services()
            .config
            .current()
            .account
            .as_ref()
            .map(|a| a.user_id.as_str()),
        Some("user-42")
    );

    h.kytrix.set_session(AuthSessionState::SignedOut);
    h.step_ms(16.0);
    assert!(h.shell.host().account.current().is_none());
}

#[test]
fn settings_modal_retained_shell_and_about_spinner() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut platforms = BTreeMap::new();
    platforms.insert(
        SmolStr::new_static(current_platform_key()),
        ReleasePlatformAsset {
            url: Url::parse("https://releases.kytrix.xyz/kytrix-0.2.0-setup.exe").expect("url"),
            format: ReleaseFormat::Nsis,
        },
    );
    let manifest = ReleaseManifest {
        version: Version::new(0, 2, 0),
        notes: BTreeMap::new(),
        pub_date: Some(SmolStr::new_static("2026-07-15")),
        platforms,
    };

    let mut h = TestHarness::build(false, Some(manifest.clone()), fixed);
    h.shell
        .settings_modal_mut()
        .open(SettingsPageId::Appearance);
    h.step_ms(16.0);

    let scrim0 = h.shell.settings_modal().active_scrim_node().expect("scrim");
    let modal0 = h.shell.settings_modal().active_modal_node().expect("modal");
    let search0 = h
        .shell
        .settings_modal()
        .search_input_node()
        .expect("search");

    h.shell
        .services()
        .config
        .update(|cfg: &mut AppConfig| {
            cfg.reduce_motion = true;
            Ok(())
        })
        .expect("toggle reduce motion");
    h.sync_config();
    h.step_ms(16.0);

    assert_eq!(h.shell.settings_modal().active_scrim_node(), Some(scrim0));
    assert_eq!(h.shell.settings_modal().active_modal_node(), Some(modal0));
    assert_eq!(h.shell.settings_modal().search_input_node(), Some(search0));

    h.shell
        .services()
        .config
        .update(|cfg: &mut AppConfig| {
            cfg.reduce_motion = false;
            Ok(())
        })
        .expect("restore motion");
    h.sync_config();
    h.step_ms(16.0);

    h.shell
        .settings_modal_mut()
        .set_search_query(SmolStr::new_static("about"));
    h.step_ms(16.0);
    assert_eq!(h.shell.settings_modal().active_scrim_node(), Some(scrim0));
    assert_eq!(h.shell.settings_modal().active_modal_node(), Some(modal0));
    assert_eq!(h.shell.settings_modal().search_input_node(), Some(search0));
    assert_eq!(
        h.shell.settings_modal().active_page(),
        SettingsPageId::About
    );

    h.shell.services().updater.start_download(manifest);
    h.wait_until(Duration::from_secs(3), |h| !h.downloads.tasks().is_empty());
    let task_id = h.downloads.tasks()[0].id;
    h.downloads.set_progress(task_id, 200_000, 1_000_000, 10.0);
    h.wait_until(Duration::from_secs(3), |h| {
        matches!(
            h.shell.services().updater.phase(),
            UpdaterPhase::Downloading {
                percent: Some(20),
                ..
            }
        )
    });
    h.step_ms(100.0);
    let spin0 = h
        .shell
        .settings_modal()
        .about_spinner_node()
        .expect("about spinner");
    let ang0 = h
        .headless
        .window(h.win_id)
        .expect("win")
        .node_motion(spin0)
        .rotate_rad;

    h.downloads.set_progress(task_id, 600_000, 1_000_000, 15.0);
    h.wait_until(Duration::from_secs(3), |h| {
        matches!(
            h.shell.services().updater.phase(),
            UpdaterPhase::Downloading {
                percent: Some(60),
                ..
            }
        )
    });
    h.step_ms(50.0);

    assert_eq!(h.shell.settings_modal().active_scrim_node(), Some(scrim0));
    assert_eq!(h.shell.settings_modal().active_modal_node(), Some(modal0));
    assert_eq!(h.shell.settings_modal().search_input_node(), Some(search0));
    assert_eq!(h.shell.settings_modal().about_spinner_node(), Some(spin0));
    let ang1 = h
        .headless
        .window(h.win_id)
        .expect("win")
        .node_motion(spin0)
        .rotate_rad;
    assert_ne!(ang0, ang1);
}
