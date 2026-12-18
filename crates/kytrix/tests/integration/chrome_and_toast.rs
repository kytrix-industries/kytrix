use std::sync::{Arc, atomic::Ordering};

use config::schema::{AppConfig, NamedProxyConfig, ProxyProtocol};
use jiff::{Timestamp, tz::TimeZone};
use kytrix::{
    app::shell::WORKSPACE_INSET_X_PX,
    chrome::{
        backdrop::{FROST_EDGE_HEIGHT_PX, evaluate_circadian_backdrop},
        statusbar::{STATUSBAR_HEIGHT, STATUSBAR_INSET_X_PX},
        titlebar::{TITLEBAR_HEIGHT, TITLEBAR_INSET_X_PX, TITLEBAR_TRIGGER_HEIGHT},
    },
    market_hours::{EquityRegion, MarketSessionStatus, evaluate_global_sessions, format_countdown},
    settings::search::SettingsPageId,
};
use smol_str::SmolStr;
use ui::{
    event::{KeyCode, Modifiers},
    math::{LogicalPoint, px},
    style::Clip,
};

use crate::harness::{TestHarness, assert_color_close, find_node_by_a11y_label};

#[test]
fn market_hours_global_sessions_cover_all_states_and_dst() {
    let us_open_summer: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let snap = evaluate_global_sessions(us_open_summer);
    assert_eq!(snap.americas.region, EquityRegion::Americas);
    assert_eq!(snap.americas.status, MarketSessionStatus::Open);
    assert_eq!(snap.americas.tz_abbr.as_str(), "EDT");
    assert_eq!(snap.europe.region, EquityRegion::Europe);
    assert_eq!(snap.europe.status, MarketSessionStatus::Open);
    assert_eq!(snap.europe.tz_abbr.as_str(), "BST");
    assert_eq!(snap.asia.region, EquityRegion::Asia);
    assert_eq!(snap.asia.status, MarketSessionStatus::Closed);
    assert_eq!(snap.utc_clock.as_str(), "UTC 14:30:00");

    let us_pre_winter: Timestamp = "2026-01-14T12:00:00Z".parse().expect("ts");
    let snap_w = evaluate_global_sessions(us_pre_winter);
    assert_eq!(snap_w.americas.status, MarketSessionStatus::Pre);
    assert_eq!(snap_w.americas.tz_abbr.as_str(), "EST");
    assert_eq!(snap_w.europe.status, MarketSessionStatus::Open);
    assert_eq!(snap_w.europe.tz_abbr.as_str(), "GMT");

    let us_post: Timestamp = "2026-07-15T21:15:00Z".parse().expect("ts");
    assert_eq!(
        evaluate_global_sessions(us_post).americas.status,
        MarketSessionStatus::Post
    );

    let us_overnight: Timestamp = "2026-07-16T02:00:00Z".parse().expect("ts");
    assert_eq!(
        evaluate_global_sessions(us_overnight).americas.status,
        MarketSessionStatus::Overnight
    );

    let saturday: Timestamp = "2026-07-18T14:00:00Z".parse().expect("ts");
    let sat = evaluate_global_sessions(saturday);
    assert_eq!(sat.americas.status, MarketSessionStatus::Closed);
    assert_eq!(sat.europe.status, MarketSessionStatus::Closed);
    assert_eq!(sat.asia.status, MarketSessionStatus::Closed);

    let asia_open: Timestamp = "2026-07-15T02:15:00Z".parse().expect("ts");
    assert_eq!(
        evaluate_global_sessions(asia_open).asia.status,
        MarketSessionStatus::Open
    );

    let asia_lunch: Timestamp = "2026-07-15T04:15:00Z".parse().expect("ts");
    assert_eq!(
        evaluate_global_sessions(asia_lunch).asia.status,
        MarketSessionStatus::Lunch
    );

    assert_eq!(format_countdown(45).as_str(), "45m");
    assert_eq!(format_countdown(135).as_str(), "2h 15m");
}

