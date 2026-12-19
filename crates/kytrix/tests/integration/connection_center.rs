use std::{sync::Arc, time::Duration};

use config::schema::{AppConfig, NamedProxyConfig, ProxyProtocol, ProxyRoute};
use data_core::{
    time::UnixMillis,
    ws_metrics::{WsConnectionMetrics, WsConnectionState, WsMetricKind},
};
use i18n::locale::Locale;
use jiff::Timestamp;
use kytrix::{
    app::services::ROUTE_BINANCE, chrome::connection_center::HealthTone,
    settings::search::SettingsPageId,
};
use market_model::{
    error::VenueLoadState,
    instrument::InstrumentKind,
    venue::{BINANCE_SPOT, ScopeDescriptor, VenueId, VenueMask, VenueRoute},
};
use smol_str::SmolStr;
use ui::{
    event::{KeyCode, Modifiers},
    kit::icon::IconName,
};
use widget::headless::assertions::assert_no_visible_text_overlap;

use crate::harness::{
    TestHarness, find_node_by_a11y_label, find_visible_button_by_text, make_listing, spot_caps,
};

fn ws_metric(
    id: &'static str,
    label: &'static str,
    scope: &'static str,
    state: WsConnectionState,
    rtt_ms: Option<u32>,
) -> WsConnectionMetrics {
    WsConnectionMetrics {
        id: SmolStr::new_static(id),
        label: SmolStr::new_static(label),
        short_label: SmolStr::new_static(label),
        scope: SmolStr::new_static(scope),
        kind: WsMetricKind::ActiveStream,
        state,
        rtt_ms,
        updated_at: UnixMillis::new(1_784_125_800_000).expect("ts"),
    }
}

fn idle_probe_metric(
    id: &'static str,
    label: &'static str,
    rtt_ms: Option<u32>,
) -> WsConnectionMetrics {
    WsConnectionMetrics {
        id: SmolStr::new_static(id),
        label: SmolStr::new_static(label),
        short_label: SmolStr::new_static(label),
        scope: SmolStr::new_static("probe"),
        kind: WsMetricKind::IdleProbe,
        state: WsConnectionState::Connected,
        rtt_ms,
        updated_at: UnixMillis::new(1_784_125_800_000).expect("ts"),
    }
}

