use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use ui_core::{
    animation::{PropertyKind, SpringConfig, TransitionCurve},
    chart::{BarInstance, ChartContent, PolylineLayer},
    color::Color,
    event::{InputKind, KeyCode, Modifiers, PointerButton},
    headless::{HeadlessApp, HeadlessBackend, compare_snapshots, save_snapshot_png},
    interaction::{EventPhase, PopupKind, Propagation, RoutedEvent},
    math::{CornerRadii, LogicalEdges, LogicalPoint, LogicalSize, ScaleFactor, px},
    platform::Dispatcher,
    style::{
        BorderStyle, Cursor, GradientKind, GradientStyle, LayoutStyle, ShadowStyle, VisualStyle,
    },
    text::{TextAlign, TextContent, TextStyle},
    tree::{ChartNodeId, FocusPolicy, NodeKind, TextNodeId},
};

#[test]
fn popup_modal_dismissible_and_submenu_cascade_and_pointer_capture_cleanup() {
    let mut headless = HeadlessApp::new(HeadlessBackend::CpuReference);
    let win = headless
        .create_window(
            "interaction",
            LogicalSize::new(px(600.0), px(400.0)),
            ScaleFactor::ONE,
        )
        .unwrap();

    let (bg_btn, modal_root, menu_root, sub_root) = {
        let w = headless.window_mut(win).unwrap();
        let root = w.tree.root();
        let _ = w
            .tree
            .set_layout_style(root, Arc::new(LayoutStyle::default().column().fill()));
        let bg_btn = w
            .tree
            .create_node(
                root,
                NodeKind::Box,
                Arc::new(LayoutStyle::default().size(px(120.0), px(40.0))),
                Arc::new(VisualStyle {
                    background: Color::hex(0x2563EB),
                    ..Default::default()
                }),
            )
            .unwrap();
        w.tree.rare_mut(bg_btn).unwrap().focus_policy = FocusPolicy::TabStop;

        let modal_root = w
            .tree
            .create_node(
                root,
                NodeKind::Box,
                Arc::new(
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(200.0), px(120.0))
                        .size(px(200.0), px(150.0)),
                ),
                Arc::new(VisualStyle {
                    background: Color::hex(0x1F2937),
                    ..Default::default()
                }),
            )
            .unwrap();
        let menu_root = w
            .tree
            .create_node(
                root,
                NodeKind::Box,
                Arc::new(LayoutStyle::default().size(px(100.0), px(80.0))),
                VisualStyle::default_arc(),
            )
            .unwrap();
        let sub_root = w
            .tree
            .create_node(
                root,
                NodeKind::Box,
                Arc::new(LayoutStyle::default().size(px(100.0), px(80.0))),
                VisualStyle::default_arc(),
            )
            .unwrap();
        (bg_btn, modal_root, menu_root, sub_root)
    };

    headless.step_window(win, 16.0).unwrap();

    let dismissed_modal = Arc::new(AtomicUsize::new(0));
    let bg_clicks = Arc::new(AtomicUsize::new(0));
    {
        let w = headless.window_mut(win).unwrap();
        let c = Arc::clone(&bg_clicks);
        w.interaction
            .on_event(bg_btn, EventPhase::Target, move |ev, _| {
                if matches!(ev.event, ui_core::interaction::RoutedEvent::Click { .. }) {
                    c.fetch_add(1, Ordering::SeqCst);
                }
                Propagation::Continue
            });
        let dm = Arc::clone(&dismissed_modal);
        w.interaction.popups.open(
            modal_root,
            PopupKind::Modal { dismissible: true },
            None,
            Some(Box::new(move |_, _| {
                dm.fetch_add(1, Ordering::SeqCst);
            })),
        );
    }

    headless.click(win, 20.0, 20.0);
    assert_eq!(dismissed_modal.load(Ordering::SeqCst), 1);
    assert_eq!(bg_clicks.load(Ordering::SeqCst), 0);

    let cascade_count = Arc::new(AtomicUsize::new(0));
    {
        let w = headless.window_mut(win).unwrap();
        let c1 = Arc::clone(&cascade_count);
        let menu_id = w.interaction.popups.open(
            menu_root,
            PopupKind::Menu,
            None,
            Some(Box::new(move |_, _| {
                c1.fetch_add(1, Ordering::SeqCst);
            })),
        );
        let c2 = Arc::clone(&cascade_count);
        w.interaction.popups.open(
            sub_root,
            PopupKind::Submenu { parent: menu_id },
            None,
            Some(Box::new(move |_, _| {
                c2.fetch_add(1, Ordering::SeqCst);
            })),
        );
        let closed = w.close_popup(menu_id);
        assert_eq!(closed.len(), 2);
        assert_eq!(cascade_count.load(Ordering::SeqCst), 2);

        w.interaction.capture_pointer(bg_btn);
        assert_eq!(w.interaction.pointer_capture(), Some(bg_btn));
        w.remove_node(bg_btn);
        assert_eq!(w.interaction.pointer_capture(), None);
    }
}

