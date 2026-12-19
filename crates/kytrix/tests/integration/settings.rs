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
        account::{generate_gaze_avatar_svg, rasterize_svg_rgba},
        search::{SettingsPageId, filter_nav_items, page_label},
    },
    updater::controller::{UpdaterPhase, current_platform_key},
};
use kytrix_model::session::{
    AccountIdentity, AuthSessionState, LinkedIdentity, OAuthProvider, PlanCode, PlanFeatures,
    SessionEntitlements,
};
use semver::Version;
use smol_str::SmolStr;
use transport::proxy::router::{ProxyRule, RouteKey};
use ui::{
    math::{LogicalSize, ScaleFactor, px},
    theme::MarketColorScheme as KitMarketColorScheme,
    tree::NodeId,
};
use url::Url;
use zeroize::Zeroizing;

use crate::harness::{TestHarness, find_visible_button_by_text, is_descendant};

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
    let table = h.rt.block_on(build_proxy_table(&net, h.secrets.as_ref()));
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

    h.shell.services().config.bump_longbridge_credentials();

    let svg = generate_gaze_avatar_svg("user-42");
    assert!(svg.contains("<svg"));
    let (rw, rh, rgba) = rasterize_svg_rgba(&svg, 64).expect("rasterize avatar");
    assert_eq!((rw, rh), (64, 64));
    assert_eq!(rgba.len(), 64 * 64 * 4);
    assert!(rgba.as_chunks::<4>().0.iter().any(|px| px[3] > 0));

    let identity = AccountIdentity {
        user_id: SmolStr::new_static("user-42"),
        display_name: SmolStr::new_static("Alice Trader"),
        plan: PlanCode::Pro,
        identities: vec![
            LinkedIdentity {
                provider: OAuthProvider::Google,
                display_handle: Some(SmolStr::new_static("alice@example.com")),
            },
            LinkedIdentity {
                provider: OAuthProvider::X,
                display_handle: Some(SmolStr::new_static("@alice_trades")),
            },
        ],
    };
    h.kytrix.set_session(AuthSessionState::SignedIn(identity));
    h.kytrix.set_entitlements(Some(SessionEntitlements {
        revision: 1,
        plan: PlanCode::Pro,
        features: PlanFeatures {
            news: true,
            crypto_etf: true,
            economic_calendar: true,
            fear_and_greed: true,
            pentagon_pizza_index: true,
            shipping_chokepoints: true,
            market_indices: 25,
            ethereum_wallet: 10,
            solana_wallet: 10,
            x_feed: 50,
        },
        next_change_at: None,
    }));
    h.shell.settings_modal_mut().open(SettingsPageId::Account);
    h.step_ms(16.0);
    assert_eq!(h.shell.host().account.current().as_deref(), Some("user-42"));
    {
        let cfg = h.shell.services().config.current();
        let meta = cfg.account.as_ref().expect("cached account meta");
        assert_eq!(meta.user_id.as_str(), "user-42");
        assert_eq!(meta.display_name.as_str(), "Alice Trader");
        assert_eq!(meta.plan.as_str(), "pro");
        assert_eq!(meta.identities.len(), 2);
    }

    let modal_id = h.shell.settings_modal().active_modal_node().expect("modal");
    let initial_texts: Vec<SmolStr> = h
        .collect_subtree_texts(modal_id)
        .into_iter()
        .map(|(_, t)| t)
        .collect();
    assert!(initial_texts.iter().any(|t| t == "Alice Trader"));
    assert!(initial_texts.iter().any(|t| t == "Pro"));
    assert!(
        initial_texts
            .iter()
            .any(|t| t == "Google: alice@example.com")
    );
    assert!(initial_texts.iter().any(|t| t == "X: @alice_trades"));
    assert!(
        initial_texts
            .iter()
            .any(|t| t == &tr_zh.text("shell.settings.linked_accounts"))
    );
    assert!(
        initial_texts
            .iter()
            .any(|t| t == &tr_zh.text("shell.settings.features.x_feed.name"))
    );
    assert!(initial_texts.iter().any(|t| t == "50"));

    h.kytrix
        .set_session(AuthSessionState::SignedIn(AccountIdentity {
            user_id: SmolStr::new_static("user-42"),
            display_name: SmolStr::new_static("Alice Pro"),
            plan: PlanCode::Pro,
            identities: vec![
                LinkedIdentity {
                    provider: OAuthProvider::Google,
                    display_handle: Some(SmolStr::new_static("alice@example.com")),
                },
                LinkedIdentity {
                    provider: OAuthProvider::GitHub,
                    display_handle: Some(SmolStr::new_static("alice-gh")),
                },
            ],
        }));
    h.step_ms(16.0);
    assert_eq!(h.shell.settings_modal().active_modal_node(), Some(modal_id));
    {
        let cfg = h.shell.services().config.current();
        let meta = cfg.account.as_ref().expect("updated account meta");
        assert_eq!(meta.display_name.as_str(), "Alice Pro");
        assert_eq!(meta.identities.len(), 2);
        assert_eq!(meta.identities[1].provider.as_str(), "github");
        assert_eq!(
            meta.identities[1].display_handle.as_deref(),
            Some("alice-gh")
        );
    }
    let updated_texts: Vec<SmolStr> = h
        .collect_subtree_texts(modal_id)
        .into_iter()
        .map(|(_, t)| t)
        .collect();
    assert!(updated_texts.iter().any(|t| t == "Alice Pro"));
    assert!(updated_texts.iter().any(|t| t == "GitHub: alice-gh"));

    h.kytrix
        .set_session(AuthSessionState::SignedIn(AccountIdentity {
            user_id: SmolStr::new_static("user-42"),
            display_name: SmolStr::new_static("Alice Pro"),
            plan: PlanCode::Free,
            identities: Vec::new(),
        }));
    h.step_ms(16.0);
    let empty_id_texts: Vec<SmolStr> = h
        .collect_subtree_texts(modal_id)
        .into_iter()
        .map(|(_, t)| t)
        .collect();
    assert!(
        empty_id_texts
            .iter()
            .any(|t| t == &tr_zh.text("shell.settings.no_linked_accounts"))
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

fn settings_detail_pane(h: &TestHarness) -> NodeId {
    let win = h.headless.window(h.win_id).expect("win");
    let modal = h.shell.settings_modal().active_modal_node().expect("modal");
    let modal_children = win.children(modal);
    assert_eq!(modal_children.len(), 3);
    let body = modal_children[2];
    let body_children = win.children(body);
    assert_eq!(body_children.len(), 3);
    body_children[2]
}

fn settings_body_inner(h: &TestHarness, detail_pane: NodeId) -> NodeId {
    let win = h.headless.window(h.win_id).expect("win");
    let pane_children = win.children(detail_pane);
    assert_eq!(pane_children.len(), 1);
    let scroll_outer = pane_children[0];
    let body_scroll = win.first_child(scroll_outer).expect("body scroll");
    win.first_child(body_scroll).expect("body inner")
}

#[test]
fn settings_detail_shell_no_duplicate_top_bar_and_card_title_alignment() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);
    h.shell
        .services()
        .config
        .update(|cfg: &mut AppConfig| {
            cfg.locale = Locale::ZhCn;
            Ok(())
        })
        .expect("set zh-CN");
    h.sync_config();
    h.headless.resize_window(
        h.win_id,
        LogicalSize::new(px(1602.0 / 1.25), px(1077.0 / 1.25)),
        ScaleFactor::new(1.25),
    );
    for _ in 0..4 {
        h.step_ms(16.0);
    }
    assert_eq!(
        h.headless.window(h.win_id).expect("win").viewport_px(),
        [1602, 1077]
    );

    let tr = h.shell.host().language.translate().clone();
    let pages = [
        (
            SettingsPageId::Appearance,
            Some(tr.text("settings_ui.appearance.title")),
            false,
        ),
        (
            SettingsPageId::TimeZone,
            Some(tr.text("settings_ui.data_format.time_zone")),
            true,
        ),
        (
            SettingsPageId::AiTranslation,
            Some(tr.text("settings_ui.ai.translation.title")),
            false,
        ),
        (
            SettingsPageId::ProxyServers,
            Some(tr.text("settings_ui.proxies.server_management")),
            false,
        ),
        (
            SettingsPageId::ProxyRoutes,
            Some(tr.text("settings_ui.proxies.default_proxy")),
            true,
        ),
        (
            SettingsPageId::MarketSources,
            Some(tr.text("venue.binance")),
            true,
        ),
        (SettingsPageId::About, None, true),
    ];

    let mut baseline_card_y: Option<f32> = None;
    let mut baseline_title_y: Option<f32> = None;

    for (page, expected_card_title, page_label_absent_from_detail) in pages {
        h.shell.settings_modal_mut().open(page);
        h.step_ms(16.0);
        h.step_ms(16.0);

        let detail_pane = settings_detail_pane(&h);
        let body_inner = settings_body_inner(&h, detail_pane);
        let win = h.headless.window(h.win_id).expect("win");
        let first_card = win.first_child(body_inner).expect("first section card");
        let card_y = win
            .node_geometry(first_card)
            .expect("card geom")
            .physical_rect[1];
        if let Some(exp_y) = baseline_card_y {
            assert_eq!(
                (card_y - exp_y).abs(),
                0.0,
                "first SectionCard Y mismatch on {page:?}: card_y={card_y}, expected={exp_y}"
            );
        } else {
            baseline_card_y = Some(card_y);
        }

        if let Some(expected_title) = expected_card_title {
            let hdr = win.first_child(first_card).expect("card header");
            let title_node = win.first_child(hdr).expect("card title node");
            assert_eq!(
                win.text(title_node),
                Some(expected_title.as_str()),
                "unexpected first card title on {page:?}"
            );
            let title_y = win
                .node_geometry(title_node)
                .expect("title geom")
                .physical_rect[1];
            if let Some(exp_title_y) = baseline_title_y {
                assert_eq!(
                    (title_y - exp_title_y).abs(),
                    0.0,
                    "first SectionCard title physical Y delta != 0.0 on {page:?}: title_y={title_y}, expected={exp_title_y}"
                );
            } else {
                baseline_title_y = Some(title_y);
            }
        }

        if page_label_absent_from_detail {
            let dup = page_label(page, &tr);
            let detail_texts = h.collect_subtree_texts(detail_pane);
            assert!(
                !detail_texts.iter().any(|(_, t)| t == &dup),
                "unexpected duplicate top bar label '{dup}' in detail pane for {page:?}"
            );
        }
    }
}