#[test]
fn statusbar_responsive_chips_hysteresis_aggregation_and_health_beacon() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);
    h.resize(1280.0, 640.0);

    {
        assert!(h.shell.statusbar().right_slot_chip_nodes().is_empty());
        assert!(h.shell.statusbar().right_slot_divider_node().is_none());
        let summary_node = h
            .shell
            .statusbar()
            .right_slot_summary_node()
            .expect("summary pill");
        let texts: Vec<_> = h
            .collect_subtree_texts(summary_node)
            .into_iter()
            .map(|(_, t)| t)
            .collect();
        assert_eq!(texts, vec![SmolStr::new_static("Connected 0/5")]);
        assert_eq!(h.shell.statusbar().total_health_tone(), HealthTone::Idle);
    }

    h.market
        .set_venue_state(VenueId::Polymarket, VenueLoadState::Loaded);
    h.step_ms(16.0);
    {
        assert!(h.shell.statusbar().right_slot_chip_nodes().is_empty());
        assert!(h.shell.statusbar().right_slot_divider_node().is_none());
        let summary_node = h
            .shell
            .statusbar()
            .right_slot_summary_node()
            .expect("summary pill");
        let texts: Vec<_> = h
            .collect_subtree_texts(summary_node)
            .into_iter()
            .map(|(_, t)| t)
            .collect();
        assert_eq!(texts, vec![SmolStr::new_static("Connected 1/5")]);
    }

    h.market
        .set_venue_state(VenueId::Binance, VenueLoadState::Loaded);
    h.market
        .set_venue_state(VenueId::Okx, VenueLoadState::Loaded);
    h.market
        .set_venue_state(VenueId::Hyperliquid, VenueLoadState::Loaded);

    let _ = h.market_ws_tx.send(Arc::from(vec![
        ws_metric(
            "binance:spot",
            "Binance",
            "spot",
            WsConnectionState::Connected,
            Some(19),
        ),
        ws_metric(
            "binance:usdm",
            "Binance",
            "usd-m",
            WsConnectionState::Connected,
            Some(74),
        ),
        ws_metric(
            "okx:swap",
            "OKX",
            "swap",
            WsConnectionState::Connected,
            Some(28),
        ),
        ws_metric(
            "hyperliquid:perp",
            "Hyperliquid",
            "perp",
            WsConnectionState::Connected,
            Some(45),
        ),
    ]));
    let _ = h.kytrix_ws_tx.send(Some(ws_metric(
        "kytrix:ws",
        "Kytrix",
        "cloud",
        WsConnectionState::Connected,
        Some(12),
    )));
    for _ in 0..4 {
        h.step_ms(16.0);
    }

    assert!(!h.shell.statusbar().is_compact_mode());
    assert_eq!(
        h.shell.statusbar().active_ws_venues(),
        VenueMask::EMPTY
            .with(VenueId::Binance)
            .with(VenueId::Okx)
            .with(VenueId::Hyperliquid)
    );
    let chips0 = h.shell.statusbar().right_slot_chip_nodes();
    assert_eq!(chips0.len(), 3);
    assert_eq!(
        chips0.iter().map(|(v, _)| *v).collect::<Vec<_>>(),
        vec![VenueId::Binance, VenueId::Okx, VenueId::Hyperliquid]
    );
    let div0 = h
        .shell
        .statusbar()
        .right_slot_divider_node()
        .expect("divider in expanded mode");
    let sum0 = h
        .shell
        .statusbar()
        .right_slot_summary_node()
        .expect("summary pill");

    {
        let binance_chip = chips0[0].1;
        let win = h.headless.window(h.win_id).expect("win");
        let mut stack = vec![binance_chip];
        let mut saw_logo = false;
        while let Some(node) = stack.pop() {
            if win
                .image_content(node)
                .is_some_and(|img| img.resource_id == IconName::BrandBinance.resource_id())
            {
                saw_logo = true;
            }
            stack.extend(win.children(node));
        }
        assert!(saw_logo, "Binance chip must render BrandBinance logo");
        let chip_texts: Vec<_> = h
            .collect_subtree_texts(binance_chip)
            .into_iter()
            .map(|(_, t)| t)
            .collect();
        assert_eq!(chip_texts, vec![SmolStr::new_static("74ms")]);

        let right_texts: Vec<_> = h
            .collect_subtree_texts(h.shell.statusbar().right_slot_node())
            .into_iter()
            .map(|(_, t)| t)
            .collect();
        assert!(
            !right_texts.iter().any(|t| t.contains("12ms")),
            "Kytrix Cloud must not render as a bottom-bar chip: {right_texts:?}"
        );
        assert_no_visible_text_overlap(win);
    }

    let _ = h.market_ws_tx.send(Arc::from(vec![
        ws_metric(
            "binance:spot",
            "Binance",
            "spot",
            WsConnectionState::Connected,
            Some(19),
        ),
        ws_metric(
            "binance:usdm",
            "Binance",
            "usd-m",
            WsConnectionState::Connected,
            Some(82),
        ),
        ws_metric(
            "okx:swap",
            "OKX",
            "swap",
            WsConnectionState::Connected,
            Some(28),
        ),
        ws_metric(
            "hyperliquid:perp",
            "Hyperliquid",
            "perp",
            WsConnectionState::Connected,
            Some(45),
        ),
    ]));
    h.step_ms(16.0);
    assert_eq!(h.shell.statusbar().right_slot_chip_nodes(), chips0);
    assert_eq!(h.shell.statusbar().right_slot_divider_node(), Some(div0));
    assert_eq!(h.shell.statusbar().right_slot_summary_node(), Some(sum0));
    let binance_texts_updated: Vec<_> = h
        .collect_subtree_texts(chips0[0].1)
        .into_iter()
        .map(|(_, t)| t)
        .collect();
    assert_eq!(binance_texts_updated, vec![SmolStr::new_static("82ms")]);

    let _ = h.kytrix_ws_tx.send(Some(ws_metric(
        "kytrix:ws",
        "Kytrix",
        "cloud",
        WsConnectionState::Reconnecting,
        None,
    )));
    h.step_ms(16.0);
    assert_eq!(
        h.shell.statusbar().total_health_tone(),
        HealthTone::Danger,
        "Kytrix Cloud degradation must propagate to bottom bar total health beacon"
    );

    let _ = h.kytrix_ws_tx.send(Some(ws_metric(
        "kytrix:ws",
        "Kytrix",
        "cloud",
        WsConnectionState::Connected,
        Some(12),
    )));
    h.step_ms(16.0);

    let left_w = h
        .headless
        .window(h.win_id)
        .expect("win")
        .node_geometry(h.shell.statusbar().left_slot_node())
        .expect("left slot")
        .world_rect
        .size
        .width
        .0;
    let expanded_needed_w = 3.0 * 74.0 + 104.0;
    let threshold_root_w = left_w + 16.0 + expanded_needed_w;

    h.resize(threshold_root_w - 2.0, 640.0);
    assert!(
        h.shell.statusbar().is_compact_mode(),
        "narrow width below threshold must switch to compact mode"
    );
    assert!(h.shell.statusbar().right_slot_chip_nodes().is_empty());
    assert!(h.shell.statusbar().right_slot_divider_node().is_none());
    assert!(h.shell.statusbar().right_slot_summary_node().is_some());

    h.resize(threshold_root_w + 4.0, 640.0);
    assert!(
        h.shell.statusbar().is_compact_mode(),
        "8px hysteresis band must keep compact mode at +4px above threshold"
    );

    h.resize(threshold_root_w + 12.0, 640.0);
    assert!(
        !h.shell.statusbar().is_compact_mode(),
        "expanding past 8px hysteresis band must restore chips"
    );
    assert_eq!(h.shell.statusbar().right_slot_chip_nodes().len(), 3);
    assert!(h.shell.statusbar().right_slot_divider_node().is_some());

    h.shell
        .services()
        .config
        .update(|cfg: &mut AppConfig| {
            cfg.locale = Locale::ZhCn;
            Ok(())
        })
        .expect("set zh-CN");
    h.sync_config();
    h.step_ms(16.0);
    let zh_summary: Vec<_> = h
        .collect_subtree_texts(
            h.shell
                .statusbar()
                .right_slot_summary_node()
                .expect("summary"),
        )
        .into_iter()
        .map(|(_, t)| t)
        .collect();
    assert_eq!(zh_summary, vec![SmolStr::new_static("连接 4/5")]);
    assert_no_visible_text_overlap(h.headless.window(h.win_id).expect("win"));
}