#[test]
fn a11y_zero_cost_gate_and_accesskit_consumer_validation() {
    let mut headless = HeadlessApp::new(HeadlessBackend::CpuReference);
    let win = headless
        .create_window(
            "Kytrix A11y Window",
            LogicalSize::new(px(400.0), px(300.0)),
            ScaleFactor::ONE,
        )
        .unwrap();

    {
        let w = headless.window_mut(win).unwrap();
        let root = w.tree.root();
        let btn = w
            .tree
            .create_node(
                root,
                NodeKind::Box,
                Arc::new(LayoutStyle::default().size(px(120.0), px(36.0))),
                VisualStyle::default_arc(),
            )
            .unwrap();
        let rare = w.tree.rare_mut(btn).unwrap();
        rare.focus_policy = FocusPolicy::TabStop;
        rare.a11y_role = Some(accesskit::Role::Button);
        rare.a11y_label = Some("Submit Order".into());

        assert!(
            w.a11y
                .build_update(&w.tree, &w.texts, &w.scroll, &w.interaction.focus)
                .is_none()
        );
    }

    headless.step_window(win, 16.0).unwrap();
    headless.key_tap(win, KeyCode::Tab, Modifiers::empty());

    let update = headless.build_a11y_update(win).expect("active a11y update");
    let consumer = accesskit_consumer::Tree::new(update, true);
    let state = consumer.state();
    assert_eq!(state.root().label().as_deref(), Some("Kytrix A11y Window"));
    let focused = state.focus().expect("focused node");
    assert_eq!(focused.label().as_deref(), Some("Submit Order"));
}