#[test]
fn circadian_backdrop_schedule_transparent_chrome_and_floating_workspace() {
    let tz = TimeZone::UTC;
    let theme = ui::theme::Theme::from_config(ui::theme::ThemeConfig::default());
    let ts_at = |iso: &str| iso.parse::<Timestamp>().expect("timestamp");

    let night = evaluate_circadian_backdrop(ts_at("2026-06-15T03:00:00Z"), &tz, &theme);
    let pre_day = evaluate_circadian_backdrop(ts_at("2026-06-15T08:45:00Z"), &tz, &theme);
    let mid_day = evaluate_circadian_backdrop(ts_at("2026-06-15T09:00:00Z"), &tz, &theme);
    let post_day = evaluate_circadian_backdrop(ts_at("2026-06-15T09:15:00Z"), &tz, &theme);
    let day_a = evaluate_circadian_backdrop(ts_at("2026-06-15T13:00:00Z"), &tz, &theme);
    let day_b = evaluate_circadian_backdrop(ts_at("2026-06-15T15:00:00Z"), &tz, &theme);
    let pre_eve = evaluate_circadian_backdrop(ts_at("2026-06-15T17:45:00Z"), &tz, &theme);
    let mid_eve = evaluate_circadian_backdrop(ts_at("2026-06-15T18:00:00Z"), &tz, &theme);
    let eve = evaluate_circadian_backdrop(ts_at("2026-06-15T21:00:00Z"), &tz, &theme);
    let pre_mid = evaluate_circadian_backdrop(ts_at("2026-06-15T23:45:00Z"), &tz, &theme);
    let at_mid = evaluate_circadian_backdrop(ts_at("2026-06-16T00:00:00Z"), &tz, &theme);
    let post_mid = evaluate_circadian_backdrop(ts_at("2026-06-16T00:15:00Z"), &tz, &theme);

    assert_eq!(day_a, day_b);
    assert_eq!(day_a, post_day);
    assert_eq!(day_a, pre_eve);
    assert_eq!(night, pre_day);
    assert_eq!(night, post_mid);
    assert_eq!(eve, pre_mid);
    assert_eq!(day_a.frost.top_height, px(FROST_EDGE_HEIGHT_PX));
    assert_eq!(day_a.frost.bottom_height, px(FROST_EDGE_HEIGHT_PX));
    assert!(night.spotlight.core_intensity < day_a.spotlight.core_intensity);
    assert!(
        mid_day.spotlight.core_intensity > pre_day.spotlight.core_intensity
            && mid_day.spotlight.core_intensity < post_day.spotlight.core_intensity
    );
    assert!(
        at_mid.spotlight.core_intensity < pre_mid.spotlight.core_intensity
            && at_mid.spotlight.core_intensity > post_mid.spotlight.core_intensity
    );
    let day_rgb = day_a.spotlight.color.to_srgb_u8();
    let eve_rgb = eve.spotlight.color.to_srgb_u8();
    let mid_eve_rgb = mid_eve.spotlight.color.to_srgb_u8();
    assert!(day_rgb[2] > day_rgb[0] + 100);
    assert!(eve_rgb[0] > eve_rgb[2] + 100);
    assert!(mid_eve_rgb[0] > day_rgb[0] && mid_eve_rgb[0] < eve_rgb[0]);

    let mut h = TestHarness::build(false, None, ts_at("2026-06-15T13:00:00Z"));
    h.step_ms(16.0);

    {
        let shell_theme = h.shell.host().current_theme(h.headless.reactive());
        let expected_shell_bar = ui::style::VisualStyle::default();
        let win = h.headless.window(h.win_id).expect("win");
        let tb_root = h.shell.titlebar().root_node();
        let sb_root = h.shell.statusbar().root_node();
        assert_eq!(
            win.visual_style(tb_root).expect("tb vis"),
            expected_shell_bar
        );
        assert_eq!(
            win.visual_style(sb_root).expect("sb vis"),
            expected_shell_bar
        );
        assert_eq!(win.children(tb_root).len(), 1);
        assert_eq!(win.children(sb_root).len(), 1);

        let ws_slot = h.shell.workspace_slot_node();
        let canvas = win.parent(ws_slot).expect("canvas");
        let stage_node = win.children(ws_slot)[0];
        let layout_root = win.children(stage_node)[0];
        for node in [canvas, ws_slot, stage_node, layout_root] {
            assert_eq!(
                win.layout_style(node).expect("layout").clip,
                Clip::None,
                "workspace ancestors must not clip overlay outer shadows"
            );
        }
        let pane_node = win.children(layout_root)[0];
        let pane_vis = win.visual_style(pane_node).expect("pane vis");
        assert!(pane_vis.shadow.is_none());
        assert!(pane_vis.gradient.is_none());
        assert_eq!(pane_vis.border.width, px(0.0));
        assert_eq!(WORKSPACE_INSET_X_PX, 4.0);
        assert_eq!(STATUSBAR_INSET_X_PX, 4.0);
        assert_eq!(TITLEBAR_HEIGHT, 40.0);
        assert_eq!(TITLEBAR_INSET_X_PX, 4.0);
        assert_eq!(TITLEBAR_TRIGGER_HEIGHT, 32.0);
        let stage_rect = win
            .node_geometry(stage_node)
            .expect("stage geom")
            .world_rect;
        assert!((stage_rect.origin.x.0 - WORKSPACE_INSET_X_PX).abs() < 1.0);
        assert!((stage_rect.origin.y.0 - TITLEBAR_HEIGHT).abs() < 1.0);
        let tb_ws_node = h
            .shell
            .titlebar()
            .workspace_trigger_node()
            .expect("workspace trigger");
        let tb_ws_rect = win
            .node_geometry(tb_ws_node)
            .expect("tb ws geom")
            .world_rect;
        assert_eq!(
            win.visual_style(tb_ws_node).expect("tb ws vis"),
            shell_theme.surface_visual(ui::theme::SurfaceRole::Control)
        );
        assert!((tb_ws_rect.origin.x.0 - TITLEBAR_INSET_X_PX).abs() < 1.0);
        assert!((tb_ws_rect.size.height.0 - TITLEBAR_TRIGGER_HEIGHT).abs() < 1.0);
        assert!((tb_ws_rect.origin.y.0 - tb_ws_rect.origin.x.0).abs() < 1.0);
        let ws_to_stage_gap =
            stage_rect.origin.y.0 - (tb_ws_rect.origin.y.0 + tb_ws_rect.size.height.0);
        assert!((ws_to_stage_gap - tb_ws_rect.origin.x.0).abs() < 1.0);
        let tb_venues_node = h
            .shell
            .titlebar()
            .venues_trigger_node()
            .expect("venues trigger");
        let tb_venues_rect = win
            .node_geometry(tb_venues_node)
            .expect("tb venues geom")
            .world_rect;
        assert_eq!(
            win.visual_style(tb_venues_node).expect("tb venues vis"),
            shell_theme.surface_visual(ui::theme::SurfaceRole::Control)
        );
        assert!((tb_venues_rect.size.height.0 - tb_ws_rect.size.height.0).abs() < 1.0);
        assert!((tb_venues_rect.origin.y.0 - tb_ws_rect.origin.y.0).abs() < 1.0);
        let expected_w = 1024.0 - WORKSPACE_INSET_X_PX * 2.0;
        let expected_h = 640.0 - TITLEBAR_HEIGHT - STATUSBAR_HEIGHT;
        assert!((stage_rect.size.width.0 - expected_w).abs() < 1.0);
        assert!((stage_rect.size.height.0 - expected_h).abs() < 1.0);
        let sb_left_rect = win
            .node_geometry(h.shell.statusbar().left_slot_node())
            .expect("sb left geom")
            .world_rect;
        assert!((sb_left_rect.origin.x.0 - STATUSBAR_INSET_X_PX).abs() < 1.0);
    }

    let img_day = h.headless.readback(h.win_id).expect("day readback");
    let p_day = img_day.pixel_at(512, 2);
    assert!(
        p_day[2] > p_day[0] + 15,
        "transparent titlebar should expose glacier blue glow at 13:00: {p_day:?}"
    );
    let b_day = img_day.pixel_at(512, 636);
    assert!(
        b_day[2] > b_day[0] + 15,
        "transparent statusbar should expose glacier blue bounce at 13:00: {b_day:?}"
    );

    h.set_clock(ts_at("2026-06-15T21:00:00Z"));
    h.step_ms(16.0);
    let img_eve = h.headless.readback(h.win_id).expect("evening readback");
    let p_eve = img_eve.pixel_at(512, 2);
    assert!(
        p_eve[0] > p_eve[2] + 15,
        "transparent titlebar should shift to warm amber glow at 21:00: {p_eve:?}"
    );
    let b_eve = img_eve.pixel_at(512, 636);
    assert!(
        b_eve[0] > b_eve[2] + 15,
        "transparent statusbar should shift to warm amber bounce at 21:00: {b_eve:?}"
    );

    h.sync_config();
    h.step_ms(16.0);
    let ws_slot_vis = h
        .headless
        .window(h.win_id)
        .expect("win")
        .visual_style(h.shell.workspace_slot_node())
        .expect("slot vis");
    assert!(ws_slot_vis.background.is_transparent());
}

