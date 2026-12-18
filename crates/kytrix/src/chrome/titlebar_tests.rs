use std::sync::Arc;

use i18n::{locale::Locale, translate::Translate};
use smol_str::SmolStr;
use ui::{
    event::{InputKind, Modifiers, PointerButton},
    headless::{HeadlessApp, HeadlessBackend},
    kit::icon::IconName,
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    style::LayoutStyle,
    theme::{SurfaceRole, Theme, ThemeConfig},
    tree::NodeId,
};

use super::titlebar::{
    TITLEBAR_HEIGHT, TITLEBAR_INSET_X_PX, TITLEBAR_MACOS_MIN_INSET_X_PX, TITLEBAR_TRIGGER_HEIGHT,
    TITLEBAR_WIN_BTN_W, TitleBar, TitleBarAction, TitleBarState,
};
use crate::brand::BrandAsset;

fn subtree_nodes(win: &ui::app::Window, root: NodeId) -> Vec<NodeId> {
    let mut stack = vec![root];
    let mut out = Vec::new();
    while let Some(node) = stack.pop() {
        out.push(node);
        stack.extend(win.children(node));
    }
    out
}

fn rects_overlap_x(a: (f32, f32), b: (f32, f32)) -> bool {
    a.0 < b.1 - 0.1 && b.0 < a.1 - 0.1
}

fn click_node(headless: &mut HeadlessApp, win_id: ui::tree::WindowId, node: NodeId) {
    let rect = headless
        .window(win_id)
        .expect("win")
        .node_geometry(node)
        .expect("geom")
        .world_rect;
    let position = LogicalPoint::new(
        px(rect.origin.x.0 + rect.size.width.0 * 0.5),
        px(rect.origin.y.0 + rect.size.height.0 * 0.5),
    );
    let win = headless.window_mut(win_id).expect("win");
    let _ = win.handle_input(&InputKind::PointerMove {
        position,
        modifiers: Modifiers::default(),
    });
    let _ = win.handle_input(&InputKind::PointerDown {
        position,
        button: PointerButton::Primary,
        modifiers: Modifiers::default(),
    });
    let _ = win.handle_input(&InputKind::PointerUp {
        position,
        button: PointerButton::Primary,
        modifiers: Modifiers::default(),
    });
}