#[test]
fn dual_lane_cpu_vs_wgpu_parity_zero_idle_and_motion_only_gates() {
    let mut cpu_app = HeadlessApp::new(HeadlessBackend::CpuReference);
    let cpu_win = cpu_app
        .create_window(
            "Parity CPU",
            LogicalSize::new(px(640.0), px(400.0)),
            ScaleFactor::ONE,
        )
        .unwrap();
    let animated_card = build_showcase_scene(&mut cpu_app, cpu_win);
    let first_cpu = cpu_app.step_window(cpu_win, 16.666).unwrap();
    assert!(first_cpu.did_render);
    assert!(first_cpu.render_stats.draw_calls <= 12);
    assert!(first_cpu.render_stats.glyph_quads > 20);
    assert!(first_cpu.render_stats.chart_triangles > 0);

    for _ in 0..10 {
        let idle = cpu_app.step_window(cpu_win, 16.666).unwrap();
        assert!(idle.idle);
        assert!(!idle.did_render);
    }

    let cpu_img = cpu_app.readback(cpu_win).unwrap();
    save_snapshot_png(&cpu_img, "target/ui_core_snapshots/terminal_cpu_ref.png").unwrap();

    if let Ok(mut wgpu_app) = HeadlessApp::new(HeadlessBackend::WgpuAuto)
        .create_window(
            "Parity WGPU",
            LogicalSize::new(px(640.0), px(400.0)),
            ScaleFactor::ONE,
        )
        .map(|win| {
            let mut app = HeadlessApp::new(HeadlessBackend::WgpuAuto);
            let _ = win;
            let w = app
                .create_window(
                    "Parity WGPU",
                    LogicalSize::new(px(640.0), px(400.0)),
                    ScaleFactor::ONE,
                )
                .unwrap();
            (app, w)
        })
    {
        build_showcase_scene(&mut wgpu_app.0, wgpu_app.1);
        let first_gpu = wgpu_app.0.step_window(wgpu_app.1, 16.666).unwrap();
        assert!(first_gpu.did_render);
        assert!(first_gpu.render_stats.draw_calls <= 12);
        let gpu_img = wgpu_app.0.readback(wgpu_app.1).unwrap();
        save_snapshot_png(&gpu_img, "target/ui_core_snapshots/terminal_wgpu.png").unwrap();

        let diff = compare_snapshots(&cpu_img, &gpu_img, 12).unwrap();
        assert!(
            diff.differing_ratio() < 0.05,
            "CPU vs WGPU diff ratio too high: {:.4} (mean_abs={:.2}, max={})",
            diff.differing_ratio(),
            diff.mean_abs_diff,
            diff.max_channel_diff
        );
    }

    {
        let w = cpu_app.window_mut(cpu_win).unwrap();
        w.timeline.start_scalar(
            Some(animated_card),
            PropertyKind::TranslateY,
            0.0,
            24.0,
            TransitionCurve::Spring(SpringConfig::SNAPPY),
            0.0,
        );
    }
    let paint_bind = cpu_app.step_window(cpu_win, 16.666).unwrap();
    assert!(paint_bind.did_render);
    let motion_only = cpu_app.step_window(cpu_win, 16.666).unwrap();
    assert!(motion_only.did_render);
    assert!(motion_only.motion_only_update);
    assert!(!motion_only.did_layout);
    assert!(!motion_only.did_paint);
}

#[test]
fn dispatcher_seqcst_wakeup_delivery() {
    let dispatcher = Dispatcher::new();
    let woken = Arc::new(AtomicUsize::new(0));
    let ran = Arc::new(AtomicUsize::new(0));
    let ran_clone = Arc::clone(&ran);
    dispatcher.post(move || {
        ran_clone.fetch_add(1, Ordering::SeqCst);
    });
    let w_clone = Arc::clone(&woken);
    dispatcher.attach_waker(Arc::new(move || {
        w_clone.fetch_add(1, Ordering::SeqCst);
    }));
    assert_eq!(woken.load(Ordering::SeqCst), 1);
    assert_eq!(dispatcher.run_pending(), 1);
    assert_eq!(ran.load(Ordering::SeqCst), 1);
}