#[test]
fn window_controls_icon_tint_only_and_overlay_titlebar_dismiss() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);

    let settings_btn = h
        .shell
        .titlebar()
        .settings_button_node()
        .expect("settings button");
    let min_btn = h
        .shell
        .titlebar()
        .minimize_button_node()
        .expect("minimize button");
    let max_btn = h
        .shell
        .titlebar()
        .maximize_button_node()
        .expect("maximize button");
    let close_btn = h
        .shell
        .titlebar()
        .close_button_node()
        .expect("close button");

    {
        let win = h.headless.window(h.win_id).expect("win");
        let rects: Vec<_> = [settings_btn, min_btn, max_btn, close_btn]
            .into_iter()
            .map(|b| {
                assert!(
                    win.visual_style(b)
                        .expect("cluster btn vis")
                        .background
                        .is_transparent()
                );
                let r = win.node_screen_rect(b);
                assert!((r.size.width.0 - 38.0).abs() <= 0.5);
                assert!((r.size.height.0 - 40.0).abs() <= 0.5);
                assert!((r.size.height.0 - TITLEBAR_HEIGHT).abs() <= 0.5);
                r
            })
            .collect();
        for pair in rects.windows(2) {
            let gap = pair[1].origin.x.0 - (pair[0].origin.x.0 + pair[0].size.width.0);
            assert!(gap.abs() <= 0.5);
            let center_dx = (pair[1].origin.x.0 + pair[1].size.width.0 * 0.5)
                - (pair[0].origin.x.0 + pair[0].size.width.0 * 0.5);
            assert!((center_dx - 38.0).abs() <= 0.5);
        }
        let s_children = win.children(settings_btn);
        assert_eq!(s_children.len(), 2);
        let s_icon = win.image_content(s_children[0]).expect("settings icon");
        assert_eq!(
            s_icon.resource_id,
            ui::kit::icon::IconName::Settings.resource_id()
        );
        let s_icon_r = win.node_screen_rect(s_children[0]);
        assert!((s_icon_r.size.width.0 - 12.0).abs() <= 0.5);
        assert!((s_icon_r.size.height.0 - 12.0).abs() <= 0.5);
    }

    let palette = {
        let (_, reactive) = h
            .headless
            .window_and_reactive_mut(h.win_id)
            .expect("window");
        h.shell.host().current_theme(reactive).palette
    };

    for btn in [min_btn, max_btn, close_btn] {
        let win = h.headless.window(h.win_id).expect("win");
        assert!(
            win.visual_style(btn)
                .expect("btn vis")
                .background
                .is_transparent()
        );
        assert_eq!(win.children(btn).len(), 1);
    }
    let min_icon = h.headless.window(h.win_id).expect("win").children(min_btn)[0];
    let max_icon = h.headless.window(h.win_id).expect("win").children(max_btn)[0];
    let close_icon = h
        .headless
        .window(h.win_id)
        .expect("win")
        .children(close_btn)[0];

    for (btn, icon, expected) in [
        (min_btn, min_icon, palette.text_primary),
        (max_btn, max_icon, palette.text_primary),
        (close_btn, close_icon, palette.danger),
    ] {
        let pt = h.node_center(btn);
        h.move_pointer(pt);
        h.step_ms(16.0);
        h.step_ms(260.0);
        let win = h.headless.window(h.win_id).expect("win");
        assert!(win.is_hovered(btn));
        assert!(
            win.visual_style(btn)
                .expect("btn vis")
                .background
                .is_transparent()
        );
        assert_color_close(win.node_motion(icon).fill.expect("icon fill"), expected);
    }

    h.move_pointer(LogicalPoint::new(px(512.0), px(300.0)));
    h.step_ms(16.0);
    h.step_ms(260.0);
    assert_color_close(
        h.headless
            .window(h.win_id)
            .expect("win")
            .node_motion(close_icon)
            .fill
            .expect("close rest fill"),
        palette.text_secondary,
    );

    assert!(!h.shell.has_blocking_overlay());
    let drag_nodes = h.shell.titlebar().drag_nodes();
    assert!(!drag_nodes.is_empty());
    let titlebar_blank = h.node_center(drag_nodes[0]);
    assert!(titlebar_blank.y.0 < TITLEBAR_HEIGHT);

    let ws_trigger = h
        .shell
        .titlebar()
        .workspace_trigger_node()
        .expect("workspace trigger");
    h.click_node(ws_trigger);
    h.step_ms(16.0);
    assert!(h.shell.workspace_popover().is_open());
    assert!(h.shell.has_blocking_overlay());

    h.click_point(titlebar_blank);
    h.step_ms(16.0);
    assert!(!h.shell.workspace_popover().is_open());
    assert!(!h.shell.has_blocking_overlay());
    h.step_ms(180.0);

    let venues_trigger = h
        .shell
        .titlebar()
        .venues_trigger_node()
        .expect("venues trigger");
    h.click_node(venues_trigger);
    h.step_ms(16.0);
    assert!(h.shell.venues_popover().is_open());
    assert!(h.shell.has_blocking_overlay());

    h.click_point(titlebar_blank);
    h.step_ms(16.0);
    assert!(!h.shell.venues_popover().is_open());
    assert!(!h.shell.has_blocking_overlay());
    h.step_ms(180.0);

    h.shell
        .settings_modal_mut()
        .open(SettingsPageId::Appearance);
    h.step_ms(16.0);
    assert!(h.shell.has_blocking_overlay());
    h.key_down(KeyCode::Escape, Modifiers::default());
    h.step_ms(180.0);
    assert!(!h.shell.has_blocking_overlay());

    h.shell.statusbar_mut().toggle_sessions_popover();
    h.step_ms(16.0);
    assert!(h.shell.statusbar().sessions_popover_open());
    assert!(h.shell.has_blocking_overlay());
    h.click_point(titlebar_blank);
    h.step_ms(16.0);
    assert!(!h.shell.statusbar().sessions_popover_open());
    assert!(!h.shell.has_blocking_overlay());
}