#[test]
fn connection_center_popover_sections_and_all_actions() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);
    h.resize(1280.0, 720.0);

    h.shell
        .services()
        .config
        .update(|cfg: &mut AppConfig| {
            cfg.network.proxies.insert(
                SmolStr::new_static("hk-edge"),
                NamedProxyConfig {
                    protocol: ProxyProtocol::Http,
                    host: SmolStr::new_static("127.0.0.1"),
                    port: 7890,
                    username: None,
                    has_password: false,
                    resolve_dns_at_remote: true,
                },
            );
            cfg.network.route_overrides.insert(
                SmolStr::new_static(ROUTE_BINANCE),
                ProxyRoute::Named {
                    name: SmolStr::new_static("hk-edge"),
                },
            );
            Ok(())
        })
        .expect("seed proxy");

    let binance_spot = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    h.market.set_venue_load_fixture(
        VenueId::Binance,
        vec![ScopeDescriptor {
            route: binance_spot.clone(),
            capabilities: spot_caps(),
            has_catalog: true,
        }],
        vec![make_listing(
            binance_spot,
            "BTCUSDT",
            "BTC",
            InstrumentKind::Spot,
        )],
    );
    h.market
        .state
        .write()
        .credentials_needed
        .insert(VenueId::Longbridge, true);
    let _ = h.kytrix_ws_tx.send(Some(ws_metric(
        "kytrix:ws",
        "Kytrix",
        "cloud",
        WsConnectionState::Connected,
        Some(15),
    )));
    h.step_ms(16.0);

    let trigger = h.shell.statusbar().right_slot_node();
    h.click_node(trigger);
    for _ in 0..10 {
        h.step_ms(16.0);
    }
    assert!(h.shell.statusbar().connection_popover_open());
    let card = h
        .shell
        .statusbar()
        .active_card_node()
        .expect("connection center card");

    {
        let texts: Vec<_> = h
            .collect_subtree_texts(card)
            .into_iter()
            .map(|(_, t)| t)
            .collect();
        for expected in [
            "Connections",
            "Market Venues",
            "System Services",
            "Kytrix Cloud",
            "Binance",
            "OKX",
            "Hyperliquid",
            "Longbridge",
            "Polymarket",
            "15 ms",
        ] {
            assert!(
                texts.iter().any(|t| t == expected),
                "missing `{expected}` in Connection Center: {texts:?}"
            );
        }
        assert!(texts.iter().any(|t| t.contains("hk-edge")));
        assert_no_visible_text_overlap(h.headless.window(h.win_id).expect("win"));
    }

    let connect_btn = {
        let win = h.headless.window(h.win_id).expect("win");
        find_visible_button_by_text(win, card, "Connect").expect("connect binance btn")
    };
    h.click_node(connect_btn);
    h.wait_until(Duration::from_secs(2), |h| {
        h.shell
            .services()
            .venue_directory
            .is_loaded(VenueId::Binance)
    });
    for _ in 0..4 {
        h.step_ms(16.0);
    }
    assert_eq!(h.market.take_load_calls(), vec![VenueId::Binance]);
    assert_eq!(h.shell.statusbar().loaded_venue_count(), 1);

    let refresh_btn = {
        let win = h.headless.window(h.win_id).expect("win");
        find_node_by_a11y_label(win, card, "Refresh Catalog").expect("refresh catalog btn")
    };
    h.click_node(refresh_btn);
    h.wait_until(Duration::from_secs(2), |h| {
        !h.market.take_load_calls().is_empty()
    });
    h.step_ms(16.0);

    let disconnect_btn = {
        let win = h.headless.window(h.win_id).expect("win");
        find_visible_button_by_text(win, card, "Disconnect").expect("disconnect binance btn")
    };
    h.click_node(disconnect_btn);
    h.wait_until(Duration::from_secs(2), |h| {
        !h.shell
            .services()
            .venue_directory
            .is_loaded(VenueId::Binance)
    });
    assert_eq!(h.market.take_disconnect_calls(), vec![VenueId::Binance]);
    assert!(h.shell.manually_disconnected().contains(VenueId::Binance));

    h.market
        .set_venue_state(VenueId::Okx, VenueLoadState::Loading);
    for _ in 0..4 {
        h.step_ms(16.0);
    }
    let cancel_btn = {
        let win = h.headless.window(h.win_id).expect("win");
        find_visible_button_by_text(win, card, "Cancel").expect("cancel okx btn")
    };
    h.click_node(cancel_btn);
    for _ in 0..4 {
        h.step_ms(16.0);
    }
    assert_eq!(h.market.state.read().cancel_load_calls, vec![VenueId::Okx]);
    assert_eq!(
        h.shell.services().venue_directory.venue_state(VenueId::Okx),
        VenueLoadState::Unloaded
    );

    let creds_btn = {
        let win = h.headless.window(h.win_id).expect("win");
        find_visible_button_by_text(win, card, "Configure Credentials")
            .expect("configure credentials btn")
    };
    h.click_node(creds_btn);
    for _ in 0..6 {
        h.step_ms(16.0);
    }
    assert!(h.shell.credentials_modal().is_open());
    assert!(h.shell.credentials_modal().auto_connect_on_save());
    assert!(!h.shell.statusbar().connection_popover_open());
    assert!(h.key_down(KeyCode::Escape, Modifiers::default()));
    for _ in 0..12 {
        h.step_ms(16.0);
    }
    assert!(!h.shell.credentials_modal().is_open());

    h.click_node(trigger);
    for _ in 0..10 {
        h.step_ms(16.0);
    }
    let card_net = h
        .shell
        .statusbar()
        .active_card_node()
        .expect("connection center card");
    let net_btn = {
        let win = h.headless.window(h.win_id).expect("win");
        find_node_by_a11y_label(win, card_net, "Network Settings").expect("network settings btn")
    };
    h.click_node(net_btn);
    for _ in 0..6 {
        h.step_ms(16.0);
    }
    assert!(h.shell.settings_modal().is_open());
    assert_eq!(
        h.shell.settings_modal().active_page(),
        SettingsPageId::ProxyRoutes
    );
    assert!(h.key_down(KeyCode::Escape, Modifiers::default()));
    for _ in 0..12 {
        h.step_ms(16.0);
    }

    h.click_node(trigger);
    for _ in 0..10 {
        h.step_ms(16.0);
    }
    let card_ven = h
        .shell
        .statusbar()
        .active_card_node()
        .expect("connection center card");
    let ven_btn = {
        let win = h.headless.window(h.win_id).expect("win");
        find_node_by_a11y_label(win, card_ven, "Market Sources Settings")
            .expect("venue settings btn")
    };
    h.click_node(ven_btn);
    for _ in 0..6 {
        h.step_ms(16.0);
    }
    assert!(h.shell.settings_modal().is_open());
    assert_eq!(
        h.shell.settings_modal().active_page(),
        SettingsPageId::MarketSources
    );
    assert!(h.key_down(KeyCode::Escape, Modifiers::default()));
    for _ in 0..12 {
        h.step_ms(16.0);
    }

    h.shell
        .services()
        .config
        .update(|cfg: &mut AppConfig| {
            cfg.locale = Locale::ZhCn;
            Ok(())
        })
        .expect("set zh-CN");
    h.sync_config();
    h.click_node(trigger);
    for _ in 0..10 {
        h.step_ms(16.0);
    }
    let card_zh = h
        .shell
        .statusbar()
        .active_card_node()
        .expect("connection center zh");
    let zh_texts: Vec<_> = h
        .collect_subtree_texts(card_zh)
        .into_iter()
        .map(|(_, t)| t)
        .collect();
    assert!(zh_texts.iter().any(|t| t == "连接中心"));
    assert!(zh_texts.iter().any(|t| t == "市场数据源"));
    assert!(zh_texts.iter().any(|t| t == "系统服务"));
    assert!(zh_texts.iter().any(|t| t == "Kytrix 云服务"));
    assert_no_visible_text_overlap(h.headless.window(h.win_id).expect("win"));
}