fn build_showcase_scene(
    headless: &mut HeadlessApp,
    win: ui_core::tree::WindowId,
) -> ui_core::tree::NodeId {
    let w = headless.window_mut(win).unwrap();
    w.clear_color = Color::hex(0x0B0F17);
    let root = w.tree.root();
    let _ = w.tree.set_layout_style(
        root,
        Arc::new(
            LayoutStyle::default()
                .column()
                .fill()
                .padding(LogicalEdges::all(px(12.0)))
                .gap(px(10.0), px(10.0)),
        ),
    );

    let header = w
        .tree
        .create_node(
            root,
            NodeKind::Box,
            Arc::new(
                LayoutStyle::default()
                    .row()
                    .height(px(40.0))
                    .width_percent(1.0)
                    .padding(LogicalEdges::xy(px(12.0), px(8.0))),
            ),
            Arc::new(VisualStyle {
                background: Color::hex(0x111827),
                gradient: Some(GradientStyle {
                    kind: GradientKind::Horizontal,
                    start: Color::hex(0x111827),
                    end: Color::hex(0x1E293B),
                }),
                border: BorderStyle {
                    width: px(1.0),
                    color: Color::hex(0x334155),
                },
                corner_radius: CornerRadii::all(px(8.0)),
                shadow: Some(ShadowStyle {
                    offset: LogicalPoint::new(px(0.0), px(3.0)),
                    blur: px(8.0),
                    spread: px(0.0),
                    color: Color::rgba8(0, 0, 0, 110),
                }),
                ..Default::default()
            }),
        )
        .unwrap();

    let title = w
        .tree
        .create_node(
            header,
            NodeKind::Text(TextNodeId(1)),
            Arc::new(LayoutStyle::default().flex_grow(1.0)),
            VisualStyle::default_arc(),
        )
        .unwrap();
    w.texts.set(
        title,
        TextContent::styled(
            "BTC/USDT 64,231.85 +2.41%",
            TextStyle::default()
                .with_size(px(15.0))
                .with_color(Color::hex(0xF8FAFC))
                .with_tabular_nums(true),
        ),
    );

    let body = w
        .tree
        .create_node(
            root,
            NodeKind::Box,
            Arc::new(
                LayoutStyle::default()
                    .row()
                    .flex_grow(1.0)
                    .width_percent(1.0)
                    .gap(px(10.0), px(0.0)),
            ),
            VisualStyle::default_arc(),
        )
        .unwrap();

    let chart_box = w
        .tree
        .create_node(
            body,
            NodeKind::Box,
            Arc::new(
                LayoutStyle::default()
                    .column()
                    .flex_grow(1.0)
                    .height_percent(1.0)
                    .padding(LogicalEdges::all(px(8.0))),
            ),
            Arc::new(VisualStyle {
                background: Color::hex(0x111827),
                border: BorderStyle {
                    width: px(1.0),
                    color: Color::hex(0x1F2937),
                },
                corner_radius: CornerRadii::all(px(6.0)),
                ..Default::default()
            }),
        )
        .unwrap();

    let chart_node = w
        .tree
        .create_node(
            chart_box,
            NodeKind::Chart(ChartNodeId(1)),
            Arc::new(LayoutStyle::default().fill()),
            VisualStyle::default_arc(),
        )
        .unwrap();
    let mut chart = ChartContent::new();
    let mut bars = Vec::new();
    let mut pts = Vec::new();
    for i in 0..20 {
        let x = 16.0 + i as f32 * 16.0;
        let open = 150.0 + (i as f32 * 0.5).sin() * 40.0;
        let close = 150.0 + ((i + 1) as f32 * 0.5).sin() * 40.0;
        let col = if close < open {
            Color::hex(0x10B981)
        } else {
            Color::hex(0xEF4444)
        };
        bars.push(BarInstance::candle(
            x,
            8.0,
            open,
            close,
            open.min(close) - 14.0,
            open.max(close) + 14.0,
            col,
        ));
        pts.push(LogicalPoint::new(px(x), px((open + close) * 0.5)));
    }
    chart.push_bars(bars);
    chart.push_polyline(PolylineLayer::new(pts, px(2.0), Color::hex(0x38BDF8)));
    w.charts.set(chart_node, chart);

    let book = w
        .tree
        .create_node(
            body,
            NodeKind::Box,
            Arc::new(
                LayoutStyle::default()
                    .column()
                    .width(px(220.0))
                    .height_percent(1.0)
                    .padding(LogicalEdges::all(px(8.0)))
                    .gap(px(0.0), px(3.0)),
            ),
            Arc::new(VisualStyle {
                background: Color::hex(0x111827),
                border: BorderStyle {
                    width: px(1.0),
                    color: Color::hex(0x1F2937),
                },
                corner_radius: CornerRadii::all(px(6.0)),
                ..Default::default()
            }),
        )
        .unwrap();

    for row in 0..12 {
        let is_ask = row < 6;
        let rbox = w
            .tree
            .create_node(
                book,
                NodeKind::Box,
                Arc::new(
                    LayoutStyle::default()
                        .row()
                        .height(px(20.0))
                        .width_percent(1.0)
                        .padding(LogicalEdges::xy(px(4.0), px(2.0))),
                ),
                Arc::new(VisualStyle {
                    background: if is_ask {
                        Color::rgba8(239, 68, 68, 28)
                    } else {
                        Color::rgba8(16, 185, 129, 28)
                    },
                    corner_radius: CornerRadii::all(px(2.0)),
                    ..Default::default()
                }),
            )
            .unwrap();
        let pnode = w
            .tree
            .create_node(
                rbox,
                NodeKind::Text(TextNodeId(50 + row * 2)),
                Arc::new(LayoutStyle::default().flex_grow(1.0)),
                VisualStyle::default_arc(),
            )
            .unwrap();
        w.texts.set(
            pnode,
            TextContent::styled(
                format!("{:.2}", 64230.0 + (6 - row as i32) as f64 * 0.5),
                TextStyle::default()
                    .with_size(px(12.0))
                    .with_color(if is_ask {
                        Color::hex(0xF87171)
                    } else {
                        Color::hex(0x34D399)
                    })
                    .with_tabular_nums(true),
            ),
        );
        let qnode = w
            .tree
            .create_node(
                rbox,
                NodeKind::Text(TextNodeId(51 + row * 2)),
                Arc::new(LayoutStyle::default().width(px(72.0))),
                VisualStyle::default_arc(),
            )
            .unwrap();
        w.texts.set(
            qnode,
            TextContent::styled(
                format!("{:.3}", 0.5 + row as f64 * 0.17),
                TextStyle::default()
                    .with_size(px(12.0))
                    .with_color(Color::hex(0xCBD5E1))
                    .with_align(TextAlign::End)
                    .with_tabular_nums(true),
            ),
        );
    }

    header
}