#[test]
fn proxy_servers_add_button_placement_empty_and_nonempty() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);
    h.shell
        .services()
        .config
        .update(|cfg: &mut AppConfig| {
            cfg.locale = Locale::ZhCn;
            Ok(())
        })
        .expect("set zh-CN");
    h.sync_config();
    h.headless.resize_window(
        h.win_id,
        LogicalSize::new(px(1602.0 / 1.25), px(1077.0 / 1.25)),
        ScaleFactor::new(1.25),
    );
    for _ in 0..4 {
        h.step_ms(16.0);
    }

    h.shell
        .settings_modal_mut()
        .open(SettingsPageId::ProxyServers);
    h.step_ms(16.0);
    h.step_ms(16.0);

    let tr = h.shell.host().language.translate().clone();
    let add_label = tr.text("settings_ui.proxies.add");
    let empty_label = tr.text("settings_ui.proxies.empty");

    let detail_pane = settings_detail_pane(&h);
    let body_inner = settings_body_inner(&h, detail_pane);
    {
        let win = h.headless.window(h.win_id).expect("win");
        let add_btn =
            find_visible_button_by_text(win, detail_pane, add_label.as_str()).expect("add btn");
        let empty_text_node = h
            .collect_subtree_texts(detail_pane)
            .into_iter()
            .find(|(_, t)| t == &empty_label)
            .map(|(n, _)| n)
            .expect("empty label");
        let add_parent = win.parent(add_btn).expect("add parent");
        let empty_parent = win.parent(empty_text_node).expect("empty parent");
        assert_eq!(add_parent, empty_parent);
        let card = win.first_child(body_inner).expect("card");
        assert_eq!(win.parent(empty_parent), Some(card));
        let empty_r = win
            .node_geometry(empty_text_node)
            .expect("empty rect")
            .physical_rect;
        let add_r = win.node_geometry(add_btn).expect("add rect").physical_rect;
        assert!(add_r[1] > empty_r[1] + empty_r[3]);
    }

    h.shell
        .services()
        .config
        .update(|cfg: &mut AppConfig| {
            cfg.network.upsert_proxy(
                SmolStr::new_static("corp"),
                NamedProxyConfig {
                    protocol: ProxyProtocol::Socks5,
                    host: SmolStr::new_static("127.0.0.1"),
                    port: 1080,
                    username: None,
                    has_password: false,
                    resolve_dns_at_remote: true,
                },
            )?;
            Ok(())
        })
        .expect("insert proxy");
    h.sync_config();
    h.step_ms(16.0);
    h.step_ms(16.0);

    let add_btn_nonempty = {
        let win = h.headless.window(h.win_id).expect("win");
        assert!(
            !h.collect_subtree_texts(detail_pane)
                .iter()
                .any(|(_, t)| t == &empty_label)
        );
        let add_btn =
            find_visible_button_by_text(win, detail_pane, add_label.as_str()).expect("add btn");
        let card = win.first_child(body_inner).expect("card");
        let card_children = win.children(card);
        assert!(card_children.len() >= 6);
        let footer = *card_children.last().expect("footer");
        let sep = card_children[card_children.len() - 2];
        let proxy_row = card_children[card_children.len() - 3];
        assert_eq!(win.parent(add_btn), Some(footer));
        let row_r = win
            .node_geometry(proxy_row)
            .expect("row rect")
            .physical_rect;
        let sep_r = win.node_geometry(sep).expect("sep rect").physical_rect;
        let add_r = win.node_geometry(add_btn).expect("add rect").physical_rect;
        assert!(sep_r[1] >= row_r[1] + row_r[3] - 0.5);
        assert!(add_r[1] > sep_r[1]);
        add_btn
    };

    h.click_node(add_btn_nonempty);
    h.step_ms(16.0);
    assert!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .open_overlay_count()
            >= 2
    );
}