#[test]
fn settings_save_failure_routes_to_nonblocking_toast_host() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);

    h.shell
        .services()
        .config
        .update(|cfg: &mut AppConfig| {
            cfg.network.proxies.insert(
                SmolStr::new_static("corp"),
                NamedProxyConfig {
                    protocol: ProxyProtocol::Http,
                    host: SmolStr::new_static("127.0.0.1"),
                    port: 7890,
                    username: None,
                    has_password: false,
                    resolve_dns_at_remote: true,
                },
            );
            Ok(())
        })
        .expect("seed proxy");
    h.secrets.fail_delete.store(true, Ordering::Release);

    h.shell
        .settings_modal_mut()
        .open(SettingsPageId::ProxyServers);
    h.step_ms(16.0);

    let delete_label = h
        .shell
        .host()
        .language
        .translate()
        .text("settings_ui.ai.delete");
    let modal = h
        .shell
        .settings_modal()
        .active_modal_node()
        .expect("settings modal");
    let del_btn = find_node_by_a11y_label(
        h.headless.window(h.win_id).expect("win"),
        modal,
        delete_label.as_str(),
    )
    .expect("proxy delete button");
    h.click_node(del_btn);
    h.step_ms(16.0);

    let confirm_btn = {
        let win = h.headless.window(h.win_id).expect("win");
        widget::headless::assertions::dom_nodes(win)
            .into_iter()
            .rfind(|n| {
                n.visible
                    && n.a11y_role == Some(accesskit::Role::Button)
                    && n.a11y_label.as_deref() == Some(delete_label.as_str())
            })
            .expect("confirm delete dialog button")
            .id
    };
    h.click_node(confirm_btn);

    let fail_title = h
        .shell
        .host()
        .language
        .translate()
        .text("settings_ui.save_failed.title");
    h.wait_until(std::time::Duration::from_secs(3), |h| {
        let win = h.headless.window(h.win_id).expect("win");
        widget::headless::assertions::dom_nodes(win)
            .into_iter()
            .any(|n| n.visible && n.text.as_deref() == Some(fail_title.as_str()))
    });

    assert!(
        h.shell.settings_modal().is_open(),
        "save failure toast must remain non-blocking while settings stays open"
    );

    let toast_node = {
        let win = h.headless.window(h.win_id).expect("win");
        widget::headless::assertions::dom_nodes(win)
            .into_iter()
            .find(|n| n.visible && n.text.as_deref() == Some(fail_title.as_str()))
            .expect("toast title node")
    };
    assert!(
        toast_node.y >= 44.0 && toast_node.y <= 120.0,
        "toast must appear below titlebar near top center, y={}",
        toast_node.y
    );

    for _ in 0..25 {
        h.step_ms(250.0);
    }
    let win = h.headless.window(h.win_id).expect("win");
    let still_present = widget::headless::assertions::dom_nodes(win)
        .into_iter()
        .any(|n| n.visible && n.text.as_deref() == Some(fail_title.as_str()));
    assert!(!still_present, "toast must auto-dismiss after timeout");
    let _ = Arc::strong_count(&h.secrets);
}

#[cfg(target_os = "macos")]
#[test]
fn macos_shell_renders_with_metal_backend_and_readback() {
    use ui::math::{LogicalSize, ScaleFactor};

    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);
    let cur = h.headless.window(h.win_id).expect("win").viewport();
    h.headless.resize_window(
        h.win_id,
        LogicalSize::new(px(cur.width.0 + 1.0), cur.height),
        ScaleFactor::ONE,
    );
    let out = h
        .headless
        .step_window(h.win_id, 16.0)
        .expect("macos shell step");
    assert!(out.did_render);
    assert!(
        out.render_stats.backend_name.starts_with("Metal("),
        "expected Metal backend, got `{}`",
        out.render_stats.backend_name
    );
    let img = h.headless.readback(h.win_id).expect("shell readback");
    assert!(img.width > 0 && img.height > 0);
    let bg = ui::theme::Theme::dark().palette.canvas.to_srgb_u8();
    let stats = img.region_stats(0, 0, img.width, img.height, bg, 6);
    assert!(
        stats.non_bg_ratio() > 0.01,
        "expected non-blank Metal shell readback, got {stats:?}"
    );
    h.headless
        .trim_idle_resources(h.win_id)
        .expect("trim shell idle");
}