#[test]
fn titlebar_omits_brand_logo_and_keeps_venues_trigger_strictly_centered() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win_id = headless
        .create_window(
            "TitleBar Center Test",
            LogicalSize::new(px(1024.0), px(TITLEBAR_HEIGHT)),
            ScaleFactor::ONE,
        )
        .expect("headless window");
    let theme = Arc::new(Theme::from_config(ThemeConfig::default()));
    let i18n_store = i18n_locales::catalog::embedded();
    let tr_en = Translate::new(Arc::clone(&i18n_store), Locale::En);
    let tr_zh = Translate::new(i18n_store, Locale::ZhCn);

    let mut bar = {
        let win = headless.window_mut(win_id).expect("win");
        let root = win.root();
        let _ = win.set_layout_style(root, LayoutStyle::default().fill());
        TitleBar::mount(win, root, &theme)
    };

    let cases = [
        ("win_default", "Workspace 1", None, None),
        (
            "win_long_ws",
            "Very Long Workspace Name For Centering Verification",
            None,
            None,
        ),
        ("win_update_badge", "W1", Some("v0.2.0"), None),
        (
            "macos_default",
            "Workspace 1",
            None,
            Some(TITLEBAR_MACOS_MIN_INSET_X_PX),
        ),
        (
            "macos_long_ws_badge",
            "Very Long Workspace Name For Centering Verification",
            Some("v0.2.0"),
            Some(TITLEBAR_MACOS_MIN_INSET_X_PX),
        ),
        ("macos_tahoe_wide_inset", "Workspace 1", None, Some(88)),
    ];

    let brand_ids: Vec<_> = BrandAsset::ALL
        .iter()
        .map(|asset| asset.resource_id())
        .collect();

    for (width, scale_val) in [
        (1024.0_f32, 1.0_f32),
        (1280.0, 1.25),
        (800.0, 1.5),
        (1024.0, 2.0),
    ] {
        let scale = ScaleFactor::new(scale_val);
        {
            let win = headless.window_mut(win_id).expect("win");
            win.resize(LogicalSize::new(px(width), px(TITLEBAR_HEIGHT)), scale);
        }
        for tr in [&tr_en, &tr_zh] {
            for (label, ws_name, badge, macos_traffic_light_inset) in cases {
                let is_macos = macos_traffic_light_inset.is_some();
                let state = TitleBarState {
                    active_workspace_name: SmolStr::new(ws_name),
                    loaded_venues: 2,
                    total_venues: 6,
                    update_badge: badge.map(SmolStr::new),
                    is_maximized: false,
                    macos_traffic_light_inset,
                    workspaces_open: false,
                    venues_open: false,
                    settings_open: false,
                };
                {
                    let win = headless.window_mut(win_id).expect("win");
                    bar.sync(win, &theme, &state, tr);
                }
                headless.step_window(win_id, 16.0).expect("step");

                let win = headless.window(win_id).expect("win");
                let brand_count = subtree_nodes(win, bar.root_node())
                    .into_iter()
                    .filter(|&node| {
                        win.image_content(node)
                            .is_some_and(|img| brand_ids.contains(&img.resource_id))
                    })
                    .count();
                assert_eq!(
                    brand_count, 0,
                    "{label}@{width}x{scale_val}: titlebar must not render brand logo"
                );

                let ws_node = bar.workspace_trigger_node().expect("ws");
                let control_vis = theme.surface_visual(SurfaceRole::Control);
                assert_eq!(
                    win.visual_style(ws_node).expect("ws vis"),
                    control_vis,
                    "{label}@{width}x{scale_val}: ws rest surface must match Control"
                );
                let ws_rect = win.node_geometry(ws_node).expect("ws geom").world_rect;
                let expected_left = macos_traffic_light_inset
                    .map_or(TITLEBAR_INSET_X_PX, |inset| {
                        f32::from(inset.max(TITLEBAR_MACOS_MIN_INSET_X_PX))
                    });
                assert!(
                    (ws_rect.origin.x.0 - expected_left).abs() <= 1.0,
                    "{label}@{width}x{scale_val}: ws left={} expected={expected_left}",
                    ws_rect.origin.x.0
                );
                assert_eq!(TITLEBAR_HEIGHT, 40.0);
                assert_eq!(TITLEBAR_INSET_X_PX, 4.0);
                assert_eq!(TITLEBAR_TRIGGER_HEIGHT, 32.0);
                let tol = 1.0 / scale.value() + 0.01;
                let ws_top_gap = ws_rect.origin.y.0;
                let ws_bottom_gap = TITLEBAR_HEIGHT - (ws_rect.origin.y.0 + ws_rect.size.height.0);
                assert!(
                    (ws_rect.size.height.0 - TITLEBAR_TRIGGER_HEIGHT).abs() <= tol,
                    "{label}@{width}x{scale_val}: ws height={} expected={TITLEBAR_TRIGGER_HEIGHT}",
                    ws_rect.size.height.0
                );
                assert!(
                    (ws_top_gap - TITLEBAR_INSET_X_PX).abs() <= tol
                        && (ws_bottom_gap - TITLEBAR_INSET_X_PX).abs() <= tol,
                    "{label}@{width}x{scale_val}: ws vertical gaps top={ws_top_gap} bottom={ws_bottom_gap} expected={TITLEBAR_INSET_X_PX}"
                );
                let ws_children = win.children(ws_node);
                assert_eq!(ws_children.len(), 3);
                let ws_leading_rect = win.node_rect(ws_children[0]).expect("ws icon rect");
                assert!(
                    (ws_leading_rect.size.width.0 - 16.0).abs() <= tol
                        && (ws_leading_rect.size.height.0 - 16.0).abs() <= tol,
                    "{label}@{width}x{scale_val}: ws leading icon must be 16x16, got {ws_leading_rect:?}"
                );
                let ws_chevron_rect = win.node_rect(ws_children[2]).expect("ws chevron rect");
                assert!(
                    (ws_chevron_rect.size.width.0 - 12.0).abs() <= tol
                        && (ws_chevron_rect.size.height.0 - 12.0).abs() <= tol,
                    "{label}@{width}x{scale_val}: ws chevron must be 12x12, got {ws_chevron_rect:?}"
                );
                if !is_macos {
                    let tb_dev = win.snapped_device_rect(bar.root_node()).expect("tb dev");
                    let ws_dev = win.snapped_device_rect(ws_node).expect("ws dev");
                    let dev_left = ws_dev[0] - tb_dev[0];
                    let dev_top = ws_dev[1] - tb_dev[1];
                    let dev_bottom = (tb_dev[1] + tb_dev[3]) - (ws_dev[1] + ws_dev[3]);
                    assert!(
                        dev_top.abs_diff(dev_left) <= 1
                            && dev_bottom.abs_diff(dev_left) <= 1
                            && dev_top.abs_diff(dev_bottom) <= 1,
                        "{label}@{width}x{scale_val}: physical margins left={dev_left} top={dev_top} bottom={dev_bottom}"
                    );
                    for btn in [
                        bar.settings_button_node().expect("settings"),
                        bar.minimize_button_node().expect("minimize"),
                        bar.maximize_button_node().expect("maximize"),
                        bar.close_button_node().expect("close"),
                    ] {
                        let br = win.node_geometry(btn).expect("win btn geom").world_rect;
                        assert!(
                            (br.size.width.0 - TITLEBAR_WIN_BTN_W).abs() <= tol
                                && (br.size.height.0 - TITLEBAR_HEIGHT).abs() <= tol,
                            "{label}@{width}x{scale_val}: right button {br:?} expected {TITLEBAR_WIN_BTN_W}x{TITLEBAR_HEIGHT}"
                        );
                    }
                }
                if is_macos {
                    let settings_rect = win
                        .node_geometry(bar.settings_button_node().expect("settings"))
                        .expect("settings geom")
                        .world_rect;
                    let settings_right = settings_rect.origin.x.0 + settings_rect.size.width.0;
                    assert!(
                        (settings_right - (width - TITLEBAR_INSET_X_PX)).abs() <= 1.0,
                        "{label}@{width}x{scale_val}: settings right={settings_right} expected={}",
                        width - TITLEBAR_INSET_X_PX
                    );
                    assert!(
                        (settings_rect.size.width.0 - 24.0).abs() <= tol
                            && (settings_rect.size.height.0 - 24.0).abs() <= tol
                            && (settings_rect.origin.y.0 - 8.0).abs() <= tol,
                        "{label}@{width}x{scale_val}: macOS settings button {settings_rect:?} must be 24x24 centered vertically"
                    );
                }

                let venues_node = bar.venues_trigger_node().expect("venues");
                assert_eq!(
                    win.visual_style(venues_node).expect("venues vis"),
                    control_vis,
                    "{label}@{width}x{scale_val}: venues rest surface must match Control"
                );
                let venues_rect = win
                    .node_geometry(venues_node)
                    .expect("venues geom")
                    .world_rect;
                assert!(
                    (venues_rect.size.height.0 - ws_rect.size.height.0).abs() <= tol
                        && (venues_rect.origin.y.0 - ws_rect.origin.y.0).abs() <= tol,
                    "{label}@{width}x{scale_val}: venues rect {venues_rect:?} must match workspace height/y {ws_rect:?}"
                );
                let venues_cx = venues_rect.origin.x.0 + venues_rect.size.width.0 * 0.5;
                let target_cx = width * 0.5;
                let delta = venues_cx - target_cx;
                assert!(
                    delta.abs() <= 0.5 / scale.value() + 0.25,
                    "{label}@{width}x{scale_val}: venues center_x={venues_cx:.2} target={target_cx:.2} delta={delta:+.2}px"
                );

                let drag_nodes = bar.drag_nodes();
                assert_eq!(
                    drag_nodes.len(),
                    2,
                    "{label}@{width}x{scale_val}: expected 2 drag spacers"
                );
                let content_children = win.children(bar.content_slot());
                assert_eq!(content_children.len(), 3);
                let left_cluster = win.children(content_children[0])[0];
                let center_cluster = content_children[1];
                let right_cluster = win.children(content_children[2])[1];
                if badge.is_some() {
                    let badge_node = win.children(right_cluster)[0];
                    let badge_rect = win
                        .node_geometry(badge_node)
                        .expect("badge geom")
                        .world_rect;
                    assert!(
                        (badge_rect.size.height.0 - 24.0).abs() <= tol
                            && (badge_rect.origin.y.0 - 8.0).abs() <= tol,
                        "{label}@{width}x{scale_val}: update badge {badge_rect:?} must be 24px tall and centered vertically"
                    );
                }
                for &drag in &drag_nodes {
                    let dr = win.node_geometry(drag).expect("drag geom").world_rect;
                    assert!(
                        dr.size.width.0 >= 8.0 && (dr.size.height.0 - TITLEBAR_HEIGHT).abs() <= 1.0,
                        "{label}@{width}x{scale_val}: unexpected drag rect {dr:?}"
                    );
                    let drag_span = (dr.origin.x.0, dr.origin.x.0 + dr.size.width.0);
                    for cluster in [left_cluster, center_cluster, right_cluster] {
                        let cr = win.node_geometry(cluster).expect("cluster geom").world_rect;
                        let cluster_span = (cr.origin.x.0, cr.origin.x.0 + cr.size.width.0);
                        assert!(
                            !rects_overlap_x(drag_span, cluster_span),
                            "{label}@{width}x{scale_val}: drag spacer {drag_span:?} overlaps cluster {cluster_span:?}"
                        );
                    }
                }
            }
        }
    }

    let open_state = TitleBarState {
        active_workspace_name: SmolStr::new("Workspace 1"),
        loaded_venues: 2,
        total_venues: 6,
        update_badge: None,
        is_maximized: false,
        macos_traffic_light_inset: None,
        workspaces_open: true,
        venues_open: true,
        settings_open: false,
    };
    {
        let win = headless.window_mut(win_id).expect("win");
        bar.sync(win, &theme, &open_state, &tr_en);
    }
    headless.step_window(win_id, 16.0).expect("step open");
    let win = headless.window(win_id).expect("win");
    let expected_open_vis = theme
        .surface_visual(SurfaceRole::Control)
        .with_background(theme.palette.accent_soft)
        .with_border(px(1.0), theme.palette.accent_border);
    assert_eq!(
        win.visual_style(bar.workspace_trigger_node().expect("ws open"))
            .expect("ws open vis"),
        expected_open_vis
    );
    assert_eq!(
        win.visual_style(bar.venues_trigger_node().expect("venues open"))
            .expect("venues open vis"),
        expected_open_vis
    );
}

