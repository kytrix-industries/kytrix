use std::{
    cell::Cell,
    collections::{HashMap, HashSet, VecDeque},
    panic::{AssertUnwindSafe, catch_unwind},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use proptest::prelude::*;

use crate::{
    a11y::{A11yProjector, from_a11y_id, to_a11y_id},
    animation::{Easing, PropertyKind, RepeatMode, SpringConfig, TransitionCurve},
    app::{App, FramePacer},
    chart::{BarInstance, ChartContent, PolylineLayer},
    color::Color,
    event::{InputKind, KeyCode, Modifiers, PointerButton, ScrollDelta, ScrollPhase},
    headless::{HeadlessApp, HeadlessBackend},
    interaction::{
        EventPhase, FocusManager, InteractionEngine, PopupAlign, PopupKind, PopupPlacement,
        PopupSide, Propagation, RoutedEvent, dispatch_path, emit_focus_diff, reveal_node,
        route_scroll,
    },
    math::{CornerRadii, LogicalEdges, LogicalPoint, LogicalRect, LogicalSize, ScaleFactor, px},
    runtime::types::Dispatcher,
    style::{
        BorderStyle, Cursor, GradientKind, GradientStyle, InheritValue, InheritedPatch,
        LayoutStyle, ShadowStyle, VisualStyle, resolve_dirty_subtrees,
    },
    text::{
        edit::TextEditor,
        shaper::{TextAlign, TextContent, TextStore, TextStyle},
    },
    tree::{
        ChartNodeId, DirtyFlags, DomTree, FocusPolicy, LayoutGeometry, NodeId, NodeKind,
        ScrollAxes, ScrollStore, TextNodeId, WindowId,
    },
};

#[test]
fn popup_modal_dismissible_and_submenu_cascade_and_pointer_capture_cleanup() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "interaction",
            LogicalSize::new(px(600.0), px(400.0)),
            ScaleFactor::ONE,
        )
        .unwrap();

    let (bg_btn, modal_root, menu_root, sub_root) = {
        let w = headless.window_mut(win).unwrap();
        let root = w.root();
        let _ = w.set_layout_style(root, LayoutStyle::default().column().fill());
        let bg_btn = w
            .create_box(
                root,
                LayoutStyle::default().size(px(120.0), px(40.0)),
                VisualStyle {
                    background: Color::hex(0x2563EB),
                    ..Default::default()
                },
            )
            .unwrap();
        w.set_focus_policy(bg_btn, FocusPolicy::TabStop);

        let modal_root = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(200.0), px(120.0))
                    .size(px(200.0), px(150.0)),
                VisualStyle {
                    background: Color::hex(0x1F2937),
                    ..Default::default()
                },
            )
            .unwrap();
        let menu_root = w
            .create_box(
                root,
                LayoutStyle::default().size(px(100.0), px(80.0)),
                VisualStyle::default(),
            )
            .unwrap();
        let sub_root = w
            .create_box(
                root,
                LayoutStyle::default().size(px(100.0), px(80.0)),
                VisualStyle::default(),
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
        w.on_event(bg_btn, EventPhase::Target, move |ev, _| {
            if matches!(ev.event, RoutedEvent::Click { .. }) {
                c.fetch_add(1, Ordering::SeqCst);
            }
            Propagation::Continue
        });
        let dm = Arc::clone(&dismissed_modal);
        w.open_popup(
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
        let pop_id = w.open_popup(
            menu_root,
            PopupKind::Popover,
            None,
            Some(Box::new(move |_, _| {
                c1.fetch_add(1, Ordering::SeqCst);
            })),
        );
        let _ = sub_root;
        let closed = w.close_popup(pop_id);
        assert_eq!(closed.len(), 1);
        assert_eq!(cascade_count.load(Ordering::SeqCst), 1);

        w.capture_pointer(bg_btn);
        assert_eq!(w.pointer_capture(), Some(bg_btn));
        w.remove_node(bg_btn);
        assert_eq!(w.pointer_capture(), None);
    }
}

#[test]
fn a11y_zero_cost_gate_and_accesskit_consumer_validation() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "Kytrix A11y Window",
            LogicalSize::new(px(400.0), px(300.0)),
            ScaleFactor::ONE,
        )
        .unwrap();

    {
        let w = headless.window_mut(win).unwrap();
        let root = w.root();
        let btn = w
            .create_box(
                root,
                LayoutStyle::default().size(px(120.0), px(36.0)),
                VisualStyle::default(),
            )
            .unwrap();
        w.set_focus_policy(btn, FocusPolicy::TabStop);
        w.set_a11y(btn, accesskit::Role::Button, "Submit Order", None);
        assert!(w.build_a11y_update().is_none());
    }

    headless.step_window(win, 16.0).unwrap();
    headless.key_tap(win, KeyCode::Tab, Modifiers::empty());

    let update = {
        let w = headless.window_mut(win).unwrap();
        w.activate_a11y();
        w.build_a11y_update().expect("active a11y update")
    };
    let consumer = accesskit_consumer::Tree::new(update, true);
    let state = consumer.state();
    assert_eq!(state.root().label().as_deref(), Some("Kytrix A11y Window"));
    let focused = state.focus().expect("focused node");
    assert_eq!(focused.label().as_deref(), Some("Submit Order"));
}

#[test]
fn wgpu_showcase_zero_idle_and_motion_only_gates() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "Showcase WGPU",
            LogicalSize::new(px(640.0), px(400.0)),
            ScaleFactor::ONE,
        )
        .unwrap();
    let animated_card = build_showcase_scene(&mut app, win);
    let first = app.step_window(win, 16.666).unwrap();
    assert!(first.did_render);
    assert!(first.render_stats.draw_calls <= 12);
    assert!(first.render_stats.glyph_quads > 20);
    assert!(first.render_stats.chart_triangles > 0);

    for _ in 0..10 {
        let idle = app.step_window(win, 16.666).unwrap();
        assert!(idle.idle);
        assert!(!idle.did_render);
    }

    let img = app.readback(win).unwrap();
    let tmp_png = std::env::temp_dir().join("kytrix_ui_showcase_test.png");
    img.save_png(&tmp_png).unwrap();
    let _ = std::fs::remove_file(&tmp_png);

    let mut sw_app = HeadlessApp::new(HeadlessBackend::Software);
    if let Ok(sw_win) = sw_app.create_window(
        "Showcase SW",
        LogicalSize::new(px(640.0), px(400.0)),
        ScaleFactor::ONE,
    ) {
        build_showcase_scene(&mut sw_app, sw_win);
        let first_sw = sw_app.step_window(sw_win, 16.666).unwrap();
        assert!(first_sw.did_render);
        assert!(first_sw.render_stats.draw_calls <= 12);
        let sw_img = sw_app.readback(sw_win).unwrap();
        let diff = img.diff(&sw_img, 12).unwrap();
        assert!(
            diff.differing_ratio() < 0.05,
            "WGPU auto vs sw diff ratio too high: {:.4}",
            diff.differing_ratio()
        );
    }

    {
        let w = app.window_mut(win).unwrap();
        w.animate_scalar(
            Some(animated_card),
            PropertyKind::TranslateY,
            0.0,
            24.0,
            TransitionCurve::Spring(SpringConfig::SNAPPY),
            0.0,
        );
    }
    let paint_bind = app.step_window(win, 16.666).unwrap();
    assert!(paint_bind.did_render);
    let motion_only = app.step_window(win, 16.666).unwrap();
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