#[test]
fn statusbar_hysteresis_boundaries_for_1_2_and_5_venues_and_zero_ws_loaded_counts() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);
    h.resize(1280.0, 640.0);

    h.shell
        .services()
        .config
        .update(|cfg: &mut AppConfig| {
            cfg.locale = Locale::ZhCn;
            Ok(())
        })
        .expect("set zh-CN");
    h.sync_config();
    h.step_ms(16.0);

    {
        assert!(h.shell.statusbar().right_slot_chip_nodes().is_empty());
        assert!(h.shell.statusbar().right_slot_divider_node().is_none());
        let sum = h
            .shell
            .statusbar()
            .right_slot_summary_node()
            .expect("summary");
        let texts: Vec<_> = h
            .collect_subtree_texts(sum)
            .into_iter()
            .map(|(_, t)| t)
            .collect();
        assert_eq!(texts, vec![SmolStr::new_static("连接 0/5")]);
    }

    h.market
        .set_venue_state(VenueId::Longbridge, VenueLoadState::Loaded);
    h.market
        .set_venue_state(VenueId::Polymarket, VenueLoadState::Loaded);
    h.step_ms(16.0);
    {
        assert!(h.shell.statusbar().right_slot_chip_nodes().is_empty());
        assert!(h.shell.statusbar().right_slot_divider_node().is_none());
        let sum = h
            .shell
            .statusbar()
            .right_slot_summary_node()
            .expect("summary");
        let texts: Vec<_> = h
            .collect_subtree_texts(sum)
            .into_iter()
            .map(|(_, t)| t)
            .collect();
        assert_eq!(texts, vec![SmolStr::new_static("连接 2/5")]);
    }

    let all_metrics = [
        ws_metric(
            "binance:spot",
            "Binance",
            "spot",
            WsConnectionState::Connected,
            Some(18),
        ),
        ws_metric(
            "okx:swap",
            "OKX",
            "swap",
            WsConnectionState::Connected,
            Some(25),
        ),
        ws_metric(
            "hyperliquid:perp",
            "Hyperliquid",
            "perp",
            WsConnectionState::Connected,
            Some(33),
        ),
        ws_metric(
            "longbridge:us",
            "Longbridge",
            "us",
            WsConnectionState::Connected,
            Some(41),
        ),
        ws_metric(
            "polymarket:predict",
            "Polymarket",
            "predict",
            WsConnectionState::Connected,
            Some(52),
        ),
    ];

    for count in [1usize, 2usize, 5usize] {
        h.resize(1280.0, 640.0);
        let slice: Vec<_> = all_metrics.iter().take(count).cloned().collect();
        let _ = h.market_ws_tx.send(Arc::from(slice));
        for _ in 0..4 {
            h.step_ms(16.0);
        }

        assert!(
            !h.shell.statusbar().is_compact_mode(),
            "wide 1280px must start expanded for {count} venues"
        );
        assert_eq!(h.shell.statusbar().right_slot_chip_nodes().len(), count);
        assert!(h.shell.statusbar().right_slot_divider_node().is_some());
        assert_no_visible_text_overlap(h.headless.window(h.win_id).expect("win"));

        let left_w = h
            .headless
            .window(h.win_id)
            .expect("win")
            .node_geometry(h.shell.statusbar().left_slot_node())
            .expect("left slot")
            .world_rect
            .size
            .width
            .0;
        let threshold_root_w = left_w + 16.0 + (count as f32) * 74.0 + 104.0;

        h.resize(threshold_root_w + 1.0, 640.0);
        assert!(
            !h.shell.statusbar().is_compact_mode(),
            "just above threshold must remain expanded for {count} venues"
        );

        h.resize(threshold_root_w + 4.0, 640.0);
        assert!(
            !h.shell.statusbar().is_compact_mode(),
            "inside 8px deadband from expanded side must not oscillate for {count} venues"
        );

        h.resize(threshold_root_w - 1.0, 640.0);
        assert!(
            h.shell.statusbar().is_compact_mode(),
            "just below threshold must enter compact mode for {count} venues"
        );
        assert!(h.shell.statusbar().right_slot_chip_nodes().is_empty());
        assert!(h.shell.statusbar().right_slot_divider_node().is_none());

        for probe_w in [
            threshold_root_w,
            threshold_root_w + 4.0,
            threshold_root_w + 7.0,
            threshold_root_w + 1.0,
        ] {
            h.resize(probe_w, 640.0);
            assert!(
                h.shell.statusbar().is_compact_mode(),
                "inside 8px hysteresis band ({probe_w} vs {threshold_root_w}) must remain compact for {count} venues"
            );
            assert!(h.shell.statusbar().right_slot_chip_nodes().is_empty());
        }

        h.resize(threshold_root_w + 8.0, 640.0);
        assert!(
            !h.shell.statusbar().is_compact_mode(),
            "at +8px hysteresis band must restore expanded chips for {count} venues"
        );
        assert_eq!(h.shell.statusbar().right_slot_chip_nodes().len(), count);
        assert!(h.shell.statusbar().right_slot_divider_node().is_some());

        h.resize(threshold_root_w + 2.0, 640.0);
        assert!(
            !h.shell.statusbar().is_compact_mode(),
            "re-entering deadband from expanded must stay expanded without oscillation for {count} venues"
        );
    }
}