fn find_visible_interactive_by_label(
    win: &ui::app::Window,
    root: NodeId,
    label: &str,
) -> Option<NodeId> {
    for n in widget::headless::assertions::dom_nodes(win) {
        if !n.visible
            || !matches!(
                n.a11y_role,
                Some(
                    accesskit::Role::Button
                        | accesskit::Role::ComboBox
                        | accesskit::Role::ListBoxOption
                )
            )
            || !is_descendant(win, n.id, root)
        {
            continue;
        }
        if n.a11y_label.as_deref() == Some(label) {
            return Some(n.id);
        }
        let mut stack = vec![n.id];
        while let Some(cur) = stack.pop() {
            if win
                .text_content(cur)
                .is_some_and(|c| c.text.as_str() == label)
            {
                return Some(n.id);
            }
            stack.extend(win.children(cur));
        }
    }
    None
}

#[test]
fn window_locale_synchronizes_on_startup_and_hot_switch() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);

    let initial_locale = h.shell.services().config.current().locale;
    assert_eq!(
        h.headless.window(h.win_id).expect("win").locale(),
        Some(initial_locale.as_str())
    );

    h.shell
        .settings_modal_mut()
        .open(SettingsPageId::Appearance);
    h.step_ms(16.0);
    h.step_ms(16.0);

    let store = i18n_locales::catalog::embedded();
    let tr_en = Translate::new(Arc::clone(&store), Locale::En);
    let tr_zh = Translate::new(store, Locale::ZhCn);

    let lang_btn_en = {
        let win = h.headless.window(h.win_id).expect("win");
        let modal = h.shell.settings_modal().active_modal_node().expect("modal");
        find_visible_interactive_by_label(
            win,
            modal,
            tr_en.text("settings_ui.appearance.language_en").as_str(),
        )
        .expect("en lang select")
    };
    h.click_node(lang_btn_en);
    h.step_ms(16.0);

    let zh_opt = {
        let win = h.headless.window(h.win_id).expect("win");
        let popup = win.top_popup_root().expect("lang popup");
        find_visible_interactive_by_label(
            win,
            popup,
            tr_en.text("settings_ui.appearance.language_zh_cn").as_str(),
        )
        .expect("zh option")
    };
    h.click_node(zh_opt);
    h.step_ms(16.0);
    h.step_ms(16.0);

    assert_eq!(h.shell.services().config.current().locale, Locale::ZhCn);
    assert_eq!(
        h.headless.window(h.win_id).expect("win").locale(),
        Some("zh-CN")
    );

    let lang_btn_zh = {
        let win = h.headless.window(h.win_id).expect("win");
        let modal = h.shell.settings_modal().active_modal_node().expect("modal");
        find_visible_interactive_by_label(
            win,
            modal,
            tr_zh.text("settings_ui.appearance.language_zh_cn").as_str(),
        )
        .expect("zh lang select")
    };
    h.click_node(lang_btn_zh);
    h.step_ms(16.0);

    let en_opt = {
        let win = h.headless.window(h.win_id).expect("win");
        let popup = win.top_popup_root().expect("lang popup");
        find_visible_interactive_by_label(
            win,
            popup,
            tr_zh.text("settings_ui.appearance.language_en").as_str(),
        )
        .expect("en option")
    };
    h.click_node(en_opt);
    h.step_ms(16.0);
    h.step_ms(16.0);

    assert_eq!(h.shell.services().config.current().locale, Locale::En);
    assert_eq!(
        h.headless.window(h.win_id).expect("win").locale(),
        Some("en")
    );
}