#[test]
fn direct_window_event_mutation_capture_release_hover_and_self_removal() {
    let mut app = HeadlessApp::new(HeadlessBackend::CpuReference);
    let win = app
        .create_window(
            "direct-window-dispatch",
            LogicalSize::new(px(400.0), px(200.0)),
            ScaleFactor::ONE,
        )
        .unwrap();

    let (row, first, sash, second, removable) = {
        let w = app.window_mut(win).unwrap();
        let root = w.tree.root();
        let _ = w
            .tree
            .set_layout_style(root, Arc::new(LayoutStyle::default().column().fill()));
        let row = w
            .tree
            .create_node(
                root,
                NodeKind::Box,
                Arc::new(LayoutStyle::default().row().size(px(300.0), px(60.0))),
                VisualStyle::default_arc(),
            )
            .unwrap();
        let first = w
            .tree
            .create_node(
                row,
                NodeKind::Box,
                Arc::new(
                    LayoutStyle::default()
                        .height_percent(1.0)
                        .flex_grow(0.4)
                        .flex_basis(px(0.0))
                        .min_size(px(0.0), px(0.0))
                        .overflow_hidden(),
                ),
                VisualStyle::default_arc(),
            )
            .unwrap();
        let sash = w
            .tree
            .create_node(
                row,
                NodeKind::Box,
                Arc::new(
                    LayoutStyle::default()
                        .size(px(10.0), px(60.0))
                        .flex_shrink(0.0),
                ),
                VisualStyle::default_arc(),
            )
            .unwrap();
        w.tree
            .set_inherited_patch(
                sash,
                ui_core::style::InheritedPatch {
                    cursor: ui_core::style::InheritValue::Value(Cursor::ResizeEw),
                    ..Default::default()
                },
            )
            .unwrap();
        let second = w
            .tree
            .create_node(
                row,
                NodeKind::Box,
                Arc::new(
                    LayoutStyle::default()
                        .height_percent(1.0)
                        .flex_grow(0.6)
                        .flex_basis(px(0.0))
                        .min_size(px(0.0), px(0.0))
                        .overflow_hidden(),
                ),
                VisualStyle::default_arc(),
            )
            .unwrap();
        let removable = w
            .tree
            .create_node(
                root,
                NodeKind::Box,
                Arc::new(LayoutStyle::default().size(px(80.0), px(30.0))),
                VisualStyle::default_arc(),
            )
            .unwrap();
        (row, first, sash, second, removable)
    };

    {
        let w = app.window_mut(win).unwrap();
        w.interaction
            .on_event(sash, EventPhase::Target, move |ev, window| match ev.event {
                RoutedEvent::PointerDown {
                    button: PointerButton::Primary,
                    ..
                } => {
                    window.capture_pointer(sash);
                    let mut f_ls = (**window.tree.layout_style(first).unwrap()).clone();
                    f_ls.taffy.flex_grow = 0.7;
                    let _ = window.tree.set_layout_style(first, Arc::new(f_ls));
                    let mut s_ls = (**window.tree.layout_style(second).unwrap()).clone();
                    s_ls.taffy.flex_grow = 0.3;
                    let _ = window.tree.set_layout_style(second, Arc::new(s_ls));
                    window.mark_scene_dirty();
                    Propagation::Stop
                }
                _ => Propagation::Continue,
            });
        w.interaction
            .on_event(removable, EventPhase::Target, move |ev, window| {
                if matches!(ev.event, RoutedEvent::Click { .. }) {
                    window.remove_node(removable);
                    return Propagation::Stop;
                }
                Propagation::Continue
            });
    }

    app.step_window(win, 16.0).unwrap();
    let _ = row;
    let sash_rect = app
        .window(win)
        .unwrap()
        .tree
        .geometry(sash)
        .unwrap()
        .world_rect;
    let down_pt = LogicalPoint::new(
        px(sash_rect.origin.x.value() + 5.0),
        px(sash_rect.origin.y.value() + 30.0),
    );
    let down_out = app.inject_input(
        win,
        InputKind::PointerDown {
            position: down_pt,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    assert_eq!(down_out.cursor, Cursor::ResizeEw);
    assert_eq!(
        app.window(win).unwrap().interaction.pointer_capture(),
        Some(sash)
    );

    app.step_window(win, 16.0).unwrap();
    let new_first_w = app
        .window(win)
        .unwrap()
        .tree
        .geometry(first)
        .unwrap()
        .world_rect
        .size
        .width
        .value();
    assert!(
        (new_first_w - 203.0).abs() < 2.0,
        "flex_grow update inside on_event must relayout parent, got {new_first_w}"
    );

    let outside_pt = LogicalPoint::new(px(380.0), px(180.0));
    let up_out = app.inject_input(
        win,
        InputKind::PointerUp {
            position: outside_pt,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    assert_eq!(up_out.cursor, Cursor::Default);
    assert_eq!(app.window(win).unwrap().interaction.pointer_capture(), None);
    assert!(!app.window(win).unwrap().interaction.is_hovered(sash));

    let rem_rect = app
        .window(win)
        .unwrap()
        .tree
        .geometry(removable)
        .unwrap()
        .world_rect;
    app.click(
        win,
        rem_rect.origin.x.value() + 20.0,
        rem_rect.origin.y.value() + 10.0,
    );
    assert!(!app.window(win).unwrap().tree.is_alive(removable));
}

#[test]
fn popup_exit_freezes_position_clears_a11y_and_owner_lifecycle() {
    use ui_core::{
        animation::{Easing, PropertyKind, RepeatMode, TransitionCurve},
        interaction::{PopupPlacement, PopupSide},
        tree::dirty::DirtyFlags,
    };

    let mut app = HeadlessApp::new(HeadlessBackend::CpuReference);
    let win = app
        .create_window(
            "popup-freeze-test",
            LogicalSize::new(px(640.0), px(420.0)),
            ScaleFactor::ONE,
        )
        .unwrap();

    let trigger_clicks = Arc::new(AtomicUsize::new(0));
    let dismiss_count = Arc::new(AtomicUsize::new(0));

    let (root, trigger) = {
        let w = app.window_mut(win).unwrap();
        let root = w.tree.root();
        let trigger = w
            .tree
            .create_node(
                root,
                NodeKind::Box,
                Arc::new(
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(220.0), px(140.0))
                        .size(px(140.0), px(30.0)),
                ),
                VisualStyle::default_arc(),
            )
            .unwrap();
        let clicks = Arc::clone(&trigger_clicks);
        w.interaction
            .on_event(trigger, EventPhase::Target, move |ev, _| {
                if matches!(ev.event, ui_core::interaction::RoutedEvent::Click { .. }) {
                    clicks.fetch_add(1, Ordering::SeqCst);
                }
                Propagation::Stop
            });
        (root, trigger)
    };

    app.step_window(win, 16.0).unwrap();

    let (popup1, child1) = {
        let w = app.window_mut(win).unwrap();
        let anchor = w.node_screen_rect(trigger);
        let popup = w
            .tree
            .create_node(
                root,
                NodeKind::Box,
                Arc::new(LayoutStyle::default().absolute().size(px(180.0), px(100.0))),
                VisualStyle::default_arc(),
            )
            .unwrap();
        let child = w
            .tree
            .create_node(
                popup,
                NodeKind::Box,
                Arc::new(LayoutStyle::default().size(px(180.0), px(28.0))),
                VisualStyle::default_arc(),
            )
            .unwrap();
        let rare = w.tree.rare_mut(child).unwrap();
        rare.focus_policy = FocusPolicy::TabStop;
        rare.a11y_role = Some(accesskit::Role::ListBoxOption);
        rare.a11y_label = Some("Option A".into());
        rare.a11y_value = Some("A".into());

        let dc = Arc::clone(&dismiss_count);
        w.interaction.popups.open_owned(
            popup,
            trigger,
            PopupKind::Popover,
            Some(PopupPlacement {
                anchor,
                side: PopupSide::Bottom,
                offset: 4.0,
                margin: 6.0,
            }),
            Some(Box::new(move |_, _| {
                dc.fetch_add(1, Ordering::SeqCst);
            })),
        );
        (popup, child)
    };

    app.step_window(win, 16.0).unwrap();

    let open_rect = app
        .window(win)
        .unwrap()
        .tree
        .geometry(popup1)
        .unwrap()
        .world_rect;
    assert!((open_rect.origin.x.value() - 220.0).abs() < 0.5);
    assert!((open_rect.origin.y.value() - 174.0).abs() < 0.5);

    app.click(win, 260.0, 155.0);
    assert_eq!(dismiss_count.load(Ordering::SeqCst), 1);
    assert_eq!(
        trigger_clicks.load(Ordering::SeqCst),
        0,
        "clicking owner trigger while owned popup is open must dismiss without reopening"
    );

    {
        let w = app.window_mut(win).unwrap();
        let handle = w.timeline.start_scalar(
            Some(popup1),
            PropertyKind::Opacity,
            1.0,
            0.0,
            TransitionCurve::Timed {
                duration_s: 0.12,
                easing: Easing::EaseIn,
                repeat: RepeatMode::Once,
            },
            0.0,
        );
        w.schedule_exit_removal(popup1, handle);
        let p_rare = w.tree.rare(popup1).unwrap();
        assert!(p_rare.pointer_transparent);
        let c_rare = w.tree.rare(child1).unwrap();
        assert!(c_rare.pointer_transparent);
        assert_eq!(c_rare.focus_policy, FocusPolicy::None);
        assert_eq!(c_rare.a11y_role, None);
        assert_eq!(c_rare.a11y_label, None);
        assert_eq!(c_rare.a11y_value, None);

        w.tree.mark_dirty(root, DirtyFlags::LAYOUT);
        w.mark_scene_dirty();
    }

    app.step_window(win, 40.0).unwrap();
    {
        let w = app.window(win).unwrap();
        assert!(w.tree.is_alive(popup1));
        let mid_rect = w.tree.geometry(popup1).unwrap().world_rect;
        assert!(
            (mid_rect.origin.x.value() - open_rect.origin.x.value()).abs() < 0.5
                && (mid_rect.origin.y.value() - open_rect.origin.y.value()).abs() < 0.5,
            "exiting popup jumped from {:?} to {:?}",
            open_rect.origin,
            mid_rect.origin
        );
    }

    app.step_window(win, 120.0).unwrap();
    assert!(!app.window(win).unwrap().tree.is_alive(popup1));

    let popup2 = {
        let w = app.window_mut(win).unwrap();
        let popup = w
            .tree
            .create_node(
                root,
                NodeKind::Box,
                Arc::new(LayoutStyle::default().absolute().size(px(120.0), px(60.0))),
                VisualStyle::default_arc(),
            )
            .unwrap();
        w.interaction
            .popups
            .open_owned(popup, trigger, PopupKind::Popover, None, None);
        popup
    };
    {
        let w = app.window_mut(win).unwrap();
        w.remove_node(trigger);
        assert!(!w.tree.is_alive(popup2));
        assert!(w.interaction.popups.is_empty());
    }
}