#[test]
fn multiscope_ws_aggregation_and_kytrix_cloud_isolation() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);
    h.resize(1280.0, 720.0);

    h.market
        .set_venue_state(VenueId::Binance, VenueLoadState::Loaded);
    let _ = h.market_ws_tx.send(Arc::from(vec![
        ws_metric(
            "binance:spot",
            "Binance",
            "spot",
            WsConnectionState::Connected,
            Some(12),
        ),
        ws_metric(
            "binance:usdm",
            "Binance",
            "usd-m",
            WsConnectionState::Connected,
            Some(48),
        ),
    ]));
    let _ = h.kytrix_ws_tx.send(Some(ws_metric(
        "kytrix:ws",
        "Kytrix",
        "cloud",
        WsConnectionState::Reconnecting,
        Some(999),
    )));
    for _ in 0..4 {
        h.step_ms(16.0);
    }

    let chips = h.shell.statusbar().right_slot_chip_nodes();
    assert_eq!(chips.len(), 1);
    assert_eq!(chips[0].0, VenueId::Binance);
    let binance_chip_texts: Vec<_> = h
        .collect_subtree_texts(chips[0].1)
        .into_iter()
        .map(|(_, t)| t)
        .collect();
    assert_eq!(binance_chip_texts, vec![SmolStr::new_static("48ms")]);

    let right_texts: Vec<_> = h
        .collect_subtree_texts(h.shell.statusbar().right_slot_node())
        .into_iter()
        .map(|(_, t)| t)
        .collect();
    assert!(!right_texts.iter().any(|t| t.contains("12ms")));
    assert!(!right_texts.iter().any(|t| t.contains("999ms")));
    assert!(!right_texts.iter().any(|t| t.contains("Kytrix")));
    assert_eq!(h.shell.statusbar().total_health_tone(), HealthTone::Danger);

    let _ = h.kytrix_ws_tx.send(Some(ws_metric(
        "kytrix:ws",
        "Kytrix",
        "cloud",
        WsConnectionState::Connecting,
        None,
    )));
    h.step_ms(16.0);
    assert_eq!(h.shell.statusbar().total_health_tone(), HealthTone::Warning);

    let _ = h.kytrix_ws_tx.send(Some(ws_metric(
        "kytrix:ws",
        "Kytrix",
        "cloud",
        WsConnectionState::Reconnecting,
        Some(999),
    )));
    h.step_ms(16.0);

    h.click_node(h.shell.statusbar().right_slot_node());
    for _ in 0..10 {
        h.step_ms(16.0);
    }
    let card = h
        .shell
        .statusbar()
        .active_card_node()
        .expect("connection center card");
    let card_texts: Vec<_> = h
        .collect_subtree_texts(card)
        .into_iter()
        .map(|(_, t)| t)
        .collect();
    for expected in ["spot", "12 ms", "usd-m", "48 ms", "Kytrix Cloud", "999 ms"] {
        assert!(
            card_texts.iter().any(|t| t == expected),
            "missing `{expected}` in Connection Center: {card_texts:?}"
        );
    }
    assert_no_visible_text_overlap(h.headless.window(h.win_id).expect("win"));
}

