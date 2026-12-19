use std::{sync::Arc, time::Duration};

use config::schema::{AppConfig, NamedProxyConfig, ProxyProtocol, ProxyRoute};
use data_core::{
    time::UnixMillis,
    ws_metrics::{WsConnectionMetrics, WsConnectionState, WsMetricKind},
};
use i18n::locale::Locale;
use jiff::Timestamp;
use kytrix::{
    app::services::{ROUTE_BINANCE, ROUTE_HYPERLIQUID, ROUTE_LONGBRIDGE, ROUTE_OKX},
    brand::BrandAsset,
    chrome::{
        connection_center::{CONNECTION_CENTER_WIDTH, brand_icon_for_venue, venue_from_metric_id},
        statusbar::{CHIP_BUDGET_PX, COMPACT_HYSTERESIS_PX, SUMMARY_AND_DIVIDER_BUDGET_PX},
    },
    settings::search::SettingsPageId,
};
use kytrix_client::endpoints::ROUTE_KYTRIX;
use market_model::{
    error::{MarketError, VenueLoadState},
    instrument::InstrumentKind,
    venue::{BINANCE_SPOT, ScopeDescriptor, VenueId, VenueRoute},
};
use smol_str::SmolStr;
use ui::{
    app::Window,
    color::Color,
    event::{KeyCode, Modifiers},
    kit::icon::IconName,
    resources::ResourceId,
    tree::NodeId,
};
use widget::headless::assertions::assert_no_visible_text_overlap;