fn build_showcase_scene(headless: &mut HeadlessApp, win: WindowId) -> NodeId {
    let w = headless.window_mut(win).unwrap();
    w.set_clear_color(Color::hex(0x0B0F17));
    let root = w.root();
    let _ = w.set_layout_style(
        root,
        LayoutStyle::default()
            .column()
            .fill()
            .padding(LogicalEdges::all(px(12.0)))
            .gap(px(10.0), px(10.0)),
    );

    let header = w
        .create_box(
            root,
            LayoutStyle::default()
                .row()
                .height(px(40.0))
                .width_percent(1.0)
                .padding(LogicalEdges::xy(px(12.0), px(8.0))),
            VisualStyle {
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
            },
        )
        .unwrap();

    w.create_text(
        header,
        TextNodeId(1),
        LayoutStyle::default().flex_grow(1.0),
        VisualStyle::default(),
        TextContent::styled(
            "BTC/USDT 64,231.85 +2.41%",
            TextStyle::default()
                .with_size(px(15.0))
                .with_color(Color::hex(0xF8FAFC))
                .with_tabular_nums(true),
        ),
    )
    .unwrap();

    let body = w
        .create_box(
            root,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .width_percent(1.0)
                .gap(px(10.0), px(0.0)),
            VisualStyle::default(),
        )
        .unwrap();

    let chart_box = w
        .create_box(
            body,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .height_percent(1.0)
                .padding(LogicalEdges::all(px(8.0))),
            VisualStyle {
                background: Color::hex(0x111827),
                border: BorderStyle {
                    width: px(1.0),
                    color: Color::hex(0x1F2937),
                },
                corner_radius: CornerRadii::all(px(6.0)),
                ..Default::default()
            },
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
    w.create_chart(
        chart_box,
        ChartNodeId(1),
        LayoutStyle::default().fill(),
        VisualStyle::default(),
        chart,
    )
    .unwrap();

    let book = w
        .create_box(
            body,
            LayoutStyle::default()
                .column()
                .width(px(220.0))
                .height_percent(1.0)
                .padding(LogicalEdges::all(px(8.0)))
                .gap(px(0.0), px(3.0)),
            VisualStyle {
                background: Color::hex(0x111827),
                border: BorderStyle {
                    width: px(1.0),
                    color: Color::hex(0x1F2937),
                },
                corner_radius: CornerRadii::all(px(6.0)),
                ..Default::default()
            },
        )
        .unwrap();

    for row in 0..12 {
        let is_ask = row < 6;
        let rbox = w
            .create_box(
                book,
                LayoutStyle::default()
                    .row()
                    .height(px(20.0))
                    .width_percent(1.0)
                    .padding(LogicalEdges::xy(px(4.0), px(2.0))),
                VisualStyle {
                    background: if is_ask {
                        Color::rgba8(239, 68, 68, 28)
                    } else {
                        Color::rgba8(16, 185, 129, 28)
                    },
                    corner_radius: CornerRadii::all(px(2.0)),
                    ..Default::default()
                },
            )
            .unwrap();
        w.create_text(
            rbox,
            TextNodeId(50 + row * 2),
            LayoutStyle::default().flex_grow(1.0),
            VisualStyle::default(),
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
        )
        .unwrap();
        w.create_text(
            rbox,
            TextNodeId(51 + row * 2),
            LayoutStyle::default().width(px(72.0)),
            VisualStyle::default(),
            TextContent::styled(
                format!("{:.3}", 0.5 + row as f64 * 0.17),
                TextStyle::default()
                    .with_size(px(12.0))
                    .with_color(Color::hex(0xCBD5E1))
                    .with_align(TextAlign::End)
                    .with_tabular_nums(true),
            ),
        )
        .unwrap();
    }

    header
}

#[test]
fn direct_window_event_mutation_capture_release_hover_and_self_removal() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "direct-window-dispatch",
            LogicalSize::new(px(400.0), px(200.0)),
            ScaleFactor::ONE,
        )
        .unwrap();

    let (row, first, sash, second, removable) = {
        let w = app.window_mut(win).unwrap();
        let root = w.root();
        let _ = w.set_layout_style(root, LayoutStyle::default().column().fill());
        let row = w
            .create_box(
                root,
                LayoutStyle::default().row().size(px(300.0), px(60.0)),
                VisualStyle::default(),
            )
            .unwrap();
        let first = w
            .create_box(
                row,
                LayoutStyle::default()
                    .height_percent(1.0)
                    .flex_grow(0.4)
                    .flex_basis(px(0.0))
                    .min_size(px(0.0), px(0.0))
                    .overflow_hidden(),
                VisualStyle::default(),
            )
            .unwrap();
        let sash = w
            .create_box(
                row,
                LayoutStyle::default()
                    .size(px(10.0), px(60.0))
                    .flex_shrink(0.0),
                VisualStyle::default(),
            )
            .unwrap();
        w.set_inherited_patch(
            sash,
            InheritedPatch {
                cursor: InheritValue::Value(Cursor::ResizeEw),
                ..Default::default()
            },
        )
        .unwrap();
        let second = w
            .create_box(
                row,
                LayoutStyle::default()
                    .height_percent(1.0)
                    .flex_grow(0.6)
                    .flex_basis(px(0.0))
                    .min_size(px(0.0), px(0.0))
                    .overflow_hidden(),
                VisualStyle::default(),
            )
            .unwrap();
        let removable = w
            .create_box(
                root,
                LayoutStyle::default().size(px(80.0), px(30.0)),
                VisualStyle::default(),
            )
            .unwrap();
        (row, first, sash, second, removable)
    };

    {
        let w = app.window_mut(win).unwrap();
        w.on_event(sash, EventPhase::Target, move |ev, window| match ev.event {
            RoutedEvent::PointerDown {
                button: PointerButton::Primary,
                ..
            } => {
                window.capture_pointer(sash);
                let mut f_ls = window.layout_style(first).unwrap();
                f_ls.taffy.flex_grow = 0.7;
                let _ = window.set_layout_style(first, f_ls);
                let mut s_ls = window.layout_style(second).unwrap();
                s_ls.taffy.flex_grow = 0.3;
                let _ = window.set_layout_style(second, s_ls);
                window.mark_scene_dirty();
                Propagation::Stop
            }
            _ => Propagation::Continue,
        });
        w.on_event(removable, EventPhase::Target, move |ev, window| {
            if matches!(ev.event, RoutedEvent::Click { .. }) {
                window.remove_node(removable);
                return Propagation::Stop;
            }
            Propagation::Continue
        });
    }

    app.step_window(win, 16.0).unwrap();
    let _ = row;
    let sash_rect = app.window(win).unwrap().node_rect(sash).unwrap();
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
    assert_eq!(app.window(win).unwrap().pointer_capture(), Some(sash));

    app.step_window(win, 16.0).unwrap();
    let new_first_w = app
        .window(win)
        .unwrap()
        .node_rect(first)
        .unwrap()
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
    assert_eq!(app.window(win).unwrap().pointer_capture(), None);
    assert!(!app.window(win).unwrap().is_hovered(sash));

    let rem_rect = app.window(win).unwrap().node_rect(removable).unwrap();
    app.click(
        win,
        rem_rect.origin.x.value() + 20.0,
        rem_rect.origin.y.value() + 10.0,
    );
    assert!(!app.window(win).unwrap().is_alive(removable));
}