#[test]
fn idle_probe_renders_in_connection_center_keeps_zero_statusbar_chips_and_drives_health_tone() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);
    h.resize(1280.0, 720.0);

    h.market
        .set_venue_state(VenueId::Binance, VenueLoadState::Loaded);
    assert_eq!(h.market.probe_idle_request_count(), 0);

    let _ = h.market_ws_tx.send(Arc::from(vec![idle_probe_metric(
        "binance:probe",
        "Binance",
        None,
    )]));
    for _ in 0..4 {
        h.step_ms(16.0);
    }
    assert!(h.shell.statusbar().right_slot_chip_nodes().is_empty());
    assert!(h.shell.statusbar().right_slot_divider_node().is_none());
    assert_eq!(h.shell.statusbar().active_ws_venues(), VenueMask::EMPTY);
    assert_eq!(h.shell.statusbar().total_health_tone(), HealthTone::Healthy);

    for (rtt, expected_tone) in [
        (59, HealthTone::Healthy),
        (60, HealthTone::Warning),
        (139, HealthTone::Warning),
        (140, HealthTone::Danger),
        (24, HealthTone::Healthy),
    ] {
        let _ = h.market_ws_tx.send(Arc::from(vec![idle_probe_metric(
            "binance:probe",
            "Binance",
            Some(rtt),
        )]));
        h.step_ms(16.0);
        assert!(h.shell.statusbar().right_slot_chip_nodes().is_empty());
        assert!(h.shell.statusbar().right_slot_divider_node().is_none());
        assert_eq!(
            h.shell.statusbar().total_health_tone(),
            expected_tone,
            "idle probe rtt={rtt} must produce {expected_tone:?}"
        );
    }

    h.click_node(h.shell.statusbar().right_slot_node());
    for _ in 0..10 {
        h.step_ms(16.0);
    }
    assert!(h.shell.statusbar().connection_popover_open());
    assert!(
        h.market.probe_idle_request_count() >= 1,
        "opening Connection Center must call probe_idle_venues()"
    );

    let card_en = h
        .shell
        .statusbar()
        .active_card_node()
        .expect("connection center card");
    let texts_en: Vec<_> = h
        .collect_subtree_texts(card_en)
        .into_iter()
        .map(|(_, t)| t)
        .collect();
    assert!(texts_en.iter().any(|t| t == "Probe"));
    assert!(texts_en.iter().any(|t| t == "24 ms"));
    assert_no_visible_text_overlap(h.headless.window(h.win_id).expect("win"));

    let _ = h.market_ws_tx.send(Arc::from(vec![idle_probe_metric(
        "binance:probe",
        "Binance",
        None,
    )]));
    h.step_ms(16.0);
    let texts_pending: Vec<_> = h
        .collect_subtree_texts(card_en)
        .into_iter()
        .map(|(_, t)| t)
        .collect();
    assert!(texts_pending.iter().any(|t| t == "Probe"));
    assert!(texts_pending.iter().any(|t| t == "..."));

    let _ = h.market_ws_tx.send(Arc::from(vec![idle_probe_metric(
        "binance:probe",
        "Binance",
        Some(24),
    )]));
    h.shell
        .services()
        .config
        .update(|cfg: &mut AppConfig| {
            cfg.locale = Locale::ZhCn;
            Ok(())
        })
        .expect("set zh-CN");
    h.sync_config();
    for _ in 0..4 {
        h.step_ms(16.0);
    }
    let card_zh = h
        .shell
        .statusbar()
        .active_card_node()
        .expect("connection center zh");
    let texts_zh: Vec<_> = h
        .collect_subtree_texts(card_zh)
        .into_iter()
        .map(|(_, t)| t)
        .collect();
    assert!(texts_zh.iter().any(|t| t == "探测"));
    assert!(texts_zh.iter().any(|t| t == "24 ms"));
    assert_no_visible_text_overlap(h.headless.window(h.win_id).expect("win"));

    let _ = h.market_ws_tx.send(Arc::from(vec![
        idle_probe_metric("binance:probe", "Binance", Some(24)),
        ws_metric(
            "binance:spot",
            "Binance",
            "spot",
            WsConnectionState::Connected,
            Some(19),
        ),
    ]));
    for _ in 0..4 {
        h.step_ms(16.0);
    }
    let chips = h.shell.statusbar().right_slot_chip_nodes();
    assert_eq!(chips.len(), 1);
    assert_eq!(chips[0].0, VenueId::Binance);
    assert!(h.shell.statusbar().right_slot_divider_node().is_some());

    let card_after = h
        .shell
        .statusbar()
        .active_card_node()
        .expect("connection center after active ws");
    let texts_after: Vec<_> = h
        .collect_subtree_texts(card_after)
        .into_iter()
        .map(|(_, t)| t)
        .collect();
    assert!(texts_after.iter().any(|t| t == "spot"));
    assert!(texts_after.iter().any(|t| t == "19 ms"));
    assert!(!texts_after.iter().any(|t| t == "探测"));
    assert!(!texts_after.iter().any(|t| t == "24 ms"));
    assert_no_visible_text_overlap(h.headless.window(h.win_id).expect("win"));
}