#[test]
fn titlebar_actions_maximized_icon_and_settings_active_state() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win_id = headless
        .create_window(
            "TitleBar Actions Test",
            LogicalSize::new(px(1024.0), px(TITLEBAR_HEIGHT)),
            ScaleFactor::ONE,
        )
        .expect("headless window");
    let theme = Arc::new(Theme::from_config(ThemeConfig::default()));
    let tr = Translate::new(i18n_locales::catalog::embedded(), Locale::En);

    let mut bar = {
        let win = headless.window_mut(win_id).expect("win");
        let root = win.root();
        let _ = win.set_layout_style(root, LayoutStyle::default().fill());
        TitleBar::mount(win, root, &theme)
    };

    let mut state = TitleBarState {
        active_workspace_name: SmolStr::new_static("Desk"),
        loaded_venues: 0,
        total_venues: 6,
        update_badge: Some(SmolStr::new_static("v0.3.0")),
        is_maximized: false,
        macos_traffic_light_inset: None,
        workspaces_open: false,
        venues_open: false,
        settings_open: false,
    };
    {
        let win = headless.window_mut(win_id).expect("win");
        bar.sync(win, &theme, &state, &tr);
        bar.sync(win, &theme, &state, &tr);
    }
    headless.step_window(win_id, 16.0).expect("step");

    let drag_rects = bar.compute_drag_rects(headless.window(win_id).expect("win"));
    assert_eq!(drag_rects.len(), 2);
    assert!(drag_rects.iter().all(|r| r[2] > 0 && r[3] > 0));

    let (ws_btn, venues_btn, badge_btn, settings_btn, min_btn, max_btn, close_btn) = {
        let win = headless.window(win_id).expect("win");
        let content_children = win.children(bar.content_slot());
        let right_cluster = win.children(content_children[2])[1];
        let badge_node = win.children(right_cluster)[0];
        let max_node = bar.maximize_button_node().expect("max");
        let max_icon = win.children(max_node)[0];
        assert_eq!(
            win.image_content(max_icon).expect("max icon").resource_id,
            IconName::Maximize.resource_id()
        );
        (
            bar.workspace_trigger_node().expect("ws"),
            bar.venues_trigger_node().expect("venues"),
            badge_node,
            bar.settings_button_node().expect("settings"),
            bar.minimize_button_node().expect("min"),
            max_node,
            bar.close_button_node().expect("close"),
        )
    };

    for node in [
        ws_btn,
        venues_btn,
        badge_btn,
        settings_btn,
        min_btn,
        max_btn,
        close_btn,
    ] {
        click_node(&mut headless, win_id, node);
    }
    assert_eq!(
        bar.drain_actions(),
        vec![
            TitleBarAction::ToggleWorkspaces,
            TitleBarAction::ToggleVenues,
            TitleBarAction::OpenUpdater,
            TitleBarAction::OpenSettings,
            TitleBarAction::Minimize,
            TitleBarAction::ToggleMaximize,
            TitleBarAction::CloseWindow,
        ]
    );
    assert!(bar.drain_actions().is_empty());

    state.settings_open = true;
    {
        let win = headless.window_mut(win_id).expect("win");
        bar.sync(win, &theme, &state, &tr);
    }
    assert_eq!(bar.settings_button_node(), Some(settings_btn));

    state.is_maximized = true;
    {
        let win = headless.window_mut(win_id).expect("win");
        bar.sync(win, &theme, &state, &tr);
    }
    headless.step_window(win_id, 16.0).expect("step max");
    let win = headless.window(win_id).expect("win");
    let restored_icon = win.children(bar.maximize_button_node().expect("max"))[0];
    assert_eq!(
        win.image_content(restored_icon)
            .expect("restore icon")
            .resource_id,
        IconName::Restore.resource_id()
    );
}