#[test]
fn popup_exit_freezes_position_clears_a11y_and_owner_lifecycle() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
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
        let root = w.root();
        let trigger = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(220.0), px(140.0))
                    .size(px(140.0), px(30.0)),
                VisualStyle::default(),
            )
            .unwrap();
        let clicks = Arc::clone(&trigger_clicks);
        w.on_event(trigger, EventPhase::Target, move |ev, _| {
            if matches!(ev.event, RoutedEvent::Click { .. }) {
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
            .create_box(
                root,
                LayoutStyle::default().absolute().size(px(180.0), px(100.0)),
                VisualStyle::default(),
            )
            .unwrap();
        let child = w
            .create_box(
                popup,
                LayoutStyle::default().size(px(180.0), px(28.0)),
                VisualStyle::default(),
            )
            .unwrap();
        w.set_focus_policy(child, FocusPolicy::TabStop);
        w.set_a11y(
            child,
            accesskit::Role::ListBoxOption,
            "Option A",
            Some("A".into()),
        );

        let dc = Arc::clone(&dismiss_count);
        w.open_owned_popup(
            popup,
            trigger,
            PopupKind::Popover,
            Some(PopupPlacement {
                anchor,
                side: PopupSide::Bottom,
                align: PopupAlign::Start,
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

    let open_rect = app.window(win).unwrap().node_rect(popup1).unwrap();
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
        let handle = w.animate_scalar(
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
        assert!(w.is_pointer_transparent(popup1));
        assert!(w.is_pointer_transparent(child1));
        assert_eq!(w.focus_policy(child1), FocusPolicy::None);
        assert_eq!(w.a11y_role(child1), None);
        assert_eq!(w.a11y_label(child1), None);
        assert_eq!(w.a11y_value(child1), None);

        w.mark_layout_dirty(root);
        w.mark_scene_dirty();
    }

    app.step_window(win, 40.0).unwrap();
    {
        let w = app.window(win).unwrap();
        assert!(w.is_alive(popup1));
        let mid_rect = w.node_rect(popup1).unwrap();
        assert!(
            (mid_rect.origin.x.value() - open_rect.origin.x.value()).abs() < 0.5
                && (mid_rect.origin.y.value() - open_rect.origin.y.value()).abs() < 0.5,
            "exiting popup jumped from {:?} to {:?}",
            open_rect.origin,
            mid_rect.origin
        );
    }

    app.step_window(win, 120.0).unwrap();
    assert!(!app.window(win).unwrap().is_alive(popup1));

    let popup2 = {
        let w = app.window_mut(win).unwrap();
        let popup = w
            .create_box(
                root,
                LayoutStyle::default().absolute().size(px(120.0), px(60.0)),
                VisualStyle::default(),
            )
            .unwrap();
        w.open_owned_popup(popup, trigger, PopupKind::Popover, None, None);
        popup
    };
    {
        let w = app.window_mut(win).unwrap();
        w.remove_node(trigger);
        assert!(!w.is_alive(popup2));
        assert!(!w.has_open_popups());
    }
}

fn build_focus_app() -> (HeadlessApp, WindowId, Vec<NodeId>, NodeId, NodeId, NodeId) {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "focus-prop",
            LogicalSize::new(px(400.0), px(300.0)),
            ScaleFactor::ONE,
        )
        .unwrap();
    let (vis_stops, hidden_stop, dis_stop, modal_root) = {
        let w = app.window_mut(win).unwrap();
        let root = w.root();
        let mut mk = |parent, lay: LayoutStyle, fp: FocusPolicy| {
            let n = w.create_box(parent, lay, VisualStyle::default()).unwrap();
            w.set_focus_policy(n, fp);
            n
        };
        let b1 = mk(
            root,
            LayoutStyle::default().size(px(80.0), px(24.0)),
            FocusPolicy::TabStop,
        );
        let b2 = mk(
            root,
            LayoutStyle::default().size(px(80.0), px(24.0)),
            FocusPolicy::TabStop,
        );
        let hidden_p = mk(
            root,
            LayoutStyle::default().display_none(),
            FocusPolicy::None,
        );
        let h_stop = mk(
            hidden_p,
            LayoutStyle::default().size(px(40.0), px(20.0)),
            FocusPolicy::TabStop,
        );
        let d_stop = mk(
            root,
            LayoutStyle::default().size(px(80.0), px(24.0)),
            FocusPolicy::TabStop,
        );
        let modal = mk(
            root,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(120.0), px(40.0))
                .size(px(180.0), px(140.0)),
            FocusPolicy::None,
        );
        let m1 = mk(
            modal,
            LayoutStyle::default().size(px(60.0), px(24.0)),
            FocusPolicy::TabStop,
        );
        let m2 = mk(
            modal,
            LayoutStyle::default().size(px(60.0), px(24.0)),
            FocusPolicy::TabStop,
        );
        w.set_inherited_patch(
            d_stop,
            InheritedPatch {
                enabled: InheritValue::Value(false),
                ..Default::default()
            },
        )
        .unwrap();
        (vec![b1, b2, m1, m2], h_stop, d_stop, modal)
    };
    app.step_window(win, 16.0).unwrap();
    (app, win, vis_stops, hidden_stop, dis_stop, modal_root)
}

#[test]
fn focus_visibility_cycle_trap_and_self_removal_invariants() {
    let (mut app, win, stops, hidden_stop, dis_stop, modal_root) = build_focus_app();
    {
        let w = app.window_mut(win).unwrap();
        assert!(!w.focus_node(hidden_stop, true));
        assert!(!w.focus_node(dis_stop, true));
        assert!(w.focus_node(stops[0], false));
        assert!(!w.focus_visible());
    }
    app.key_tap(win, KeyCode::Tab, Modifiers::empty());
    assert!(app.window(win).unwrap().focus_visible());
    let mut fwd = Vec::new();
    for _ in 0..stops.len() {
        fwd.push(app.window(win).unwrap().focused_node().unwrap());
        app.key_tap(win, KeyCode::Tab, Modifiers::empty());
    }
    assert_eq!(fwd.len(), stops.len());
    for n in &fwd {
        assert_ne!(*n, hidden_stop);
        assert_ne!(*n, dis_stop);
    }
    let mut bwd = Vec::new();
    for _ in 0..stops.len() {
        app.key_tap(win, KeyCode::Tab, Modifiers::SHIFT);
        bwd.push(app.window(win).unwrap().focused_node().unwrap());
    }
    bwd.reverse();
    assert_eq!(fwd, bwd);

    {
        let w = app.window_mut(win).unwrap();
        w.set_focus_trap(Some(modal_root));
        assert!(!w.focus_node(stops[0], true));
        assert!(w.focus_node(stops[2], true));
    }
    for _ in 0..6 {
        app.key_tap(win, KeyCode::Tab, Modifiers::empty());
        let f = app.window(win).unwrap().focused_node().unwrap();
        assert!(app.window(win).unwrap().is_same_or_ancestor(modal_root, f));
    }
    app.window_mut(win).unwrap().remove_node(modal_root);
    assert_eq!(app.window(win).unwrap().active_focus_trap(), None);
    assert_eq!(app.window(win).unwrap().focused_node(), None);

    let clicks = Rc::new(Cell::new(0u32));
    let c1 = Rc::clone(&clicks);
    let target = stops[0];
    app.window_mut(win)
        .unwrap()
        .on_event(target, EventPhase::Target, move |ev, _| {
            if matches!(ev.event, RoutedEvent::Click { .. }) {
                c1.set(c1.get() + 1);
            }
            Propagation::Continue
        });
    let pt = app.window(win).unwrap().node_rect(target).unwrap().center();
    app.inject_input(
        win,
        InputKind::PointerDown {
            position: pt,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(win, InputKind::PointerCancel);
    assert_eq!(clicks.get(), 0);
    assert_eq!(app.window(win).unwrap().interaction().pressed_node, None);
    assert_eq!(app.window(win).unwrap().pointer_capture(), None);

    app.inject_input(
        win,
        InputKind::PointerDown {
            position: pt,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(win, InputKind::WindowFocusChanged { focused: false });
    assert_eq!(clicks.get(), 0);
    assert_eq!(app.window(win).unwrap().interaction().pressed_node, None);

    let panicked_once = Rc::new(Cell::new(false));
    let pflag = Rc::clone(&panicked_once);
    let after_panic = Rc::new(Cell::new(0u32));
    let ap = Rc::clone(&after_panic);
    let b2 = stops[1];
    app.window_mut(win)
        .unwrap()
        .on_event(b2, EventPhase::Target, move |ev, _| {
            if matches!(ev.event, RoutedEvent::PointerDown { .. }) {
                if !pflag.replace(true) {
                    panic!("simulated handler panic");
                }
                ap.set(ap.get() + 1);
            }
            Propagation::Continue
        });
    let pt2 = app.window(win).unwrap().node_rect(b2).unwrap().center();
    let _ = catch_unwind(AssertUnwindSafe(|| {
        app.inject_input(
            win,
            InputKind::PointerDown {
                position: pt2,
                button: PointerButton::Primary,
                modifiers: Modifiers::empty(),
            },
        );
    }));
    app.inject_input(
        win,
        InputKind::PointerDown {
            position: pt2,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    assert_eq!(after_panic.get(), 1);

    let self_rem = stops[0];
    app.window_mut(win)
        .unwrap()
        .on_event(self_rem, EventPhase::Target, move |ev, win| {
            if matches!(ev.event, RoutedEvent::Click { .. }) {
                win.remove_node(self_rem);
            }
            Propagation::Stop
        });
    app.click(win, pt.x.0, pt.y.0);
    assert!(!app.window(win).unwrap().is_alive(self_rem));
    assert!(!app.window(win).unwrap().is_hovered(self_rem));
}

#[test]
fn bounded_model_check_popup_stack_modal_protection_bfs() {
    #[derive(Clone, Copy, PartialEq, Eq, Hash)]
    enum K {
        Pop,
        ModD,
        ModND,
    }
    let to_kind = |k: K| match k {
        K::Pop => PopupKind::Popover,
        K::ModD => PopupKind::Modal { dismissible: true },
        K::ModND => PopupKind::Modal { dismissible: false },
    };

    let mut visited: HashSet<Vec<K>> = HashSet::new();
    let mut queue: VecDeque<Vec<K>> = VecDeque::new();
    visited.insert(Vec::new());
    queue.push_back(Vec::new());

    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "popup-bfs",
            LogicalSize::new(px(400.0), px(300.0)),
            ScaleFactor::ONE,
        )
        .unwrap();

    let mut checked_transitions = 0usize;
    while let Some(seq) = queue.pop_front() {
        for action in 0..7u8 {
            let (bg_scroll, owner_btn, popup_nodes) = {
                let w = app.window_mut(win).unwrap();
                let root = w.root();
                w.clear_children(root);
                let bg = w
                    .create_box(
                        root,
                        LayoutStyle::default().size(px(400.0), px(300.0)),
                        VisualStyle::default(),
                    )
                    .unwrap();
                w.enable_scroll(bg, ScrollAxes::Vertical);
                let owner = w
                    .create_box(
                        bg,
                        LayoutStyle::default()
                            .absolute()
                            .inset_xy(px(10.0), px(10.0))
                            .size(px(40.0), px(20.0)),
                        VisualStyle::default(),
                    )
                    .unwrap();
                let mut pnodes = Vec::new();
                for (i, &k) in seq.iter().enumerate() {
                    let pn = w
                        .create_box(
                            root,
                            LayoutStyle::default()
                                .absolute()
                                .inset_xy(px(80.0 + i as f32 * 70.0), px(80.0))
                                .size(px(50.0), px(50.0)),
                            VisualStyle::default(),
                        )
                        .unwrap();
                    if k == K::Pop {
                        w.open_owned_popup(pn, owner, to_kind(k), None, None);
                    } else {
                        w.open_popup(pn, to_kind(k), None, None);
                    }
                    pnodes.push(pn);
                }
                (bg, owner, pnodes)
            };
            app.step_window(win, 16.0).unwrap();
            {
                let w = app.window_mut(win).unwrap();
                let (_, _, scroll) = w.interaction_tree_scroll_mut();
                if let Some(st) = scroll.get_mut(bg_scroll) {
                    st.content.height = px(1000.0);
                    st.viewport.height = px(300.0);
                }
            }

            let had_non_dismissible = seq.contains(&K::ModND);
            match action {
                0..=2 if seq.len() < 3 => {
                    let k = [K::Pop, K::ModD, K::ModND][action as usize];
                    let w = app.window_mut(win).unwrap();
                    let root = w.root();
                    let pn = w
                        .create_box(root, LayoutStyle::default(), VisualStyle::default())
                        .unwrap();
                    w.open_popup(pn, to_kind(k), None, None);
                }
                3 => {
                    app.click(win, 380.0, 280.0);
                    if had_non_dismissible {
                        assert!(
                            app.window(win)
                                .unwrap()
                                .interaction()
                                .popups
                                .entries()
                                .iter()
                                .any(|e| e.kind == PopupKind::Modal { dismissible: false })
                        );
                    }
                }
                4 => {
                    app.click(win, 20.0, 20.0);
                    if had_non_dismissible {
                        assert!(
                            app.window(win)
                                .unwrap()
                                .interaction()
                                .popups
                                .entries()
                                .iter()
                                .any(|e| e.kind == PopupKind::Modal { dismissible: false })
                        );
                    }
                }
                5 => {
                    app.key_tap(win, KeyCode::Escape, Modifiers::empty());
                    if seq.last() == Some(&K::ModND) {
                        assert_eq!(
                            app.window(win)
                                .unwrap()
                                .interaction()
                                .popups
                                .entries()
                                .len(),
                            seq.len()
                        );
                    }
                }
                _ => {
                    let out = app.inject_input(
                        win,
                        InputKind::Scroll {
                            position: LogicalPoint::new(px(380.0), px(280.0)),
                            delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(40.0))),
                            phase: ScrollPhase::Update,
                            modifiers: Modifiers::empty(),
                        },
                    );
                    if app
                        .window(win)
                        .unwrap()
                        .interaction()
                        .popups
                        .top_modal()
                        .is_some()
                    {
                        assert!(!out.scroll_changed);
                    }
                }
            }
            let _ = (owner_btn, popup_nodes);
            let next_seq: Vec<K> = app
                .window(win)
                .unwrap()
                .interaction()
                .popups
                .entries()
                .iter()
                .map(|e| match e.kind {
                    PopupKind::Popover => K::Pop,
                    PopupKind::Modal { dismissible: true } => K::ModD,
                    PopupKind::Modal { dismissible: false } => K::ModND,
                })
                .collect();
            let ids: HashSet<_> = app
                .window(win)
                .unwrap()
                .interaction()
                .popups
                .entries()
                .iter()
                .map(|e| e.id)
                .collect();
            assert_eq!(ids.len(), next_seq.len());
            checked_transitions += 1;
            if next_seq.len() <= 3 && visited.insert(next_seq.clone()) {
                queue.push_back(next_seq);
            }
        }
    }
    assert!(visited.len() >= 30 && checked_transitions >= 200);
}

#[test]
fn a11y_structural_axioms_dispatcher_and_pacer_invariants() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "a11y-axioms",
            LogicalSize::new(px(320.0), px(240.0)),
            ScaleFactor::ONE,
        )
        .unwrap();
    let (vis_input, hid_child) = {
        let w = app.window_mut(win).unwrap();
        let root = w.root();
        let inp = w
            .create_text(
                root,
                TextNodeId(1),
                LayoutStyle::default().size(px(120.0), px(24.0)),
                VisualStyle::default(),
                TextContent::plain(""),
            )
            .unwrap();
        w.set_a11y(inp, accesskit::Role::TextInput, "", None);
        w.set_focus_policy(inp, FocusPolicy::TabStop);
        let hid = w
            .create_box(root, LayoutStyle::default(), VisualStyle::default())
            .unwrap();
        w.set_a11y_hidden(hid, true);
        let hc = w
            .create_box(hid, LayoutStyle::default(), VisualStyle::default())
            .unwrap();
        w.set_focus_policy(hc, FocusPolicy::TabStop);
        (inp, hc)
    };
    app.step_window(win, 16.0).unwrap();

    let mut proj = A11yProjector::new("test");
    assert!(!proj.is_active());
    proj.activate();
    assert!(proj.is_active());
    proj.deactivate();
    assert!(!proj.is_active());
    {
        let w = app.window_mut(win).unwrap();
        assert!(w.build_a11y_update().is_none());
        w.activate_a11y();
        w.focus_node(hid_child, true);
        let upd = w.build_a11y_update().expect("active update");
        let root_id = upd.tree.expect("initial tree info").root;
        let node_map: HashMap<_, _> = upd.nodes.iter().map(|(id, n)| (*id, n)).collect();
        assert!(node_map.contains_key(&upd.focus));
        assert!(node_map.contains_key(&root_id));
        let mut parents: HashMap<accesskit::NodeId, usize> = HashMap::new();
        for (_, n) in &upd.nodes {
            for &cid in n.children() {
                assert!(node_map.contains_key(&cid));
                *parents.entry(cid).or_default() += 1;
            }
        }
        for (&id, &cnt) in &parents {
            assert_ne!(id, root_id);
            assert_eq!(cnt, 1);
        }
        let inp_node = node_map[&to_a11y_id(vis_input)];
        assert!(inp_node.value().is_some());
        assert!(!node_map.contains_key(&to_a11y_id(hid_child)));
    }

    let disp = Dispatcher::new();
    let woke = Arc::new(AtomicUsize::new(0));
    let ran = Arc::new(AtomicUsize::new(0));
    let r1 = Arc::clone(&ran);
    disp.post(move || {
        r1.fetch_add(1, Ordering::SeqCst);
    });
    let w1 = Arc::clone(&woke);
    disp.attach_waker(Arc::new(move || {
        w1.fetch_add(1, Ordering::SeqCst);
    }));
    assert_eq!(woke.load(Ordering::SeqCst), 1);
    assert_eq!(disp.run_pending(), 1);
    assert_eq!(ran.load(Ordering::SeqCst), 1);

    let mut pacer = FramePacer::new(f64::NAN);
    assert!(pacer.next_deadline_s(f64::NAN, true).is_none());
    assert!(pacer.next_deadline_s(1.0, true).is_some_and(f64::is_finite));
    pacer.record_rendered(f64::NAN, f64::NAN);
    pacer.record_rendered(1.0, 16.0);
    assert!(pacer.next_deadline_s(1.01, false).is_none());
}

proptest! {
    #[test]
    fn prop_popup_placement_never_panics_and_fits_viewport(
        ax in prop_oneof![-500.0f32..1500.0f32, Just(f32::NAN), Just(f32::INFINITY)],
        ay in prop_oneof![-500.0f32..1500.0f32, Just(f32::NAN)],
        aw in -10.0f32..400.0f32,
        ah in -10.0f32..400.0f32,
        pw in prop_oneof![0.0f32..1200.0f32, Just(f32::NAN)],
        ph in prop_oneof![0.0f32..1200.0f32, Just(f32::NAN)],
        vw in 1.0f32..1000.0f32,
        vh in 1.0f32..1000.0f32,
        margin in -10.0f32..100.0f32,
        offset in -20.0f32..40.0f32,
        side_i in 0usize..4usize,
        align_end in any::<bool>(),
    ) {
        let side = [PopupSide::Bottom, PopupSide::Top, PopupSide::Right, PopupSide::Left][side_i];
        let p = PopupPlacement {
            anchor: LogicalRect::new(px(ax), px(ay), px(aw), px(ah)),
            side,
            align: if align_end { PopupAlign::End } else { PopupAlign::Start },
            offset,
            margin,
        };
        let orig = p.compute_origin(
            LogicalSize::new(px(pw), px(ph)),
            LogicalSize::new(px(vw), px(vh)),
        );
        prop_assert!(orig.is_finite());
        let m = if margin.is_finite() && margin > 0.0 { margin } else { 0.0 };
        let pw_c = if pw.is_finite() && pw > 0.0 { pw } else { 0.0 };
        let ph_c = if ph.is_finite() && ph > 0.0 { ph } else { 0.0 };
        if pw_c + 2.0 * m <= vw {
            prop_assert!(orig.x.0 >= m - 1e-4 && orig.x.0 + pw_c <= vw - m + 1e-4);
        }
        if ph_c + 2.0 * m <= vh {
            prop_assert!(orig.y.0 >= m - 1e-4 && orig.y.0 + ph_c <= vh - m + 1e-4);
        }
    }
}

#[test]
fn modifiers_primary_command_platform_check() {
    assert!(!Modifiers::empty().primary_command());
    if cfg!(target_os = "macos") {
        assert!(Modifiers::META.primary_command());
        assert!(!Modifiers::CTRL.primary_command());
    } else {
        assert!(Modifiers::CTRL.primary_command());
        assert!(!Modifiers::META.primary_command());
    }
}

#[test]
fn a11y_incremental_pruning_scroll_chart_disabled_and_defaults() {
    let mut app = App::new();
    let wid = app.create_window(
        "a11y-cov",
        LogicalSize::new(px(400.0), px(300.0)),
        ScaleFactor::ONE,
    );
    let mut tree = DomTree::new(wid);
    let root = tree.root();
    assert_eq!(from_a11y_id(&tree, accesskit::NodeId(0)), None);
    assert_eq!(from_a11y_id(&tree, to_a11y_id(root)), Some(root));

    let mut proj = A11yProjector::default();
    assert!(!proj.is_active());
    assert_eq!(proj.last_update_node_count(), 0);
    proj.activate();

    let texts = TextStore::default();
    let mut scroll = ScrollStore::new();
    let focus = FocusManager::default();

    let chart = tree
        .create_node(
            root,
            NodeKind::Chart(ChartNodeId(1)),
            LayoutStyle::default_rc(),
            VisualStyle::default_arc(),
        )
        .unwrap();
    let disabled = tree
        .create_node(
            root,
            NodeKind::Box,
            LayoutStyle::default_rc(),
            VisualStyle::default_arc(),
        )
        .unwrap();
    tree.set_inherited_patch(
        disabled,
        InheritedPatch {
            enabled: InheritValue::Value(false),
            ..Default::default()
        },
    )
    .unwrap();
    resolve_dirty_subtrees(&mut tree);

    let sc = tree
        .create_node(
            root,
            NodeKind::Box,
            LayoutStyle::default_rc(),
            VisualStyle::default_arc(),
        )
        .unwrap();
    scroll.set_scroll(sc, ScrollAxes::Both);
    {
        let st = scroll.get_mut(sc).unwrap();
        st.viewport = LogicalSize::new(px(200.0), px(100.0));
        st.content = LogicalSize::new(px(500.0), px(500.0));
        st.offset = LogicalPoint::new(px(12.0), px(24.0));
    }
    let sc_child = tree
        .create_node(
            sc,
            NodeKind::Box,
            LayoutStyle::default_rc(),
            VisualStyle::default_arc(),
        )
        .unwrap();
    tree.set_geometry(
        sc_child,
        LayoutGeometry {
            world_rect: LogicalRect::new(px(30.0), px(40.0), px(50.0), px(20.0)),
            ..Default::default()
        },
    );

    let p = tree
        .create_node(
            root,
            NodeKind::Box,
            LayoutStyle::default_rc(),
            VisualStyle::default_arc(),
        )
        .unwrap();
    let c1 = tree
        .create_node(
            p,
            NodeKind::Box,
            LayoutStyle::default_rc(),
            VisualStyle::default_arc(),
        )
        .unwrap();
    let gc1 = tree
        .create_node(
            c1,
            NodeKind::Box,
            LayoutStyle::default_rc(),
            VisualStyle::default_arc(),
        )
        .unwrap();
    let c2 = tree
        .create_node(
            p,
            NodeKind::Box,
            LayoutStyle::default_rc(),
            VisualStyle::default_arc(),
        )
        .unwrap();
    let hp = tree
        .create_node(
            root,
            NodeKind::Box,
            LayoutStyle::default_rc(),
            VisualStyle::default_arc(),
        )
        .unwrap();
    tree.rare_mut(hp).unwrap().a11y_hidden = true;
    let hc = tree
        .create_node(
            hp,
            NodeKind::Box,
            LayoutStyle::default_rc(),
            VisualStyle::default_arc(),
        )
        .unwrap();
    let h1 = tree
        .create_node(
            root,
            NodeKind::Box,
            LayoutStyle::default_rc(),
            VisualStyle::default_arc(),
        )
        .unwrap();
    tree.rare_mut(h1).unwrap().a11y_hidden = true;
    let to_die = tree
        .create_node(
            root,
            NodeKind::Box,
            LayoutStyle::default_rc(),
            VisualStyle::default_arc(),
        )
        .unwrap();
    let parent2 = tree
        .create_node(
            root,
            NodeKind::Box,
            LayoutStyle::default_rc(),
            VisualStyle::default_arc(),
        )
        .unwrap();
    let child2 = tree
        .create_node(
            parent2,
            NodeKind::Box,
            LayoutStyle::default_rc(),
            VisualStyle::default_arc(),
        )
        .unwrap();

    let first = proj
        .build_update(&mut tree, &texts, &scroll, &focus)
        .expect("initial update");
    assert_eq!(proj.last_update_node_count(), first.nodes.len());
    let first_map: HashMap<_, _> = first.nodes.iter().map(|(id, n)| (*id, n)).collect();
    assert_eq!(
        first_map[&to_a11y_id(chart)].role(),
        accesskit::Role::Canvas
    );
    assert!(first_map[&to_a11y_id(disabled)].is_disabled());
    assert!(first_map.contains_key(&to_a11y_id(gc1)));

    tree.mark_dirty(to_die, DirtyFlags::A11Y);
    tree.remove_subtree(to_die).unwrap();
    tree.rare_mut(c1).unwrap().a11y_hidden = true;
    tree.mark_dirty(c1, DirtyFlags::A11Y);
    tree.rare_mut(c2).unwrap().a11y_hidden = true;
    tree.mark_dirty(c2, DirtyFlags::A11Y);
    tree.mark_dirty(h1, DirtyFlags::A11Y);
    tree.mark_dirty(sc_child, DirtyFlags::A11Y);

    let inc1 = proj
        .build_update(&mut tree, &texts, &scroll, &focus)
        .expect("incremental update 1");
    let map1: HashMap<_, _> = inc1.nodes.iter().map(|(id, n)| (*id, n)).collect();
    let sc_bounds = map1[&to_a11y_id(sc_child)].bounds().unwrap();
    assert!((sc_bounds.x0 - 18.0).abs() < 1e-3);
    assert!((sc_bounds.y0 - 16.0).abs() < 1e-3);

    tree.rare_mut(c1).unwrap().a11y_hidden = false;
    tree.mark_dirty(c1, DirtyFlags::A11Y);
    tree.rare_mut(c2).unwrap().a11y_hidden = false;
    tree.mark_dirty(c2, DirtyFlags::A11Y);
    tree.mark_dirty(p, DirtyFlags::A11Y);
    tree.rare_mut(hp).unwrap().a11y_hidden = false;
    tree.mark_dirty(hc, DirtyFlags::A11Y);
    tree.mark_dirty(hp, DirtyFlags::A11Y);

    let inc2 = proj
        .build_update(&mut tree, &texts, &scroll, &focus)
        .expect("incremental update 2");
    assert!(
        proj.build_update(&mut tree, &texts, &scroll, &focus)
            .is_none()
    );
    let map2: HashMap<_, _> = inc2.nodes.iter().map(|(id, n)| (*id, n)).collect();
    assert!(map2.contains_key(&to_a11y_id(c1)));
    assert!(map2.contains_key(&to_a11y_id(hc)));

    tree.mark_dirty(child2, DirtyFlags::A11Y);
    tree.rare_mut(parent2).unwrap().a11y_hidden = true;
    tree.mark_dirty(parent2, DirtyFlags::A11Y);
    let inc3 = proj
        .build_update(&mut tree, &texts, &scroll, &focus)
        .expect("incremental update 3");
    assert!(inc3.nodes.iter().all(|(id, _)| *id != to_a11y_id(parent2)));
}

#[test]
fn interaction_complete_routing_focus_popups_scroll_and_lca() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "interaction-cov",
            LogicalSize::new(px(400.0), px(300.0)),
            ScaleFactor::ONE,
        )
        .unwrap();

    app.step_window(win, 16.0).unwrap();
    let no_stop_out = app.key_tap(win, KeyCode::Tab, Modifiers::empty());
    assert!(!no_stop_out.focus_changed);

    let (t1, t2, owner, modal, modal_child, ed_node, parent_box, victim_parent, victim_child) = {
        let w = app.window_mut(win).unwrap();
        let root = w.root();
        let _ = w.set_layout_style(root, LayoutStyle::default().column().fill());

        let t1 = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(10.0), px(10.0))
                    .size(px(60.0), px(24.0)),
                VisualStyle::default(),
            )
            .unwrap();
        w.set_focus_policy(t1, FocusPolicy::TabStop);

        let t2 = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(80.0), px(10.0))
                    .size(px(60.0), px(24.0)),
                VisualStyle::default(),
            )
            .unwrap();
        w.set_focus_policy(t2, FocusPolicy::TabStop);

        let owner = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(150.0), px(10.0))
                    .size(px(60.0), px(24.0)),
                VisualStyle::default(),
            )
            .unwrap();

        let modal = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(220.0), px(10.0))
                    .size(px(120.0), px(80.0)),
                VisualStyle::default(),
            )
            .unwrap();
        let modal_child = w
            .create_box(
                modal,
                LayoutStyle::default().size(px(80.0), px(24.0)),
                VisualStyle::default(),
            )
            .unwrap();
        w.set_focus_policy(modal_child, FocusPolicy::TabStop);

        let ed_node = w
            .create_text(
                root,
                TextNodeId(1),
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(10.0), px(50.0))
                    .size(px(120.0), px(24.0)),
                VisualStyle::default(),
                TextContent::plain("abc"),
            )
            .unwrap();
        w.set_focus_policy(ed_node, FocusPolicy::TabStop);
        w.insert_editor(ed_node, TextEditor::new());
        w.set_editor_text(ed_node, "abc");

        let scroll_box = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(10.0), px(100.0))
                    .size(px(120.0), px(80.0))
                    .overflow_scroll(),
                VisualStyle::default(),
            )
            .unwrap();
        w.enable_scroll(scroll_box, ScrollAxes::Vertical);
        let _ = w
            .create_box(
                scroll_box,
                LayoutStyle::default()
                    .size(px(100.0), px(300.0))
                    .flex_shrink(0.0),
                VisualStyle::default(),
            )
            .unwrap();

        let parent_box = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(150.0), px(100.0))
                    .size(px(120.0), px(80.0)),
                VisualStyle::default(),
            )
            .unwrap();
        let _ = w
            .create_box(
                parent_box,
                LayoutStyle::default().size(px(50.0), px(30.0)),
                VisualStyle::default(),
            )
            .unwrap();

        let victim_parent = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(280.0), px(100.0))
                    .size(px(80.0), px(80.0)),
                VisualStyle::default(),
            )
            .unwrap();
        let victim_child = w
            .create_box(
                victim_parent,
                LayoutStyle::default().size(px(40.0), px(40.0)),
                VisualStyle::default(),
            )
            .unwrap();

        (
            t1,
            t2,
            owner,
            modal,
            modal_child,
            ed_node,
            parent_box,
            victim_parent,
            victim_child,
        )
    };
    app.step_window(win, 16.0).unwrap();

    let shift_out = app.key_tap(win, KeyCode::Tab, Modifiers::SHIFT);
    assert_eq!(shift_out.target, Some(ed_node));

    {
        let w = app.window_mut(win).unwrap();
        let mut ie = InteractionEngine::default();
        ie.set_clock(f64::NAN);
        ie.capture_pointer(t1);
        ie.release_pointer(t2);
        assert_eq!(ie.pointer_capture(), Some(t1));
        ie.release_pointer(t1);
        assert_eq!(ie.pointer_capture(), None);

        ie.on_editor_change(t1, |s| assert_eq!(s, "ok"));
        ie.emit_editor_change(t1, "ok");
        ie.emit_editor_change(t2, "none");
        ie.on_editor_change(ed_node, |_| panic!("editor change panic"));
        let res = catch_unwind(AssertUnwindSafe(|| {
            ie.emit_editor_change(ed_node, "hi");
        }));
        assert!(res.is_err());

        w.focus_node(ed_node, true);
    }
    app.inject_input(win, InputKind::WindowFocusChanged { focused: false });
    {
        let w = app.window_mut(win).unwrap();
        w.focus_node(t1, true);
        w.blur_focus();
    }
    app.inject_input(win, InputKind::WindowFocusChanged { focused: false });

    let enter_out = app.inject_input(
        win,
        InputKind::PointerEnter {
            position: LogicalPoint::new(px(20.0), px(20.0)),
            modifiers: Modifiers::empty(),
        },
    );
    assert!(enter_out.hovered_changed);
    let leave_out = app.inject_input(win, InputKind::PointerLeave);
    assert!(leave_out.hovered_changed);

    let line_scroll = app.inject_input(
        win,
        InputKind::Scroll {
            position: LogicalPoint::new(px(40.0), px(120.0)),
            delta: ScrollDelta::Lines { x: 0.0, y: 1.0 },
            phase: ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        },
    );
    assert!(line_scroll.scroll_changed);

    let nd_id = {
        let w = app.window_mut(win).unwrap();
        w.focus_node(t1, true);
        w.open_owned_popup(
            modal,
            owner,
            PopupKind::Modal { dismissible: false },
            None,
            None,
        )
    };
    app.click(win, 165.0, 20.0);
    app.click(win, -50.0, -50.0);
    let k_out = app.key_tap(win, KeyCode::KeyA, Modifiers::empty());
    assert_eq!(k_out.target, Some(modal));
    {
        let w = app.window_mut(win).unwrap();
        w.focus_node(modal_child, true);
    }
    let k_in = app.key_tap(win, KeyCode::KeyA, Modifiers::empty());
    assert_eq!(k_in.target, Some(modal_child));
    app.click(win, 240.0, 60.0);
    app.window_mut(win).unwrap().close_popup(nd_id);

    let re_added = Arc::new(AtomicUsize::new(0));
    {
        let w = app.window_mut(win).unwrap();
        let ra = Arc::clone(&re_added);
        w.on_event(t1, EventPhase::Target, move |ev, window| {
            if matches!(ev.event, RoutedEvent::PointerDown { .. }) {
                let ra2 = Arc::clone(&ra);
                window.on_event(t1, EventPhase::Target, move |_, _| {
                    ra2.fetch_add(1, Ordering::SeqCst);
                    Propagation::Continue
                });
            }
            Propagation::Continue
        });
    }
    app.inject_input(
        win,
        InputKind::PointerDown {
            position: LogicalPoint::new(px(20.0), px(20.0)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        win,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(20.0), px(20.0)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    assert!(re_added.load(Ordering::SeqCst) >= 1);

    app.inject_input(
        win,
        InputKind::PointerDown {
            position: LogicalPoint::new(px(160.0), px(110.0)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    let lca_up = app.inject_input(
        win,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(230.0), px(150.0)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    assert_eq!(lca_up.target, Some(parent_box));

    app.inject_input(
        win,
        InputKind::PointerDown {
            position: LogicalPoint::new(px(160.0), px(110.0)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    let lca_disjoint = app.inject_input(
        win,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(100.0), px(20.0)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    assert_eq!(lca_disjoint.target, Some(t2));

    let (stale, removable_up) = {
        let w = app.window_mut(win).unwrap();
        let root = w.root();
        let pressed_victim = w
            .create_box(root, LayoutStyle::default(), VisualStyle::default())
            .unwrap();
        w.interaction_mut().capture_pointer(pressed_victim);
        w.interaction_mut().pressed_node = Some(pressed_victim);
        w.remove_node(pressed_victim);
        assert_eq!(w.interaction().pointer_capture(), None);
        assert_eq!(w.interaction().pressed_node, None);

        let stale = w
            .create_box(root, LayoutStyle::default(), VisualStyle::default())
            .unwrap();
        w.remove_node(stale);
        let rup = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(300.0), px(200.0))
                    .size(px(50.0), px(30.0)),
                VisualStyle::default(),
            )
            .unwrap();
        w.on_event(rup, EventPhase::Target, move |ev, window| {
            if matches!(ev.event, RoutedEvent::PointerUp { .. }) {
                window.remove_node(rup);
            }
            Propagation::Continue
        });
        (stale, rup)
    };
    app.step_window(win, 16.0).unwrap();

    {
        let w = app.window_mut(win).unwrap();
        w.interaction_mut().capture_pointer(t2);
    }
    app.inject_input(
        win,
        InputKind::PointerDown {
            position: LogicalPoint::new(px(20.0), px(20.0)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    {
        let w = app.window_mut(win).unwrap();
        w.interaction_mut().capture_pointer(stale);
    }
    app.inject_input(
        win,
        InputKind::PointerDown {
            position: LogicalPoint::new(px(20.0), px(20.0)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        win,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(320.0), px(210.0)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    assert!(!app.window(win).unwrap().is_alive(removable_up));

    {
        let w = app.window_mut(win).unwrap();
        w.interaction_mut().pressed_node = Some(stale);
    }
    app.inject_input(
        win,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(20.0), px(20.0)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );

    {
        let w = app.window_mut(win).unwrap();
        emit_focus_diff(w, Some(stale), Some(stale));
        assert!(!dispatch_path(w, stale, RoutedEvent::PointerLeave));
        w.on_event(victim_parent, EventPhase::Capture, move |_, window| {
            window.remove_node(victim_child);
            Propagation::Continue
        });
        assert!(!dispatch_path(w, victim_child, RoutedEvent::PointerLeave));
    }

    let mut rt_app = App::new();
    let wid = rt_app.create_window(
        "reveal-scroll",
        LogicalSize::new(px(200.0), px(100.0)),
        ScaleFactor::ONE,
    );
    let mut tree = DomTree::new(wid);
    let root = tree.root();
    let mut scroll = ScrollStore::new();
    let dead = tree
        .create_node(
            root,
            NodeKind::Box,
            LayoutStyle::default_rc(),
            VisualStyle::default_arc(),
        )
        .unwrap();
    tree.remove_subtree(dead).unwrap();
    assert!(!reveal_node(&tree, &mut scroll, dead));

    let sc = tree
        .create_node(
            root,
            NodeKind::Box,
            LayoutStyle::default_rc(),
            VisualStyle::default_arc(),
        )
        .unwrap();
    tree.set_geometry(
        sc,
        LayoutGeometry {
            world_rect: LogicalRect::new(px(0.0), px(0.0), px(200.0), px(100.0)),
            ..Default::default()
        },
    );
    scroll.set_scroll(sc, ScrollAxes::Vertical);
    {
        let st = scroll.get_mut(sc).unwrap();
        st.viewport = LogicalSize::new(px(200.0), px(100.0));
        st.content = LogicalSize::new(px(200.0), px(500.0));
    }
    let c_bot = tree
        .create_node(
            sc,
            NodeKind::Box,
            LayoutStyle::default_rc(),
            VisualStyle::default_arc(),
        )
        .unwrap();
    tree.set_geometry(
        c_bot,
        LayoutGeometry {
            world_rect: LogicalRect::new(px(0.0), px(300.0), px(100.0), px(30.0)),
            ..Default::default()
        },
    );
    let c_mid = tree
        .create_node(
            sc,
            NodeKind::Box,
            LayoutStyle::default_rc(),
            VisualStyle::default_arc(),
        )
        .unwrap();
    tree.set_geometry(
        c_mid,
        LayoutGeometry {
            world_rect: LogicalRect::new(px(0.0), px(250.0), px(100.0), px(30.0)),
            ..Default::default()
        },
    );
    let c_top = tree
        .create_node(
            sc,
            NodeKind::Box,
            LayoutStyle::default_rc(),
            VisualStyle::default_arc(),
        )
        .unwrap();
    tree.set_geometry(
        c_top,
        LayoutGeometry {
            world_rect: LogicalRect::new(px(0.0), px(10.0), px(100.0), px(30.0)),
            ..Default::default()
        },
    );
    assert!(reveal_node(&tree, &mut scroll, c_bot));
    assert!(!reveal_node(&tree, &mut scroll, c_mid));
    assert!(reveal_node(&tree, &mut scroll, c_top));

    assert!(!route_scroll(
        &tree,
        &mut scroll,
        Some(sc),
        f32::NAN,
        f32::INFINITY
    ));
    scroll.get_mut(sc).unwrap().offset.y = px(0.0);
    assert!(!route_scroll(&tree, &mut scroll, Some(sc), 0.0, -20.0));
    assert!(route_scroll(&tree, &mut scroll, Some(sc), 0.0, 9999.0));
}

#[test]
fn a11y_incremental_nested_subtrees_reparent_and_hide_consumer_invariants() {
    struct NoopChangeHandler;
    impl accesskit_consumer::TreeChangeHandler for NoopChangeHandler {
        fn node_added(&mut self, _: &accesskit_consumer::NodeRef<'_>) {}
        fn node_updated(
            &mut self,
            _: &accesskit_consumer::NodeRef<'_>,
            _: &accesskit_consumer::NodeRef<'_>,
        ) {
        }
        fn focus_moved(
            &mut self,
            _: Option<&accesskit_consumer::NodeRef<'_>>,
            _: Option<&accesskit_consumer::NodeRef<'_>>,
        ) {
        }
        fn node_removed(&mut self, _: &accesskit_consumer::NodeRef<'_>) {}
    }

    let has = |c: &accesskit_consumer::Tree, n: NodeId| {
        c.state()
            .node_by_tree_local_id(to_a11y_id(n), accesskit::TreeId::ROOT)
            .is_some()
    };

    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "a11y-incremental",
            LogicalSize::new(px(400.0), px(300.0)),
            ScaleFactor::ONE,
        )
        .unwrap();

    let (slot_a, slot_b) = {
        let w = headless.window_mut(win).unwrap();
        let root = w.root();
        let a = w
            .create_box(root, LayoutStyle::default(), VisualStyle::default())
            .unwrap();
        let b = w
            .create_box(root, LayoutStyle::default(), VisualStyle::default())
            .unwrap();
        w.activate_a11y();
        (a, b)
    };
    headless.step_window(win, 16.0).unwrap();
    let init = headless
        .window_mut(win)
        .unwrap()
        .build_a11y_update()
        .expect("initial update");
    let mut consumer = accesskit_consumer::Tree::new(init, true);
    let mut handler = NoopChangeHandler;

    let (outer, mid, leaf) = {
        let w = headless.window_mut(win).unwrap();
        let o = w
            .create_box(slot_a, LayoutStyle::default(), VisualStyle::default())
            .unwrap();
        let m = w
            .create_box(o, LayoutStyle::default(), VisualStyle::default())
            .unwrap();
        let l = w
            .create_text(
                m,
                TextNodeId(10),
                LayoutStyle::default(),
                VisualStyle::default(),
                TextContent::plain("leaf-1"),
            )
            .unwrap();
        (o, m, l)
    };
    headless.step_window(win, 16.0).unwrap();
    let u1 = headless
        .window_mut(win)
        .unwrap()
        .build_a11y_update()
        .expect("nested mount update");
    consumer.update_and_process_changes(u1, &mut handler);
    assert!(has(&consumer, leaf));

    {
        let w = headless.window_mut(win).unwrap();
        w.set_a11y_label(leaf, "leaf-1-renamed");
    }
    let u_single = headless
        .window_mut(win)
        .unwrap()
        .build_a11y_update()
        .expect("single node update");
    assert_eq!(headless.window(win).unwrap().last_a11y_update_nodes(), 1);
    consumer.update_and_process_changes(u_single, &mut handler);

    {
        let w = headless.window_mut(win).unwrap();
        w.set_a11y_hidden(outer, true);
        w.set_a11y_label(leaf, "hidden-edit");
    }
    let u_hide = headless
        .window_mut(win)
        .unwrap()
        .build_a11y_update()
        .expect("hide subtree update");
    consumer.update_and_process_changes(u_hide, &mut handler);
    assert!(!has(&consumer, outer));
    assert!(!has(&consumer, leaf));

    {
        let w = headless.window_mut(win).unwrap();
        w.set_a11y_label(mid, "still-hidden");
    }
    assert!(
        headless
            .window_mut(win)
            .unwrap()
            .build_a11y_update()
            .is_none()
    );

    {
        let w = headless.window_mut(win).unwrap();
        w.set_a11y_hidden(outer, false);
    }
    let u_unhide = headless
        .window_mut(win)
        .unwrap()
        .build_a11y_update()
        .expect("unhide subtree update");
    consumer.update_and_process_changes(u_unhide, &mut handler);
    assert!(has(&consumer, leaf));

    let (wrapper, saved) = {
        let w = headless.window_mut(win).unwrap();
        let wr = w
            .create_box(slot_b, LayoutStyle::default(), VisualStyle::default())
            .unwrap();
        w.reparent(leaf, wr).unwrap();
        w.remove_node(outer);
        (wr, leaf)
    };
    headless.step_window(win, 16.0).unwrap();
    let u_reparent = headless
        .window_mut(win)
        .unwrap()
        .build_a11y_update()
        .expect("reparent + delete old ancestor update");
    consumer.update_and_process_changes(u_reparent, &mut handler);
    assert!(!has(&consumer, outer));
    assert!(has(&consumer, wrapper));
    assert!(has(&consumer, saved));

    let rebuilt_leaf = {
        let w = headless.window_mut(win).unwrap();
        w.clear_children(slot_b);
        let n1 = w
            .create_box(slot_b, LayoutStyle::default(), VisualStyle::default())
            .unwrap();
        let n2 = w
            .create_box(n1, LayoutStyle::default(), VisualStyle::default())
            .unwrap();
        w.create_text(
            n2,
            TextNodeId(11),
            LayoutStyle::default(),
            VisualStyle::default(),
            TextContent::plain("rebuilt"),
        )
        .unwrap()
    };
    headless.step_window(win, 16.0).unwrap();
    let u_rebuild = headless
        .window_mut(win)
        .unwrap()
        .build_a11y_update()
        .expect("clear + rebuild update");
    consumer.update_and_process_changes(u_rebuild, &mut handler);
    assert!(has(&consumer, rebuilt_leaf));
}

#[test]
fn popup_placement_align_start_and_end_with_clamp_and_flip() {
    let vp = LogicalSize::new(px(800.0), px(600.0));
    let popup = LogicalSize::new(px(180.0), px(120.0));

    let left_anchor = LogicalRect::new(px(24.0), px(30.0), px(22.0), px(22.0));
    let start_origin = PopupPlacement {
        anchor: left_anchor,
        side: PopupSide::Bottom,
        align: PopupAlign::Start,
        offset: 4.0,
        margin: 6.0,
    }
    .compute_origin(popup, vp);
    assert!((start_origin.x.0 - 24.0).abs() < 1e-3);
    assert!((start_origin.y.0 - 56.0).abs() < 1e-3);

    let mid_right_anchor = LogicalRect::new(px(360.0), px(30.0), px(22.0), px(22.0));
    let end_origin = PopupPlacement {
        anchor: mid_right_anchor,
        side: PopupSide::Bottom,
        align: PopupAlign::End,
        offset: 4.0,
        margin: 6.0,
    }
    .compute_origin(popup, vp);
    assert!((end_origin.x.0 - (360.0 + 22.0 - 180.0)).abs() < 1e-3);
    assert!((end_origin.y.0 - 56.0).abs() < 1e-3);

    let clamped_left = PopupPlacement {
        anchor: LogicalRect::new(px(20.0), px(30.0), px(22.0), px(22.0)),
        side: PopupSide::Bottom,
        align: PopupAlign::End,
        offset: 4.0,
        margin: 6.0,
    }
    .compute_origin(popup, vp);
    assert!((clamped_left.x.0 - 6.0).abs() < 1e-3);

    let bottom_flipped = PopupPlacement {
        anchor: LogicalRect::new(px(360.0), px(550.0), px(22.0), px(22.0)),
        side: PopupSide::Bottom,
        align: PopupAlign::End,
        offset: 4.0,
        margin: 6.0,
    }
    .compute_origin(popup, vp);
    assert!((bottom_flipped.x.0 - (360.0 + 22.0 - 180.0)).abs() < 1e-3);
    assert!((bottom_flipped.y.0 - (550.0 - 120.0 - 4.0)).abs() < 1e-3);
}

#[test]
fn scroll_pages_shift_horizontal_and_horizontal_fallback_routing() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "scroll-routing",
            LogicalSize::new(px(500.0), px(500.0)),
            ScaleFactor::ONE,
        )
        .expect("win");

    let custom_deltas = Rc::new(std::cell::RefCell::new(Vec::<(f32, f32)>::new()));
    let (v_box, h_only, nested_v, nested_h, custom_box) = {
        let w = app.window_mut(win).unwrap();
        let root = w.root();

        let v_box = w
            .create_box(
                root,
                LayoutStyle::default()
                    .column()
                    .absolute()
                    .inset_xy(px(0.0), px(0.0))
                    .size(px(100.0), px(100.0))
                    .overflow_scroll(),
                VisualStyle::default(),
            )
            .unwrap();
        w.enable_scroll(v_box, ScrollAxes::Vertical);
        let _ = w
            .create_box(
                v_box,
                LayoutStyle::default()
                    .size(px(100.0), px(600.0))
                    .flex_shrink(0.0),
                VisualStyle::default(),
            )
            .unwrap();

        let h_only = w
            .create_box(
                root,
                LayoutStyle::default()
                    .row()
                    .absolute()
                    .inset_xy(px(120.0), px(0.0))
                    .size(px(150.0), px(40.0))
                    .overflow_scroll(),
                VisualStyle::default(),
            )
            .unwrap();
        w.enable_scroll(h_only, ScrollAxes::Horizontal);
        let _ = w
            .create_box(
                h_only,
                LayoutStyle::default()
                    .size(px(800.0), px(40.0))
                    .flex_shrink(0.0),
                VisualStyle::default(),
            )
            .unwrap();

        let nested_v = w
            .create_box(
                root,
                LayoutStyle::default()
                    .column()
                    .absolute()
                    .inset_xy(px(0.0), px(140.0))
                    .size(px(200.0), px(120.0))
                    .overflow_scroll(),
                VisualStyle::default(),
            )
            .unwrap();
        w.enable_scroll(nested_v, ScrollAxes::Vertical);
        let _ = w
            .create_box(
                nested_v,
                LayoutStyle::default()
                    .size(px(200.0), px(80.0))
                    .flex_shrink(0.0),
                VisualStyle::default(),
            )
            .unwrap();
        let nested_h = w
            .create_box(
                nested_v,
                LayoutStyle::default()
                    .row()
                    .size(px(200.0), px(120.0))
                    .flex_shrink(0.0)
                    .overflow_scroll(),
                VisualStyle::default(),
            )
            .unwrap();
        w.enable_scroll(nested_h, ScrollAxes::Horizontal);
        let _ = w
            .create_box(
                nested_h,
                LayoutStyle::default()
                    .size(px(600.0), px(120.0))
                    .flex_shrink(0.0),
                VisualStyle::default(),
            )
            .unwrap();

        let custom_box = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(240.0), px(140.0))
                    .size(px(120.0), px(120.0)),
                VisualStyle::default(),
            )
            .unwrap();
        let rec = Rc::clone(&custom_deltas);
        w.on_event(custom_box, EventPhase::Target, move |ev, _| {
            if let RoutedEvent::Scroll {
                delta_x, delta_y, ..
            } = ev.event
            {
                rec.borrow_mut().push((delta_x, delta_y));
                return Propagation::Stop;
            }
            Propagation::Continue
        });

        (v_box, h_only, nested_v, nested_h, custom_box)
    };
    app.step_window(win, 16.0).expect("layout");

    let page_down = app.inject_input(
        win,
        InputKind::Scroll {
            position: LogicalPoint::new(px(50.0), px(50.0)),
            delta: ScrollDelta::Pages { x: 0.0, y: 1.0 },
            phase: ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        },
    );
    assert!(page_down.scroll_changed);
    assert!((app.window(win).unwrap().scroll_offset(v_box).y.0 - 80.0).abs() < 0.5);

    let page_up = app.inject_input(
        win,
        InputKind::Scroll {
            position: LogicalPoint::new(px(50.0), px(50.0)),
            delta: ScrollDelta::Pages { x: 0.0, y: -0.5 },
            phase: ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        },
    );
    assert!(page_up.scroll_changed);
    assert!((app.window(win).unwrap().scroll_offset(v_box).y.0 - 40.0).abs() < 0.5);

    let custom_page = app.inject_input(
        win,
        InputKind::Scroll {
            position: LogicalPoint::new(px(300.0), px(200.0)),
            delta: ScrollDelta::Pages { x: 0.0, y: 1.0 },
            phase: ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        },
    );
    assert!(custom_page.handled);
    assert_eq!(custom_page.target, Some(custom_box));
    let recorded = custom_deltas.borrow();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].0, 0.0);
    assert!((recorded[0].1 - 400.0).abs() < 0.5);
    drop(recorded);

    let plain_h_right = app.inject_input(
        win,
        InputKind::Scroll {
            position: LogicalPoint::new(px(160.0), px(20.0)),
            delta: ScrollDelta::Lines { x: 0.0, y: 2.0 },
            phase: ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        },
    );
    assert!(plain_h_right.scroll_changed);
    assert!((app.window(win).unwrap().scroll_offset(h_only).x.0 - 80.0).abs() < 0.5);

    let plain_h_left = app.inject_input(
        win,
        InputKind::Scroll {
            position: LogicalPoint::new(px(160.0), px(20.0)),
            delta: ScrollDelta::Lines { x: 0.0, y: -1.0 },
            phase: ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        },
    );
    assert!(plain_h_left.scroll_changed);
    assert!((app.window(win).unwrap().scroll_offset(h_only).x.0 - 40.0).abs() < 0.5);

    let shift_page_h = app.inject_input(
        win,
        InputKind::Scroll {
            position: LogicalPoint::new(px(160.0), px(20.0)),
            delta: ScrollDelta::Pages { x: 0.0, y: 1.0 },
            phase: ScrollPhase::Update,
            modifiers: Modifiers::SHIFT,
        },
    );
    assert!(shift_page_h.scroll_changed);
    assert!((app.window(win).unwrap().scroll_offset(h_only).x.0 - 160.0).abs() < 0.5);

    let already_horiz_shift = app.inject_input(
        win,
        InputKind::Scroll {
            position: LogicalPoint::new(px(160.0), px(20.0)),
            delta: ScrollDelta::Pixels(LogicalPoint::new(px(30.0), px(0.0))),
            phase: ScrollPhase::Update,
            modifiers: Modifiers::SHIFT,
        },
    );
    assert!(already_horiz_shift.scroll_changed);
    assert!((app.window(win).unwrap().scroll_offset(h_only).x.0 - 190.0).abs() < 0.5);

    let nested_plain = app.inject_input(
        win,
        InputKind::Scroll {
            position: LogicalPoint::new(px(50.0), px(240.0)),
            delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(500.0))),
            phase: ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        },
    );
    assert!(nested_plain.scroll_changed);
    assert!((app.window(win).unwrap().scroll_offset(nested_v).y.0 - 80.0).abs() < 0.5);
    assert_eq!(app.window(win).unwrap().scroll_offset(nested_h).x.0, 0.0);
    app.step_window(win, 16.0).expect("resync hitboxes");

    let nested_plain_at_bottom = app.inject_input(
        win,
        InputKind::Scroll {
            position: LogicalPoint::new(px(50.0), px(240.0)),
            delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(500.0))),
            phase: ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        },
    );
    assert!(!nested_plain_at_bottom.scroll_changed);
    assert_eq!(app.window(win).unwrap().scroll_offset(nested_h).x.0, 0.0);

    let nested_shift = app.inject_input(
        win,
        InputKind::Scroll {
            position: LogicalPoint::new(px(50.0), px(240.0)),
            delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(90.0))),
            phase: ScrollPhase::Update,
            modifiers: Modifiers::SHIFT,
        },
    );
    assert!(nested_shift.scroll_changed);
    assert!((app.window(win).unwrap().scroll_offset(nested_h).x.0 - 90.0).abs() < 0.5);

    let zero_scroll = app.inject_input(
        win,
        InputKind::Scroll {
            position: LogicalPoint::new(px(50.0), px(50.0)),
            delta: ScrollDelta::Pixels(LogicalPoint::ZERO),
            phase: ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        },
    );
    assert!(!zero_scroll.handled);
    assert!(zero_scroll.target.is_some());

    let shift_lines_y = app.inject_input(
        win,
        InputKind::Scroll {
            position: LogicalPoint::new(px(160.0), px(20.0)),
            delta: ScrollDelta::Lines { x: 0.0, y: 1.0 },
            phase: ScrollPhase::Update,
            modifiers: Modifiers::SHIFT,
        },
    );
    assert!(shift_lines_y.scroll_changed);
    let _shift_lines_xy = app.inject_input(
        win,
        InputKind::Scroll {
            position: LogicalPoint::new(px(160.0), px(20.0)),
            delta: ScrollDelta::Lines { x: 1.0, y: 1.0 },
            phase: ScrollPhase::Update,
            modifiers: Modifiers::SHIFT,
        },
    );

    let (both_box, outer_h, inner_h) = {
        let w = app.window_mut(win).unwrap();
        let root = w.root();
        let both_box = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(240.0), px(10.0))
                    .size(px(100.0), px(100.0))
                    .overflow_scroll(),
                VisualStyle::default(),
            )
            .unwrap();
        w.enable_scroll(both_box, ScrollAxes::Both);
        let _ = w
            .create_box(
                both_box,
                LayoutStyle::default()
                    .size(px(400.0), px(400.0))
                    .flex_shrink(0.0),
                VisualStyle::default(),
            )
            .unwrap();

        let outer_h = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(10.0), px(300.0))
                    .size(px(120.0), px(60.0))
                    .overflow_scroll(),
                VisualStyle::default(),
            )
            .unwrap();
        w.enable_scroll(outer_h, ScrollAxes::Horizontal);
        let mid = w
            .create_box(
                outer_h,
                LayoutStyle::default()
                    .size(px(400.0), px(60.0))
                    .flex_shrink(0.0),
                VisualStyle::default(),
            )
            .unwrap();
        let inner_h = w
            .create_box(
                mid,
                LayoutStyle::default()
                    .size(px(100.0), px(60.0))
                    .flex_shrink(0.0)
                    .overflow_scroll(),
                VisualStyle::default(),
            )
            .unwrap();
        w.enable_scroll(inner_h, ScrollAxes::Horizontal);
        let _ = w
            .create_box(
                inner_h,
                LayoutStyle::default()
                    .size(px(150.0), px(60.0))
                    .flex_shrink(0.0),
                VisualStyle::default(),
            )
            .unwrap();
        (both_box, outer_h, inner_h)
    };
    app.step_window(win, 16.0).unwrap();

    let both_page = app.inject_input(
        win,
        InputKind::Scroll {
            position: LogicalPoint::new(px(280.0), px(50.0)),
            delta: ScrollDelta::Pages { x: 0.5, y: 0.5 },
            phase: ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        },
    );
    assert!(both_page.scroll_changed);
    let _ = both_box;

    let _ = app
        .window_mut(win)
        .unwrap()
        .set_scroll_offset(inner_h, LogicalPoint::new(px(50.0), px(0.0)));
    let chained_h = app.inject_input(
        win,
        InputKind::Scroll {
            position: LogicalPoint::new(px(50.0), px(330.0)),
            delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(120.0))),
            phase: ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        },
    );
    assert!(chained_h.scroll_changed);
    assert!(app.window(win).unwrap().scroll_offset(outer_h).x.0 > 0.0);
    let _ = app.inject_input(
        win,
        InputKind::Scroll {
            position: LogicalPoint::new(px(50.0), px(330.0)),
            delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(999.0))),
            phase: ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        },
    );
}