use crate::harness::{
    TestHarness, assert_color_close, find_node_by_a11y_label, is_descendant, make_listing,
    spot_caps,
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

fn set_locale(h: &mut TestHarness, locale: Locale) {
    h.shell
        .services()
        .config
        .update(|cfg: &mut AppConfig| {
            cfg.locale = locale;
            Ok(())
        })
        .expect("set locale");
    h.sync_config();
    for _ in 0..4 {
        h.step_ms(16.0);
    }
}

fn subtree_chart_count(win: &Window, root: NodeId) -> usize {
    let mut stack = vec![root];
    let mut count = 0usize;
    while let Some(node) = stack.pop() {
        if win.chart_content(node).is_some() {
            count += 1;
        }
        stack.extend(win.children(node));
    }
    count
}

fn subtree_images(win: &Window, root: NodeId) -> Vec<(NodeId, ResourceId, Color)> {
    let mut stack = vec![root];
    let mut out = Vec::new();
    while let Some(node) = stack.pop() {
        if let Some(img) = win.image_content(node) {
            out.push((node, img.resource_id, img.tint));
        }
        stack.extend(win.children(node));
    }
    out
}

fn subtree_texts_with_colors(win: &Window, root: NodeId) -> Vec<(NodeId, SmolStr, Option<Color>)> {
    let mut stack = vec![root];
    let mut out = Vec::new();
    while let Some(node) = stack.pop() {
        if let Some(content) = win.text_content(node) {
            let color = content.style_override.as_ref().map(|s| s.color);
            out.push((node, content.text.clone(), color));
        }
        stack.extend(win.children(node));
    }
    out
}

fn subtree_buttons(win: &Window, root: NodeId) -> Vec<NodeId> {
    let mut stack = vec![root];
    let mut out = Vec::new();
    while let Some(node) = stack.pop() {
        if win.a11y_role(node) == Some(accesskit::Role::Button) {
            out.push(node);
        }
        for child in win.children(node).into_iter().rev() {
            stack.push(child);
        }
    }
    out
}

fn subtree_alert_banners(win: &Window, root: NodeId) -> Vec<NodeId> {
    let mut stack = vec![root];
    let mut out = Vec::new();
    while let Some(node) = stack.pop() {
        if win.a11y_role(node) == Some(accesskit::Role::Alert) {
            out.push(node);
        }
        stack.extend(win.children(node));
    }
    out
}

fn assert_badge_spec(
    win: &Window,
    card: NodeId,
    expected_label: &str,
    expected_fg: Color,
    expected_bg: Color,
) {
    let top_row = win.children(card)[0];
    let left = win.children(top_row)[0];
    let badge_box = *win.children(left).last().expect("badge box in header left");
    let vis = win.visual_style(badge_box).expect("badge visual");
    assert_color_close(vis.background, expected_bg);
    let texts = subtree_texts_with_colors(win, badge_box);
    assert_eq!(
        texts.len(),
        1,
        "badge must have single label text: {texts:?}"
    );
    assert_eq!(texts[0].1.as_str(), expected_label);
    assert_color_close(texts[0].2.expect("badge text color"), expected_fg);
    assert_eq!(subtree_chart_count(win, badge_box), 0);
}

fn open_connection_center(h: &mut TestHarness) -> NodeId {
    let trigger = h.shell.statusbar().right_slot_node();
    h.click_node(trigger);
    for _ in 0..12 {
        h.step_ms(16.0);
    }
    assert!(h.shell.statusbar().connection_popover_open());
    h.shell
        .statusbar()
        .active_card_node()
        .expect("connection center card")
}

#[test]
fn statusbar_unified_button_zero_beacons_network_summary_and_hysteresis() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);
    h.resize(1280.0, 720.0);

    let theme = h.shell.host().current_theme(h.headless.reactive());
    let p = theme.palette;

    {
        let win = h.headless.window(h.win_id).expect("win");
        let right_slot = h.shell.statusbar().right_slot_node();
        assert_eq!(
            subtree_chart_count(win, right_slot),
            0,
            "StatusBar right_slot must contain zero StatusBeacon/ChartContent nodes"
        );
        assert!(h.shell.statusbar().right_slot_chip_nodes().is_empty());
        assert!(h.shell.statusbar().right_slot_divider_node().is_none());

        let sum = h
            .shell
            .statusbar()
            .right_slot_summary_node()
            .expect("summary node");
        assert!(
            win.visual_style(sum)
                .expect("sum vis")
                .background
                .is_transparent()
        );
        let imgs = subtree_images(win, sum);
        assert_eq!(imgs.len(), 1);
        assert_eq!(imgs[0].1, IconName::Network.resource_id());
        assert_color_close(imgs[0].2, p.text_muted);

        let texts = subtree_texts_with_colors(win, sum);
        assert_eq!(texts.len(), 1);
        assert_eq!(texts[0].1.as_str(), "0/5");
        assert_color_close(texts[0].2.expect("summary text color"), p.text_muted);
        assert_no_visible_text_overlap(win);
    }

    h.market.set_venue_state(
        VenueId::Binance,
        VenueLoadState::Failed(MarketError::Timeout),
    );
    let _ = h.kytrix_ws_tx.send(Some(ws_metric(
        "kytrix:ws",
        "Kytrix",
        "Intel",
        WsConnectionState::Reconnecting,
        None,
    )));
    for _ in 0..4 {
        h.step_ms(16.0);
    }
    {
        let win = h.headless.window(h.win_id).expect("win");
        let sum = h
            .shell
            .statusbar()
            .right_slot_summary_node()
            .expect("summary");
        let imgs = subtree_images(win, sum);
        assert_color_close(imgs[0].2, p.text_muted);
        let texts = subtree_texts_with_colors(win, sum);
        assert_eq!(texts[0].1.as_str(), "0/5");
        assert_color_close(texts[0].2.expect("color"), p.text_muted);
    }

    h.market
        .set_venue_state(VenueId::Polymarket, VenueLoadState::Loaded);
    h.step_ms(16.0);
    {
        let win = h.headless.window(h.win_id).expect("win");
        assert!(h.shell.statusbar().right_slot_chip_nodes().is_empty());
        assert!(h.shell.statusbar().right_slot_divider_node().is_none());
        let sum = h
            .shell
            .statusbar()
            .right_slot_summary_node()
            .expect("summary");
        let imgs = subtree_images(win, sum);
        assert_eq!(imgs[0].1, IconName::Network.resource_id());
        assert_color_close(imgs[0].2, p.text_secondary);
        let texts = subtree_texts_with_colors(win, sum);
        assert_eq!(texts[0].1.as_str(), "1/5");
        assert_color_close(texts[0].2.expect("color"), p.text_secondary);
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
            Some(155),
        ),
        ws_metric(
            "longbridge:us",
            "Longbridge",
            "us",
            WsConnectionState::Reconnecting,
            Some(40),
        ),
    ]));
    for _ in 0..4 {
        h.step_ms(16.0);
    }

    let chips0 = h.shell.statusbar().right_slot_chip_nodes();
    assert_eq!(chips0.len(), 4);
    assert_eq!(
        chips0.iter().map(|(v, _)| *v).collect::<Vec<_>>(),
        vec![
            VenueId::Binance,
            VenueId::Okx,
            VenueId::Hyperliquid,
            VenueId::Longbridge,
        ]
    );
    {
        let win = h.headless.window(h.win_id).expect("win");
        let right_slot = h.shell.statusbar().right_slot_node();
        assert_eq!(subtree_chart_count(win, right_slot), 0);

        let expected_chips = [
            (VenueId::Binance, "74ms", p.warning),
            (VenueId::Okx, "28ms", p.success),
            (VenueId::Hyperliquid, "155ms", p.danger),
            (VenueId::Longbridge, "40ms", p.danger),
        ];
        for ((venue, chip_node), (exp_venue, exp_rtt, exp_color)) in
            chips0.iter().zip(expected_chips.iter())
        {
            assert_eq!(venue, exp_venue);
            assert!(
                win.visual_style(*chip_node)
                    .expect("chip vis")
                    .background
                    .is_transparent()
            );
            let imgs = subtree_images(win, *chip_node);
            assert_eq!(imgs.len(), 1);
            assert_eq!(imgs[0].1, brand_icon_for_venue(*venue).resource_id());
            let texts = subtree_texts_with_colors(win, *chip_node);
            assert_eq!(texts.len(), 1);
            assert_eq!(texts[0].1.as_str(), *exp_rtt);
            assert_color_close(texts[0].2.expect("rtt color"), *exp_color);
        }

        let right_texts = subtree_texts_with_colors(win, right_slot);
        assert!(
            !right_texts
                .iter()
                .any(|(_, t, _)| t.contains("Connected") || t.contains("连接")),
            "StatusBar summary must not contain Connected/连接: {right_texts:?}"
        );
        assert!(
            right_texts.iter().any(|(_, t, _)| t == "4/5"),
            "missing 4/5 summary: {right_texts:?}"
        );
        assert_no_visible_text_overlap(win);
    }

    let first_chip_center = h.node_center(chips0[0].1);
    {
        let win = h.headless.window(h.win_id).expect("win");
        let right_slot = h.shell.statusbar().right_slot_node();
        assert!(
            win.visual_style(right_slot)
                .expect("rest vis")
                .background
                .is_transparent()
        );
    }
    h.move_pointer(first_chip_center);
    for _ in 0..16 {
        h.step_ms(16.0);
    }
    {
        let win = h.headless.window(h.win_id).expect("win");
        let right_slot = h.shell.statusbar().right_slot_node();
        assert!(win.is_hovered(right_slot));
        let hover_fill = win
            .node_motion(right_slot)
            .fill
            .expect("unified right_slot hover fill");
        assert_color_close(hover_fill, p.hover_veil);
        for (_, chip_node) in &chips0 {
            assert!(
                win.visual_style(*chip_node)
                    .expect("chip vis")
                    .background
                    .is_transparent()
            );
        }
        let sum = h
            .shell
            .statusbar()
            .right_slot_summary_node()
            .expect("summary");
        assert!(
            win.visual_style(sum)
                .expect("sum vis")
                .background
                .is_transparent()
        );
    }

    h.click_point(first_chip_center);
    for _ in 0..12 {
        h.step_ms(16.0);
    }
    assert!(
        h.shell.statusbar().connection_popover_open(),
        "clicking left venue chip area of unified right_slot must open Connection Center"
    );
    {
        let win = h.headless.window(h.win_id).expect("win");
        let right_slot = h.shell.statusbar().right_slot_node();
        assert_eq!(subtree_chart_count(win, right_slot), 0);
        assert_color_close(
            win.visual_style(right_slot).expect("open vis").background,
            p.accent_soft,
        );
        for (_, chip_node) in h.shell.statusbar().right_slot_chip_nodes() {
            assert!(
                win.visual_style(chip_node)
                    .expect("inner chip vis")
                    .background
                    .is_transparent()
            );
        }
        let sum = h
            .shell
            .statusbar()
            .right_slot_summary_node()
            .expect("summary");
        assert!(
            win.visual_style(sum)
                .expect("inner summary vis")
                .background
                .is_transparent()
        );
    }

    h.click_point(first_chip_center);
    for _ in 0..12 {
        h.step_ms(16.0);
    }
    assert!(!h.shell.statusbar().connection_popover_open());
    {
        let win = h.headless.window(h.win_id).expect("win");
        let right_slot = h.shell.statusbar().right_slot_node();
        assert!(
            win.visual_style(right_slot)
                .expect("closed vis")
                .background
                .is_transparent()
        );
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

    for locale in [Locale::En, Locale::ZhCn] {
        set_locale(&mut h, locale);
        for count in [1usize, 2usize, 5usize] {
            h.resize(1280.0, 720.0);
            let slice: Vec<_> = all_metrics.iter().take(count).cloned().collect();
            let _ = h.market_ws_tx.send(Arc::from(slice));
            for _ in 0..4 {
                h.step_ms(16.0);
            }

            assert!(!h.shell.statusbar().is_compact_mode());
            assert_eq!(h.shell.statusbar().right_slot_chip_nodes().len(), count);
            assert!(h.shell.statusbar().right_slot_divider_node().is_some());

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
            let threshold_root_w =
                left_w + 16.0 + (count as f32) * CHIP_BUDGET_PX + SUMMARY_AND_DIVIDER_BUDGET_PX;

            h.resize(threshold_root_w + 1.0, 720.0);
            assert!(
                !h.shell.statusbar().is_compact_mode(),
                "above threshold must stay expanded ({locale:?}, count={count})"
            );

            h.resize(threshold_root_w + COMPACT_HYSTERESIS_PX * 0.5, 720.0);
            assert!(!h.shell.statusbar().is_compact_mode());

            h.resize(threshold_root_w - 1.0, 720.0);
            assert!(
                h.shell.statusbar().is_compact_mode(),
                "below threshold must switch compact ({locale:?}, count={count})"
            );
            assert!(h.shell.statusbar().right_slot_chip_nodes().is_empty());
            assert!(h.shell.statusbar().right_slot_divider_node().is_none());
            {
                let win = h.headless.window(h.win_id).expect("win");
                let right_slot = h.shell.statusbar().right_slot_node();
                assert_eq!(subtree_chart_count(win, right_slot), 0);
                let right_texts = subtree_texts_with_colors(win, right_slot);
                assert!(
                    !right_texts
                        .iter()
                        .any(|(_, t, _)| t.contains("Connected") || t.contains("连接")),
                    "compact summary must remain monochrome icon + count: {right_texts:?}"
                );
                assert_no_visible_text_overlap(win);
            }

            for probe_w in [
                threshold_root_w,
                threshold_root_w + COMPACT_HYSTERESIS_PX * 0.5,
                threshold_root_w + COMPACT_HYSTERESIS_PX - 1.0,
            ] {
                h.resize(probe_w, 720.0);
                assert!(
                    h.shell.statusbar().is_compact_mode(),
                    "inside 8px hysteresis band ({probe_w}) must stay compact ({locale:?}, count={count})"
                );
            }

            h.resize(threshold_root_w + COMPACT_HYSTERESIS_PX + 0.5, 720.0);
            assert!(
                !h.shell.statusbar().is_compact_mode(),
                "past 8px hysteresis must expand ({locale:?}, count={count})"
            );
            assert_eq!(h.shell.statusbar().right_slot_chip_nodes().len(), count);
            assert!(h.shell.statusbar().right_slot_divider_node().is_some());

            h.resize(threshold_root_w + 2.0, 720.0);
            assert!(
                !h.shell.statusbar().is_compact_mode(),
                "re-entering deadband from expanded must stay expanded ({locale:?}, count={count})"
            );
        }
    }
}