#[test]
fn password_only_proxy_save_bumps_network_secrets_and_propagates_to_router() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);

    h.rt.block_on(async {
        h.secrets
            .set(
                &SecretKey::ProxyPassword(SmolStr::new_static("corp")),
                Zeroizing::new("old-pw".to_owned()),
            )
            .await
            .expect("set initial proxy pw");
    });

    let mut net_rx = h.shell.services().config.subscribe_network();

    h.shell
        .services()
        .config
        .update(|cfg: &mut AppConfig| {
            cfg.network.upsert_proxy(
                SmolStr::new_static("corp"),
                NamedProxyConfig {
                    protocol: ProxyProtocol::Http,
                    host: SmolStr::new_static("127.0.0.1"),
                    port: 7890,
                    username: Some(SmolStr::new_static("alice")),
                    has_password: true,
                    resolve_dns_at_remote: false,
                },
            )?;
            cfg.network.route_overrides.insert(
                SmolStr::new_static("venue:binance"),
                ProxyRoute::Named {
                    name: SmolStr::new_static("corp"),
                },
            );
            Ok(())
        })
        .expect("seed proxy config");
    h.sync_config();

    let initial_snap = net_rx.borrow_and_update().clone();
    let initial_table = h.rt.block_on(build_proxy_table(
        &initial_snap.settings,
        h.secrets.as_ref(),
    ));
    let router = transport::proxy::router::ProxyRouter::new(
        initial_table,
        Arc::new(transport::proxy::router::DefaultSystemProxy::default()),
    );
    let binance_key = RouteKey::new_static("venue:binance");
    let okx_key = RouteKey::new_static("venue:okx");
    let target_url = Url::parse("https://api.binance.com/api/v3/ping").expect("url");
    let okx_url = Url::parse("https://www.okx.com/api/v5/public/time").expect("url");
    let bn_before = router
        .resolve(&binance_key, &target_url)
        .expect("bn before");
    let okx_before = router.resolve(&okx_key, &okx_url).expect("okx before");
    match &bn_before.proxy {
        transport::proxy::router::ResolvedProxy::Http(ep) => {
            assert_eq!(
                ep.auth.as_ref().map(|a| a.password.as_str()),
                Some("old-pw")
            );
        }
        other => panic!("expected http proxy, got {other:?}"),
    }

    h.shell
        .settings_modal_mut()
        .open(SettingsPageId::ProxyServers);
    h.step_ms(16.0);
    h.step_ms(16.0);

    let tr = h.shell.host().language.translate().clone();
    let edit_label = tr.text("settings_ui.market_participants.edit_credentials");
    let confirm_label = tr.text("common.confirm");
    let detail_pane = settings_detail_pane(&h);
    let edit_btn = {
        let win = h.headless.window(h.win_id).expect("win");
        find_visible_button_by_text(win, detail_pane, edit_label.as_str()).expect("edit btn")
    };
    h.click_node(edit_btn);
    h.step_ms(16.0);

    let pw_node = {
        h.wait_until(Duration::from_secs(3), |h| {
            let win = h.headless.window(h.win_id).expect("win");
            widget::headless::assertions::dom_nodes(win)
                .into_iter()
                .any(|n| {
                    n.visible
                        && n.a11y_role == Some(accesskit::Role::TextInput)
                        && win.editor_text(n.id).as_deref() == Some("old-pw")
                })
        });
        let win = h.headless.window(h.win_id).expect("win");
        widget::headless::assertions::dom_nodes(win)
            .into_iter()
            .rfind(|n| {
                n.visible
                    && n.a11y_role == Some(accesskit::Role::TextInput)
                    && win.editor_text(n.id).as_deref() == Some("old-pw")
            })
            .expect("password input")
            .id
    };
    h.click_node(pw_node);
    h.step_ms(16.0);
    h.type_text("-v2");
    h.step_ms(16.0);

    let confirm_btn = {
        let win = h.headless.window(h.win_id).expect("win");
        widget::headless::assertions::dom_nodes(win)
            .into_iter()
            .rfind(|n| {
                if !n.visible || n.a11y_role != Some(accesskit::Role::Button) {
                    return false;
                }
                if n.a11y_label.as_deref() == Some(confirm_label.as_str()) {
                    return true;
                }
                let mut stack = vec![n.id];
                while let Some(cur) = stack.pop() {
                    if win
                        .text_content(cur)
                        .is_some_and(|c| c.text.as_str() == confirm_label.as_str())
                    {
                        return true;
                    }
                    stack.extend(win.children(cur));
                }
                false
            })
            .expect("confirm button")
            .id
    };
    h.click_node(confirm_btn);

    h.wait_until(Duration::from_secs(3), |_| {
        net_rx.has_changed().unwrap_or(false)
    });
    let next_snap = net_rx.borrow_and_update().clone();
    assert!(next_snap.generation > initial_snap.generation);
    assert_eq!(next_snap.settings, initial_snap.settings);

    let next_table =
        h.rt.block_on(build_proxy_table(&next_snap.settings, h.secrets.as_ref()));
    let outcome = router.update_table(next_table);
    assert!(outcome.changed);
    assert!(!outcome.default_changed);
    assert_eq!(
        outcome.changed_routes.as_ref(),
        std::slice::from_ref(&binance_key)
    );

    let bn_after = router.resolve(&binance_key, &target_url).expect("bn after");
    let okx_after = router.resolve(&okx_key, &okx_url).expect("okx after");
    assert_eq!(okx_after.route_generation, okx_before.route_generation);
    match &bn_after.proxy {
        transport::proxy::router::ResolvedProxy::Http(ep) => {
            assert_eq!(
                ep.auth.as_ref().map(|a| a.password.as_str()),
                Some("old-pw-v2")
            );
        }
        other => panic!("expected http proxy, got {other:?}"),
    }
}