#[test]
fn connection_center_venue_cards_layout_all_states_icons_tooltips_and_error_banner() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);
    h.resize(1280.0, 900.0);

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
    h.step_ms(16.0);

    let theme = h.shell.host().current_theme(h.headless.reactive());
    let p = theme.palette;

    for locale in [Locale::En, Locale::ZhCn] {
        let is_zh = locale == Locale::ZhCn;
        let lbl_disconnected = if is_zh { "未连接" } else { "Disconnected" };
        let lbl_connecting = if is_zh { "连接中" } else { "Connecting" };
        let lbl_connected = if is_zh { "已连接" } else { "Connected" };
        let lbl_creds_req = if is_zh {
            "需要 API 凭据"
        } else {
            "Credentials required"
        };
        let lbl_failed = if is_zh { "连接失败" } else { "Failed" };
        let tip_connect = if is_zh { "连接" } else { "Connect" };
        let tip_cancel = if is_zh { "取消" } else { "Cancel" };
        let tip_refresh = if is_zh {
            "刷新目录"
        } else {
            "Refresh Catalog"
        };
        let tip_disconnect = if is_zh { "断开" } else { "Disconnect" };
        let tip_creds = if is_zh {
            "配置凭据"
        } else {
            "Configure Credentials"
        };
        let tip_retry = if is_zh { "重试" } else { "Retry" };
        let err_timeout_detail = if is_zh {
            "网络请求超时"
        } else {
            "The network request timed out"
        };
        let err_network_detail = if is_zh {
            "行情网络请求失败：tls reset"
        } else {
            "The market network request failed: tls reset"
        };

        h.market
            .set_venue_state(VenueId::Binance, VenueLoadState::Unloaded);
        h.market
            .set_venue_state(VenueId::Okx, VenueLoadState::Unloaded);
        h.market
            .set_venue_state(VenueId::Hyperliquid, VenueLoadState::Unloaded);
        h.market
            .set_venue_state(VenueId::Polymarket, VenueLoadState::Unloaded);
        h.market.set_venue_load_result(VenueId::Binance, Ok(()));
        h.market.set_venue_load_result(VenueId::Hyperliquid, Ok(()));
        let _ = h.market.take_load_calls();
        let _ = h.market.take_disconnect_calls();
        h.market.state.write().cancel_load_calls.clear();

        set_locale(&mut h, locale);
        let card = open_connection_center(&mut h);
        let venue_cards = h
            .shell
            .statusbar()
            .connection_center_venue_card_nodes()
            .expect("venue card nodes");

        {
            let win = h.headless.window(h.win_id).expect("win");
            let card_rect = win.node_geometry(card).expect("popover rect").world_rect;
            assert!(
                (card_rect.size.width.0 - CONNECTION_CENTER_WIDTH).abs() < 0.5,
                "Connection Center width must be {CONNECTION_CENTER_WIDTH}px, got {}",
                card_rect.size.width.0
            );
            assert_eq!(
                subtree_chart_count(win, card),
                0,
                "Connection Center popover must contain zero StatusBeacon/ChartContent nodes"
            );

            for (idx, &venue) in VenueId::ALL.iter().enumerate() {
                let vc = venue_cards[idx];
                let top_row = win.children(vc)[0];
                let top_rect = win.node_geometry(top_row).expect("top_row").world_rect;
                assert!(top_rect.size.height.0 >= 24.0 && top_rect.size.height.0 <= 28.0);
                let top_children = win.children(top_row);
                assert_eq!(top_children.len(), 2);
                let left_rect = win.node_geometry(top_children[0]).expect("left").world_rect;
                let act_rect = win
                    .node_geometry(top_children[1])
                    .expect("actions")
                    .world_rect;
                assert!(
                    act_rect.origin.x.0 >= left_rect.origin.x.0 + left_rect.size.width.0 - 0.5,
                    "{venue:?} Row a actions must sit to the right of left header group"
                );
                let imgs = subtree_images(win, top_children[0]);
                assert_eq!(imgs[0].1, brand_icon_for_venue(venue).resource_id());
            }
            assert_no_visible_text_overlap(win);
        }

        let bn_card = venue_cards[VenueId::Binance as usize];
        let connect_btn = {
            let win = h.headless.window(h.win_id).expect("win");
            assert_badge_spec(win, bn_card, lbl_disconnected, p.text_secondary, p.control);
            assert!(subtree_alert_banners(win, bn_card).is_empty());
            let btns = subtree_buttons(win, bn_card);
            assert_eq!(btns.len(), 1);
            let btn = btns[0];
            assert_eq!(win.a11y_label(btn), Some(tip_connect));
            assert_eq!(win.tooltip(btn), Some(tip_connect));
            let imgs = subtree_images(win, btn);
            assert_eq!(imgs.len(), 1);
            assert_eq!(imgs[0].1, IconName::Link.resource_id());
            btn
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

        let (refresh_btn, disconnect_btn) = {
            let win = h.headless.window(h.win_id).expect("win");
            assert_badge_spec(win, bn_card, lbl_connected, p.success, p.success_soft);
            assert!(subtree_alert_banners(win, bn_card).is_empty());
            let btns = subtree_buttons(win, bn_card);
            assert_eq!(btns.len(), 2);
            assert_eq!(win.a11y_label(btns[0]), Some(tip_refresh));
            assert_eq!(win.tooltip(btns[0]), Some(tip_refresh));
            assert_eq!(
                subtree_images(win, btns[0])[0].1,
                IconName::Refresh.resource_id()
            );
            assert_eq!(win.a11y_label(btns[1]), Some(tip_disconnect));
            assert_eq!(win.tooltip(btns[1]), Some(tip_disconnect));
            assert_eq!(
                subtree_images(win, btns[1])[0].1,
                IconName::LinkBreak.resource_id()
            );
            assert_no_visible_text_overlap(win);
            (btns[0], btns[1])
        };

        h.click_node(refresh_btn);
        h.wait_until(Duration::from_secs(2), |h| {
            !h.market.take_load_calls().is_empty()
        });
        h.step_ms(16.0);

        h.click_node(disconnect_btn);
        h.wait_until(Duration::from_secs(2), |h| {
            !h.shell
                .services()
                .venue_directory
                .is_loaded(VenueId::Binance)
        });
        for _ in 0..4 {
            h.step_ms(16.0);
        }
        assert_eq!(h.market.take_disconnect_calls(), vec![VenueId::Binance]);

        h.market
            .set_venue_state(VenueId::Okx, VenueLoadState::Loading);
        for _ in 0..4 {
            h.step_ms(16.0);
        }
        let okx_card = venue_cards[VenueId::Okx as usize];
        let cancel_btn = {
            let win = h.headless.window(h.win_id).expect("win");
            assert_badge_spec(win, okx_card, lbl_connecting, p.warning, p.warning_soft);
            assert!(subtree_alert_banners(win, okx_card).is_empty());
            let btns = subtree_buttons(win, okx_card);
            assert_eq!(btns.len(), 1);
            assert_eq!(win.a11y_label(btns[0]), Some(tip_cancel));
            assert_eq!(win.tooltip(btns[0]), Some(tip_cancel));
            assert_eq!(
                subtree_images(win, btns[0])[0].1,
                IconName::Close.resource_id()
            );
            btns[0]
        };
        h.click_node(cancel_btn);
        for _ in 0..4 {
            h.step_ms(16.0);
        }
        assert_eq!(h.market.state.read().cancel_load_calls, vec![VenueId::Okx]);

        let hl_card = venue_cards[VenueId::Hyperliquid as usize];
        h.market.set_venue_state(
            VenueId::Hyperliquid,
            VenueLoadState::Failed(MarketError::Timeout),
        );
        for _ in 0..4 {
            h.step_ms(16.0);
        }
        let retry_btn = {
            let win = h.headless.window(h.win_id).expect("win");
            assert_badge_spec(win, hl_card, lbl_failed, p.danger, p.danger_soft);
            let btns = subtree_buttons(win, hl_card);
            assert_eq!(btns.len(), 1);
            let btn = btns[0];
            assert_eq!(win.a11y_label(btn), Some(tip_retry));
            assert_eq!(win.tooltip(btn), Some(tip_retry));
            let imgs = subtree_images(win, btn);
            assert_eq!(imgs.len(), 1);
            assert_eq!(imgs[0].1, IconName::ArrowClockwise.resource_id());
            assert_color_close(imgs[0].2, p.danger);

            let alerts = subtree_alert_banners(win, hl_card);
            assert_eq!(alerts.len(), 1);
            let top_rect = win
                .node_geometry(win.children(hl_card)[0])
                .expect("top_row")
                .world_rect;
            let card_box_rect = win.node_geometry(hl_card).expect("card").world_rect;
            let alert_rect = win.node_geometry(alerts[0]).expect("alert").world_rect;
            assert!(
                alert_rect.origin.y.0 >= top_rect.origin.y.0 + top_rect.size.height.0 - 0.5,
                "AlertBanner must sit below Row a"
            );
            let expected_inner_w = card_box_rect.size.width.0 - 2.0 * theme.spacing.sm.0;
            assert!(
                (alert_rect.size.width.0 - expected_inner_w).abs() < 1.5,
                "AlertBanner must be full-width inside card: alert_w={}, inner_w={expected_inner_w}",
                alert_rect.size.width.0
            );
            let alert_texts = subtree_texts_with_colors(win, alerts[0]);
            assert!(alert_texts.iter().any(|(_, t, _)| t == lbl_failed));
            assert!(alert_texts.iter().any(|(_, t, _)| t == err_timeout_detail));
            assert_no_visible_text_overlap(win);
            btn
        };

        let retry_center = h.node_center(retry_btn);
        h.move_pointer(retry_center);
        for _ in 0..32 {
            h.step_ms(16.0);
        }
        {
            let win = h.headless.window(h.win_id).expect("win");
            let (tip_anchor, tip_root) = win.active_tooltip().expect("retry tooltip active");
            assert_eq!(tip_anchor, retry_btn);
            let tip_texts = subtree_texts_with_colors(win, tip_root);
            assert!(tip_texts.iter().any(|(_, t, _)| t == tip_retry));
        }

        h.market.set_venue_state(
            VenueId::Hyperliquid,
            VenueLoadState::Failed(MarketError::Network {
                reason: SmolStr::new_static("tls reset"),
                retryable: true,
            }),
        );
        for _ in 0..4 {
            h.step_ms(16.0);
        }
        {
            let win = h.headless.window(h.win_id).expect("win");
            let alerts = subtree_alert_banners(win, hl_card);
            assert_eq!(alerts.len(), 1);
            let alert_texts = subtree_texts_with_colors(win, alerts[0]);
            assert!(alert_texts.iter().any(|(_, t, _)| t == err_network_detail));
        }

        h.click_node(retry_btn);
        h.wait_until(Duration::from_secs(2), |h| {
            h.shell
                .services()
                .venue_directory
                .is_loaded(VenueId::Hyperliquid)
        });
        for _ in 0..4 {
            h.step_ms(16.0);
        }
        {
            let win = h.headless.window(h.win_id).expect("win");
            assert!(
                subtree_alert_banners(win, hl_card).is_empty(),
                "AlertBanner must disappear upon recovery to Loaded"
            );
            assert_badge_spec(win, hl_card, lbl_connected, p.success, p.success_soft);
        }

        let lb_card = venue_cards[VenueId::Longbridge as usize];
        let creds_btn = {
            let win = h.headless.window(h.win_id).expect("win");
            assert_badge_spec(win, lb_card, lbl_creds_req, p.warning, p.warning_soft);
            assert!(
                subtree_alert_banners(win, lb_card).is_empty(),
                "NeedsCredentials must not show Role::Alert banner"
            );
            let btns = subtree_buttons(win, lb_card);
            assert_eq!(btns.len(), 1);
            assert_eq!(win.a11y_label(btns[0]), Some(tip_creds));
            assert_eq!(win.tooltip(btns[0]), Some(tip_creds));
            assert_eq!(
                subtree_images(win, btns[0])[0].1,
                IconName::PencilSimpleLine.resource_id()
            );
            btns[0]
        };
        h.click_node(creds_btn);
        for _ in 0..6 {
            h.step_ms(16.0);
        }
        assert!(h.shell.credentials_modal().is_open());
        assert!(h.shell.credentials_modal().auto_connect_on_save());
        assert!(!h.shell.statusbar().connection_popover_open());
        {
            let win = h.headless.window(h.win_id).expect("win");
            assert_no_visible_text_overlap(win);
        }
        assert!(h.key_down(KeyCode::Escape, Modifiers::default()));
        for _ in 0..12 {
            h.step_ms(16.0);
        }
        assert!(!h.shell.credentials_modal().is_open());

        let card_settings = open_connection_center(&mut h);
        let net_label = if is_zh {
            "代理设置"
        } else {
            "Network Settings"
        };
        let net_btn = {
            let win = h.headless.window(h.win_id).expect("win");
            find_node_by_a11y_label(win, card_settings, net_label).expect("network settings btn")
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

        let card_ven = open_connection_center(&mut h);
        let ven_label = if is_zh {
            "数据源设置"
        } else {
            "Market Sources Settings"
        };
        let ven_btn = {
            let win = h.headless.window(h.win_id).expect("win");
            find_node_by_a11y_label(win, card_ven, ven_label).expect("venue settings btn")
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
    }
}

#[test]
fn connection_center_endpoints_idle_probe_routes_and_locale_reactivity() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);
    h.resize(1280.0, 900.0);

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
            cfg.network
                .route_overrides
                .insert(SmolStr::new_static(ROUTE_BINANCE), ProxyRoute::Direct);
            cfg.network
                .route_overrides
                .insert(SmolStr::new_static(ROUTE_OKX), ProxyRoute::System);
            cfg.network.route_overrides.insert(
                SmolStr::new_static(ROUTE_HYPERLIQUID),
                ProxyRoute::Named {
                    name: SmolStr::new_static("hk-edge"),
                },
            );
            cfg.network
                .route_overrides
                .insert(SmolStr::new_static(ROUTE_LONGBRIDGE), ProxyRoute::Direct);
            Ok(())
        })
        .expect("seed routes");

    h.market
        .set_venue_state(VenueId::Binance, VenueLoadState::Loaded);
    h.market
        .set_venue_state(VenueId::Okx, VenueLoadState::Loaded);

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
            Some(74),
        ),
        ws_metric(
            "binance:coinm",
            "Binance",
            "coin-m",
            WsConnectionState::Connected,
            Some(155),
        ),
        idle_probe_metric("okx:probe", "OKX", Some(28)),
        ws_metric(
            "hyperliquid:perp",
            "Hyperliquid",
            "perp",
            WsConnectionState::Connected,
            Some(30),
        ),
    ]));
    for _ in 0..4 {
        h.step_ms(16.0);
    }

    let theme = h.shell.host().current_theme(h.headless.reactive());
    let p = theme.palette;

    let card = open_connection_center(&mut h);
    let venue_cards = h
        .shell
        .statusbar()
        .connection_center_venue_card_nodes()
        .expect("venue cards");
    let bn_card = venue_cards[VenueId::Binance as usize];
    let okx_card = venue_cards[VenueId::Okx as usize];
    let hl_card = venue_cards[VenueId::Hyperliquid as usize];

    {
        let win = h.headless.window(h.win_id).expect("win");
        assert_eq!(subtree_chart_count(win, card), 0);

        let bn_texts = subtree_texts_with_colors(win, bn_card);
        for (scope_label, rtt_str, exp_color) in [
            ("API Endpoint: spot", "12 ms", p.success),
            ("API Endpoint: usd-m", "74 ms", p.warning),
            ("API Endpoint: coin-m", "155 ms", p.danger),
        ] {
            let (lbl_node, _, _) = bn_texts
                .iter()
                .find(|(_, t, _)| t == scope_label)
                .expect(scope_label);
            let (rtt_node, _, rtt_color) = bn_texts
                .iter()
                .find(|(_, t, _)| t == rtt_str)
                .expect(rtt_str);
            assert_color_close(rtt_color.expect("rtt color"), exp_color);
            let lbl_rect = win.node_geometry(*lbl_node).expect("lbl geom").world_rect;
            let rtt_rect = win.node_geometry(*rtt_node).expect("rtt geom").world_rect;
            let card_rect = win.node_geometry(bn_card).expect("card geom").world_rect;
            assert!(
                rtt_rect.origin.x.0 > lbl_rect.origin.x.0,
                "RTT must be right-aligned relative to endpoint label"
            );
            let right_margin = (card_rect.origin.x.0 + card_rect.size.width.0 - theme.spacing.sm.0)
                - (rtt_rect.origin.x.0 + rtt_rect.size.width.0);
            assert!(
                right_margin.abs() < 1.5,
                "RTT must align to card right edge: margin={right_margin}"
            );
        }
        assert!(bn_texts.iter().any(|(_, t, _)| t == "Route: Direct"));

        let okx_texts = subtree_texts_with_colors(win, okx_card);
        assert!(okx_texts.iter().any(|(_, t, _)| t == "API Endpoint: Probe"));
        let (_, _, okx_rtt_c) = okx_texts
            .iter()
            .find(|(_, t, _)| t == "28 ms")
            .expect("okx probe rtt");
        assert_color_close(okx_rtt_c.expect("okx rtt color"), p.success);
        assert!(okx_texts.iter().any(|(_, t, _)| t == "Route: System Proxy"));

        let hl_texts = subtree_texts_with_colors(win, hl_card);
        assert!(
            !hl_texts
                .iter()
                .any(|(_, t, _)| t.starts_with("API Endpoint:")),
            "disconnected venue must render zero endpoint rows: {hl_texts:?}"
        );
        assert!(hl_texts.iter().any(|(_, t, _)| t == "Route: hk-edge"));
        assert_no_visible_text_overlap(win);
    }

    h.shell
        .services()
        .config
        .update(|cfg: &mut AppConfig| {
            cfg.network.route_overrides.insert(
                SmolStr::new_static(ROUTE_BINANCE),
                ProxyRoute::Named {
                    name: SmolStr::new_static("hk-edge"),
                },
            );
            cfg.network
                .route_overrides
                .insert(SmolStr::new_static(ROUTE_HYPERLIQUID), ProxyRoute::System);
            Ok(())
        })
        .expect("live route edit");
    for _ in 0..4 {
        h.step_ms(16.0);
    }
    {
        let win = h.headless.window(h.win_id).expect("win");
        let bn_texts = subtree_texts_with_colors(win, bn_card);
        assert!(bn_texts.iter().any(|(_, t, _)| t == "Route: hk-edge"));
        let hl_texts = subtree_texts_with_colors(win, hl_card);
        assert!(hl_texts.iter().any(|(_, t, _)| t == "Route: System Proxy"));
    }

    set_locale(&mut h, Locale::ZhCn);
    let venue_cards_zh = h
        .shell
        .statusbar()
        .connection_center_venue_card_nodes()
        .expect("venue cards zh");
    let bn_card = venue_cards_zh[VenueId::Binance as usize];
    let okx_card = venue_cards_zh[VenueId::Okx as usize];
    let lb_card = venue_cards_zh[VenueId::Longbridge as usize];
    {
        let win = h.headless.window(h.win_id).expect("win");
        let bn_texts = subtree_texts_with_colors(win, bn_card);
        assert!(bn_texts.iter().any(|(_, t, _)| t == "API 端点: spot"));
        assert!(bn_texts.iter().any(|(_, t, _)| t == "API 端点: usd-m"));
        assert!(bn_texts.iter().any(|(_, t, _)| t == "API 端点: coin-m"));
        assert!(bn_texts.iter().any(|(_, t, _)| t == "路由: hk-edge"));

        let okx_texts = subtree_texts_with_colors(win, okx_card);
        assert!(okx_texts.iter().any(|(_, t, _)| t == "API 端点: 探测"));
        assert!(okx_texts.iter().any(|(_, t, _)| t == "路由: 系统代理"));

        let lb_texts = subtree_texts_with_colors(win, lb_card);
        assert!(lb_texts.iter().any(|(_, t, _)| t == "路由: 直连"));
        assert_no_visible_text_overlap(win);
    }

    let _ = h.market_ws_tx.send(Arc::from(vec![
        ws_metric(
            "binance:spot",
            "Binance",
            "spot",
            WsConnectionState::Connected,
            Some(12),
        ),
        idle_probe_metric("okx:probe", "OKX", Some(28)),
        ws_metric(
            "okx:swap",
            "OKX",
            "swap",
            WsConnectionState::Connected,
            Some(19),
        ),
    ]));
    for _ in 0..4 {
        h.step_ms(16.0);
    }
    {
        let win = h.headless.window(h.win_id).expect("win");
        let okx_texts = subtree_texts_with_colors(win, okx_card);
        assert!(okx_texts.iter().any(|(_, t, _)| t == "API 端点: swap"));
        assert!(okx_texts.iter().any(|(_, t, _)| t == "19 ms"));
        assert!(!okx_texts.iter().any(|(_, t, _)| t == "API 端点: 探测"));
        assert!(!okx_texts.iter().any(|(_, t, _)| t == "28 ms"));
    }

    h.market
        .set_venue_state(VenueId::Binance, VenueLoadState::Unloaded);
    h.market
        .set_venue_state(VenueId::Okx, VenueLoadState::Failed(MarketError::Timeout));
    for _ in 0..4 {
        h.step_ms(16.0);
    }
    {
        let win = h.headless.window(h.win_id).expect("win");
        let bn_texts = subtree_texts_with_colors(win, bn_card);
        assert!(!bn_texts.iter().any(|(_, t, _)| t.starts_with("API 端点:")));
        let okx_texts = subtree_texts_with_colors(win, okx_card);
        assert!(!okx_texts.iter().any(|(_, t, _)| t.starts_with("API 端点:")));
        assert_no_visible_text_overlap(win);
    }

    set_locale(&mut h, Locale::En);
    let venue_cards_en2 = h
        .shell
        .statusbar()
        .connection_center_venue_card_nodes()
        .expect("venue cards en2");
    let bn_card = venue_cards_en2[VenueId::Binance as usize];
    let okx_card = venue_cards_en2[VenueId::Okx as usize];
    let lb_card = venue_cards_en2[VenueId::Longbridge as usize];
    {
        let win = h.headless.window(h.win_id).expect("win");
        let bn_texts = subtree_texts_with_colors(win, bn_card);
        assert!(bn_texts.iter().any(|(_, t, _)| t == "Route: hk-edge"));
        let okx_texts = subtree_texts_with_colors(win, okx_card);
        assert!(okx_texts.iter().any(|(_, t, _)| t == "Route: System Proxy"));
        let lb_texts = subtree_texts_with_colors(win, lb_card);
        assert!(lb_texts.iter().any(|(_, t, _)| t == "Route: Direct"));
        assert_no_visible_text_overlap(win);
    }
}

#[test]
fn connection_center_kytrix_cloud_colored_brand_layout_endpoint_and_route() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);
    h.resize(1280.0, 900.0);

    h.shell
        .services()
        .config
        .update(|cfg: &mut AppConfig| {
            cfg.network.proxies.insert(
                SmolStr::new_static("tokyo-relay"),
                NamedProxyConfig {
                    protocol: ProxyProtocol::Socks5,
                    host: SmolStr::new_static("127.0.0.1"),
                    port: 1080,
                    username: None,
                    has_password: false,
                    resolve_dns_at_remote: true,
                },
            );
            cfg.network
                .route_overrides
                .insert(SmolStr::new_static(ROUTE_KYTRIX), ProxyRoute::Direct);
            Ok(())
        })
        .expect("seed kytrix route");
    h.step_ms(16.0);

    let theme = h.shell.host().current_theme(h.headless.reactive());
    let p = theme.palette;

    for locale in [Locale::En, Locale::ZhCn] {
        let is_zh = locale == Locale::ZhCn;
        let lbl_title = if is_zh {
            "Kytrix 云服务"
        } else {
            "Kytrix Cloud"
        };
        let lbl_disconnected = if is_zh { "未连接" } else { "Disconnected" };
        let lbl_connecting = if is_zh { "连接中" } else { "Connecting" };
        let lbl_connected = if is_zh { "已连接" } else { "Connected" };
        let lbl_reconnecting = if is_zh { "重连中" } else { "Reconnecting" };
        let lbl_endpoint = if is_zh {
            "API 端点: Intel"
        } else {
            "API Endpoint: Intel"
        };
        let lbl_route_direct = if is_zh {
            "路由: 直连"
        } else {
            "Route: Direct"
        };
        let lbl_route_system = if is_zh {
            "路由: 系统代理"
        } else {
            "Route: System Proxy"
        };
        let lbl_route_named = if is_zh {
            "路由: tokyo-relay"
        } else {
            "Route: tokyo-relay"
        };

        h.shell
            .services()
            .config
            .update(|cfg: &mut AppConfig| {
                cfg.network
                    .route_overrides
                    .insert(SmolStr::new_static(ROUTE_KYTRIX), ProxyRoute::Direct);
                Ok(())
            })
            .expect("reset kytrix route");
        let _ = h.kytrix_ws_tx.send(None);
        set_locale(&mut h, locale);
        if h.shell.statusbar().connection_popover_open() {
            h.click_node(h.shell.statusbar().right_slot_node());
            for _ in 0..8 {
                h.step_ms(16.0);
            }
        }
        let _popover = open_connection_center(&mut h);
        let kx_card = h
            .shell
            .statusbar()
            .connection_center_kytrix_card_node()
            .expect("kytrix card");

        {
            let win = h.headless.window(h.win_id).expect("win");
            assert_eq!(subtree_chart_count(win, kx_card), 0);
            assert!(subtree_buttons(win, kx_card).is_empty());
            assert!(subtree_alert_banners(win, kx_card).is_empty());

            let imgs = subtree_images(win, kx_card);
            assert_eq!(imgs.len(), 1);
            assert_eq!(imgs[0].1, BrandAsset::SymbolSmall.resource_id());
            assert_color_close(imgs[0].2, Color::WHITE);

            let top_row = win.children(kx_card)[0];
            let top_rect = win.node_geometry(top_row).expect("top_row").world_rect;
            assert!(top_rect.size.height.0 >= 24.0 && top_rect.size.height.0 <= 28.0);
            let left = win.children(top_row)[0];
            assert!(is_descendant(win, imgs[0].0, left));

            let texts = subtree_texts_with_colors(win, kx_card);
            assert!(texts.iter().any(|(_, t, _)| t == lbl_title));
            assert!(!texts.iter().any(|(_, t, _)| t == lbl_endpoint));
            assert!(texts.iter().any(|(_, t, _)| t == lbl_route_direct));
            assert_badge_spec(win, kx_card, lbl_disconnected, p.text_secondary, p.control);
            assert_no_visible_text_overlap(win);
        }

        let _ = h.kytrix_ws_tx.send(Some(ws_metric(
            "kytrix:ws",
            "Kytrix",
            "Intel",
            WsConnectionState::Connecting,
            None,
        )));
        for _ in 0..4 {
            h.step_ms(16.0);
        }
        {
            let win = h.headless.window(h.win_id).expect("win");
            assert_badge_spec(win, kx_card, lbl_connecting, p.warning, p.warning_soft);
            assert!(subtree_alert_banners(win, kx_card).is_empty());
            let texts = subtree_texts_with_colors(win, kx_card);
            assert!(texts.iter().any(|(_, t, _)| t == lbl_endpoint));
            let (_, _, rtt_c) = texts
                .iter()
                .find(|(_, t, _)| t == "...")
                .expect("pending rtt");
            assert_color_close(rtt_c.expect("pending color"), p.warning);
            assert_no_visible_text_overlap(win);
        }

        for (rtt, exp_color) in [
            (Some(15), p.success),
            (Some(85), p.warning),
            (Some(160), p.danger),
        ] {
            let _ = h.kytrix_ws_tx.send(Some(ws_metric(
                "kytrix:ws",
                "Kytrix",
                "Intel",
                WsConnectionState::Connected,
                rtt,
            )));
            for _ in 0..4 {
                h.step_ms(16.0);
            }
            let win = h.headless.window(h.win_id).expect("win");
            assert_badge_spec(win, kx_card, lbl_connected, p.success, p.success_soft);
            let rtt_str = format!("{} ms", rtt.expect("rtt"));
            let texts = subtree_texts_with_colors(win, kx_card);
            let (_, _, rtt_c) = texts
                .iter()
                .find(|(_, t, _)| t == rtt_str.as_str())
                .expect("connected rtt");
            assert_color_close(rtt_c.expect("rtt color"), exp_color);
            assert_eq!(subtree_chart_count(win, kx_card), 0);
        }

        let _ = h.kytrix_ws_tx.send(Some(ws_metric(
            "kytrix:ws",
            "Kytrix",
            "Intel",
            WsConnectionState::Reconnecting,
            None,
        )));
        for _ in 0..4 {
            h.step_ms(16.0);
        }
        {
            let win = h.headless.window(h.win_id).expect("win");
            assert_badge_spec(win, kx_card, lbl_reconnecting, p.danger, p.danger_soft);
            assert!(subtree_alert_banners(win, kx_card).is_empty());
            let texts = subtree_texts_with_colors(win, kx_card);
            let (_, _, rtt_c) = texts
                .iter()
                .find(|(_, t, _)| t == "...")
                .expect("reconnecting rtt");
            assert_color_close(rtt_c.expect("reconnecting color"), p.danger);
            assert_no_visible_text_overlap(win);
        }

        h.shell
            .services()
            .config
            .update(|cfg: &mut AppConfig| {
                cfg.network
                    .route_overrides
                    .insert(SmolStr::new_static(ROUTE_KYTRIX), ProxyRoute::System);
                Ok(())
            })
            .expect("kytrix system route");
        for _ in 0..4 {
            h.step_ms(16.0);
        }
        {
            let win = h.headless.window(h.win_id).expect("win");
            let texts = subtree_texts_with_colors(win, kx_card);
            assert!(texts.iter().any(|(_, t, _)| t == lbl_route_system));
        }

        h.shell
            .services()
            .config
            .update(|cfg: &mut AppConfig| {
                cfg.network.route_overrides.insert(
                    SmolStr::new_static(ROUTE_KYTRIX),
                    ProxyRoute::Named {
                        name: SmolStr::new_static("tokyo-relay"),
                    },
                );
                Ok(())
            })
            .expect("kytrix named route");
        for _ in 0..4 {
            h.step_ms(16.0);
        }
        {
            let win = h.headless.window(h.win_id).expect("win");
            let texts = subtree_texts_with_colors(win, kx_card);
            assert!(texts.iter().any(|(_, t, _)| t == lbl_route_named));
            assert_no_visible_text_overlap(win);
        }

        let _ = h.kytrix_ws_tx.send(None);
        for _ in 0..4 {
            h.step_ms(16.0);
        }
        {
            let win = h.headless.window(h.win_id).expect("win");
            assert_badge_spec(win, kx_card, lbl_disconnected, p.text_secondary, p.control);
            let texts = subtree_texts_with_colors(win, kx_card);
            assert!(!texts.iter().any(|(_, t, _)| t == lbl_endpoint));
        }
    }

    let _ = venue_from_metric_id("binance:spot");
}
