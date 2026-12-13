use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use accesskit::{Action, ActionData, ActionRequest, NodeId as A11yNodeId, Role, Toggled, TreeId};
use accesskit_consumer::{NodeRef, Tree as A11yTree, TreeChangeHandler};
use bytes::Bytes;
use smol_str::SmolStr;
use ui::{
    animation::{Easing, PropertyKind, RepeatMode, TransitionCurve},
    chart::ChartContent,
    color::Color,
    controls::{
        button::{Button, ButtonTone},
        feedback::ProgressBar,
        input::TextInput,
        navigation::ScrollArea,
        overlay::Dialog,
        select::{Select, SelectOption},
        tabs::{TabBar, TabItem, TabStyle},
        toggle::{CheckState, Checkbox, Switch},
    },
    event::{ImeClause, ImeClauseKind, InputKind, Modifiers, PointerButton},
    headless::{HeadlessApp, HeadlessBackend, RegionStats},
    kit::{
        context::UiContext,
        icon::IconName,
        surface::{CanvasRoot, GlassPanel, StatusBeacon, VectorGlyph},
    },
    math::{LogicalEdges, LogicalPoint, LogicalSize, ScaleFactor, px},
    resources::{DecodedImage, ImageContent, ResourceId},
    style::{
        FocusRingStyle, InheritValue, InheritedPatch, LayoutStyle, NodeStateStyle, VisualStyle,
    },
    theme::{TextRole, Theme},
    tree::{ChartNodeId, FocusPolicy, ImageNodeId, NodeId, ScrollAxes},
};

struct NoopA11yHandler;

impl TreeChangeHandler for NoopA11yHandler {
    fn node_added(&mut self, _node: &NodeRef) {}
    fn node_updated(&mut self, _old_node: &NodeRef, _new_node: &NodeRef) {}
    fn focus_moved(&mut self, _old_node: Option<&NodeRef>, _new_node: Option<&NodeRef>) {}
    fn node_removed(&mut self, _node: &NodeRef) {}
}

fn a11y_id(node: NodeId) -> A11yNodeId {
    A11yNodeId(node.to_bits() + 1)
}

#[test]
fn headless_rendering_roi_dpi_and_primitives() {
    for scale in [1.0f32, 1.25, 2.0] {
        let mut h = HeadlessApp::new(HeadlessBackend::WgpuAuto);
        let win = h
            .create_window(
                "render-roi",
                LogicalSize::new(px(320.0), px(200.0)),
                ScaleFactor::new(scale),
            )
            .expect("create wgpu window");

        let (card, beacon) = {
            let w = h.window_mut(win).expect("win");
            let mut ctx = UiContext::new(w, Theme::dark());
            let root = CanvasRoot::mount(
                &mut ctx,
                LayoutStyle::default()
                    .column()
                    .padding(LogicalEdges::all(px(16.0)))
                    .gap(px(8.0), px(8.0)),
            );
            let card = GlassPanel::new()
                .layout(
                    LayoutStyle::default()
                        .row()
                        .size(px(240.0), px(80.0))
                        .padding(LogicalEdges::all(px(12.0)))
                        .align_center()
                        .gap(px(10.0), px(0.0)),
                )
                .mount(&mut ctx, root);
            let beacon = StatusBeacon::new(Color::hex(0x10B981))
                .diameter(px(14.0))
                .radius(5.0)
                .glow_scale(0.8)
                .mount(&mut ctx, card);
            VectorGlyph::new(px(14.0), px(14.0), px(1.8), Color::hex(0x38BDF8))
                .stroke(
                    vec![
                        LogicalPoint::new(px(2.0), px(2.0)),
                        LogicalPoint::new(px(12.0), px(12.0)),
                    ],
                    false,
                )
                .mount(&mut ctx, card);
            ctx.mount_text(
                card,
                "BTC 98,500.00",
                TextRole::Heading,
                ctx.theme.palette.text_primary,
                LayoutStyle::default(),
            );
            ui::kit::icon::Icon::new(IconName::Restore)
                .size(px(14.0))
                .color(ctx.theme.palette.text_primary)
                .mount(&mut ctx, card);
            (card, beacon)
        };

        let outcome = h.step_window(win, 16.0).expect("step");
        assert!(outcome.did_layout);
        assert!(outcome.did_paint);
        assert!(outcome.did_render);
        assert!(outcome.render_stats.draw_calls > 0);

        let scene = h.inspect_scene(win).expect("scene");
        assert!(scene.quad_count > 0);
        assert!(scene.chart_count >= 2);
        assert!(scene.backdrop_blur_count >= 1);
        assert_eq!(
            scene.viewport_px,
            [
                (320.0 * scale).round() as u32,
                (200.0 * scale).round() as u32
            ]
        );

        let img = h.readback(win).expect("readback");
        let bg = img.pixel_at(0, 0);
        let card_dev = h
            .window(win)
            .expect("w")
            .snapped_device_rect(card)
            .expect("card rect");
        let stats = img.region_stats(
            card_dev[0] as u32,
            card_dev[1] as u32,
            card_dev[2] as u32,
            card_dev[3] as u32,
            bg,
            2,
        );
        assert!(stats.pixel_count > 0);
        assert!(stats.non_bg_ratio() > 0.5);
        assert!(stats.max_luma > stats.min_luma);

        let beacon_dev = h
            .window(win)
            .expect("w")
            .snapped_device_rect(beacon)
            .expect("beacon rect");
        let bstats = img.region_stats(
            beacon_dev[0] as u32,
            beacon_dev[1] as u32,
            beacon_dev[2] as u32,
            beacon_dev[3] as u32,
            bg,
            2,
        );
        assert!(bstats.mean_rgba[1] > bstats.mean_rgba[0]);
    }
    let empty_img = ui::headless::RgbaImage {
        width: 0,
        height: 0,
        pixels: Vec::new(),
    };
    let zero_diff = empty_img.diff(&empty_img, 0).expect("empty diff");
    assert_eq!(zero_diff.differing_ratio(), 0.0);
    assert_eq!(zero_diff.mean_abs_diff, 0.0);
    let one_px = ui::headless::RgbaImage {
        width: 1,
        height: 1,
        pixels: vec![0; 4],
    };
    assert!(empty_img.diff(&one_px, 0).is_err());
}

#[test]
fn headless_animation_virtual_clock_and_motion_only_fast_path() {
    let mut h = HeadlessApp::new(HeadlessBackend::WgpuAuto);
    let win = h
        .create_window(
            "anim-clock",
            LogicalSize::new(px(400.0), px(240.0)),
            ScaleFactor::ONE,
        )
        .expect("win");

    let target = {
        let w = h.window_mut(win).expect("w");
        let root = w.root();
        let node = w
            .create_box(
                root,
                LayoutStyle::default().size(px(120.0), px(40.0)),
                VisualStyle::default().with_background(Color::hex(0x3B82F6)),
            )
            .expect("node");
        w.animate_scalar(
            Some(node),
            PropertyKind::TranslateX,
            0.0,
            100.0,
            TransitionCurve::Timed {
                duration_s: 0.4,
                easing: Easing::Linear,
                repeat: RepeatMode::Once,
            },
            0.0,
        );
        w.animate_scalar(
            Some(node),
            PropertyKind::Opacity,
            0.2,
            1.0,
            TransitionCurve::Timed {
                duration_s: 0.4,
                easing: Easing::Linear,
                repeat: RepeatMode::Once,
            },
            0.0,
        );
        node
    };

    let f0 = h.step_window(win, 0.0).expect("f0");
    assert!(f0.did_paint);
    let rebuilds_after_paint = h.batch_rebuilds(win);

    let f1 = h.step_window(win, 100.0).expect("f1");
    assert!(!f1.idle);
    assert!(f1.motion_only_update);
    assert!(!f1.did_layout);
    assert!(!f1.did_paint);
    assert_eq!(h.batch_rebuilds(win), rebuilds_after_paint);
    let m1 = h.sample_motion(win, target).expect("motion 100ms");
    assert!((m1.translate.x - 25.0).abs() < 2.0);
    assert!((m1.opacity.expect("op") - 0.4).abs() < 0.05);

    let f2 = h.advance_to(win, 0.25, 25.0).expect("advance to 0.25s");
    assert!(f2.motion_only_update);
    assert_eq!(h.batch_rebuilds(win), rebuilds_after_paint);
    assert!((h.clock_s() - 0.25).abs() < 1e-6);
    let m2 = h.sample_motion(win, target).expect("motion 250ms");
    assert!((m2.translate.x - 62.5).abs() < 2.0);

    let settled = h.step_until_idle(win, 16.0, 60).expect("settle");
    assert!(settled.last().is_some_and(|o| o.idle));
    let m3 = h.sample_motion(win, target).expect("motion settled");
    assert!((m3.translate.x - 100.0).abs() < 0.5);
    assert!((m3.opacity.expect("op") - 1.0).abs() < 0.02);

    let w = h.window_mut(win).expect("w");
    w.set_reduce_motion(true);
    let h_rm = w.animate_scalar(
        Some(target),
        PropertyKind::TranslateY,
        0.0,
        50.0,
        TransitionCurve::Timed {
            duration_s: 0.5,
            easing: Easing::EaseOut,
            repeat: RepeatMode::Once,
        },
        0.0,
    );
    assert!(w.is_animation_finished(h_rm));
}

#[test]
fn headless_ime_composition_clauses_caret_and_commit_flow() {
    let mut h = HeadlessApp::new(HeadlessBackend::WgpuAuto);
    let win = h
        .create_window(
            "ime-flow",
            LogicalSize::new(px(480.0), px(200.0)),
            ScaleFactor::new(1.5),
        )
        .expect("win");

    let changes: Rc<RefCell<Vec<SmolStr>>> = Rc::new(RefCell::new(Vec::new()));
    let c_clone = Rc::clone(&changes);
    let (_container, text_node) = {
        let w = h.window_mut(win).expect("w");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(20.0))),
        );
        TextInput::new("")
            .placeholder("Search symbol")
            .a11y_label("symbol search")
            .mount_with(
                &mut ctx,
                root,
                move |s| c_clone.borrow_mut().push(s),
                |_| {},
            )
    };

    let _ = h.step_window(win, 16.0).expect("init");
    assert!(h.ime_snapshot(win).is_none());

    assert!(h.window_mut(win).expect("w").focus_node(text_node, false));
    let _ = h.step_window(win, 16.0).expect("focused");
    let snap0 = h.ime_snapshot(win).expect("ime snapshot when focused");
    assert!(!snap0.has_preedit);
    assert!(snap0.editor.caret_rect.size.height.value() > 0.0);

    let img_empty = h.readback(win).expect("img empty");

    h.ime_enable(win);
    h.type_text(win, "BTC ");
    let _ = h.step_window(win, 16.0).expect("typed");
    assert_eq!(
        h.window(win).expect("w").editor_text(text_node).as_deref(),
        Some("BTC ")
    );

    let clauses = vec![
        ImeClause {
            range: 0..3,
            kind: ImeClauseKind::Converted,
        },
        ImeClause {
            range: 3..6,
            kind: ImeClauseKind::Target,
        },
        ImeClause {
            range: 6..9,
            kind: ImeClauseKind::Raw,
        },
    ];
    h.ime_preedit(win, "比特币", Some(3..6), clauses.into(), None);
    let _ = h.step_window(win, 16.0).expect("preedit");
    let snap_pre = h.ime_snapshot(win).expect("preedit snapshot");
    assert!(snap_pre.has_preedit);
    assert_eq!(snap_pre.preedit_text.as_deref(), Some("比特币"));
    assert!(snap_pre.editor.caret_rect.origin.x.value() > snap0.editor.caret_rect.origin.x.value());

    let img_pre = h.readback(win).expect("img preedit");
    let diff = img_empty.diff(&img_pre, 2).expect("diff");
    assert!(diff.differing_pixels > 0);

    h.ime_commit(win, "比特币", None);
    let _ = h.step_window(win, 16.0).expect("commit");
    let snap_post = h.ime_snapshot(win).expect("post commit");
    assert!(!snap_post.has_preedit);
    assert_eq!(
        h.window(win).expect("w").editor_text(text_node).as_deref(),
        Some("BTC 比特币")
    );

    h.ime_delete_surrounding(win, 3, 0);
    let _ = h.step_window(win, 16.0).expect("delete surrounding");
    assert_eq!(
        h.window(win).expect("w").editor_text(text_node).as_deref(),
        Some("BTC 比特")
    );

    h.ime_preedit(win, "abc", Some(3..3), Vec::new().into(), None);
    h.ime_cancel(win);
    let _ = h.step_window(win, 16.0).expect("cancel");
    assert!(!h.ime_snapshot(win).expect("after cancel").has_preedit);
    assert_eq!(
        h.window(win).expect("w").editor_text(text_node).as_deref(),
        Some("BTC 比特")
    );

    h.ime_disable(win);
    assert!(!changes.borrow().is_empty());
}

#[test]
fn headless_bidirectional_a11y_incremental_and_actions() {
    let mut h = HeadlessApp::new(HeadlessBackend::WgpuAuto);
    let win = h
        .create_window(
            "a11y-bidir",
            LogicalSize::new(px(640.0), px(480.0)),
            ScaleFactor::ONE,
        )
        .expect("win");

    let clicks = Rc::new(Cell::new(0usize));
    let clicks_cb = Rc::clone(&clicks);
    let (
        btn_node,
        input_node,
        mut cb_handle,
        mut sw_handle,
        mut prog_handle,
        mut tab_handle,
        select_trigger,
        scroll_vp,
    ) = {
        let w = h.window_mut(win).expect("w");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(12.0)))
                .gap(px(8.0), px(8.0)),
        );
        let btn_node =
            Button::new("Execute")
                .tone(ButtonTone::Buy)
                .mount_with(&mut ctx, root, move || {
                    clicks_cb.set(clicks_cb.get() + 1);
                });
        let (_, input_node) = TextInput::new("init")
            .a11y_label("order qty")
            .mount(&mut ctx, root);
        let cb_handle =
            Checkbox::new("Post Only", CheckState::Unchecked).mount_with(&mut ctx, root, || {});
        let sw_handle = Switch::new(false)
            .label("Reduce Only")
            .mount_with(&mut ctx, root, || {});
        let prog_handle = ProgressBar::new(0.25).mount(&mut ctx, root);
        let tab_handle = TabBar::new(
            vec![TabItem::new("t0", "Spot"), TabItem::new("t1", "Perp")],
            0,
        )
        .style(TabStyle::Underline)
        .mount(&mut ctx, root);
        let select_trigger = Select::new(
            vec![
                SelectOption::new("cross", "Cross"),
                SelectOption::new("iso", "Isolated"),
            ],
            Some(0),
        )
        .mount(&mut ctx, root);
        let (_, scroll_vp) = ScrollArea::new()
            .layout(LayoutStyle::default().width(px(240.0)).height(px(80.0)))
            .axes(ScrollAxes::Vertical)
            .mount(&mut ctx, root);
        for i in 0..12 {
            ctx.mount_text(
                scroll_vp,
                format!("Scroll Row {i}"),
                TextRole::Body,
                ctx.theme.palette.text_primary,
                LayoutStyle::default().height(px(24.0)),
            );
        }
        (
            btn_node,
            input_node,
            cb_handle,
            sw_handle,
            prog_handle,
            tab_handle,
            select_trigger,
            scroll_vp,
        )
    };

    let _ = h.step_window(win, 16.0).expect("init");
    assert!(h.take_a11y_update(win).is_none());

    h.activate_a11y(win);
    let initial = h.take_a11y_update(win).expect("initial full a11y tree");
    let full_count = initial.nodes.len();
    assert!(full_count >= 15);
    let mut tree = A11yTree::new(initial, true);

    {
        let state = tree.state();
        let cb = state
            .node_by_tree_local_id(a11y_id(cb_handle.root()), TreeId::ROOT)
            .expect("cb");
        assert_eq!(cb.data().role(), Role::CheckBox);
        assert_eq!(cb.data().toggled(), Some(Toggled::False));
        let sw = state
            .node_by_tree_local_id(a11y_id(sw_handle.root()), TreeId::ROOT)
            .expect("sw");
        assert_eq!(sw.data().role(), Role::Switch);
        assert_eq!(sw.data().toggled(), Some(Toggled::False));
        let prog = state
            .node_by_tree_local_id(a11y_id(prog_handle.root()), TreeId::ROOT)
            .expect("prog");
        assert_eq!(prog.data().role(), Role::ProgressIndicator);
        assert_eq!(prog.data().numeric_value(), Some(25.0));
        let tab0 = state
            .node_by_tree_local_id(a11y_id(tab_handle.tabs()[0]), TreeId::ROOT)
            .expect("t0");
        assert_eq!(tab0.data().is_selected(), Some(true));
        let sel = state
            .node_by_tree_local_id(a11y_id(select_trigger), TreeId::ROOT)
            .expect("sel");
        assert_eq!(sel.data().is_expanded(), Some(false));
    }

    assert!(h.take_a11y_update(win).is_none());

    let theme = Theme::dark();
    {
        let w = h.window_mut(win).expect("w");
        cb_handle.set_state(w, CheckState::Checked, &theme);
        sw_handle.set_checked(w, true, &theme);
        prog_handle.set_value(w, 0.75);
        tab_handle.set_active(w, 1, &theme);
    }
    let inc = h.take_a11y_update(win).expect("incremental a11y update");
    assert!(inc.nodes.len() < full_count);
    tree.update_and_process_changes(inc, &mut NoopA11yHandler);
    {
        let state = tree.state();
        assert_eq!(
            state
                .node_by_tree_local_id(a11y_id(cb_handle.root()), TreeId::ROOT)
                .expect("cb")
                .data()
                .toggled(),
            Some(Toggled::True)
        );
        assert_eq!(
            state
                .node_by_tree_local_id(a11y_id(sw_handle.root()), TreeId::ROOT)
                .expect("sw")
                .data()
                .toggled(),
            Some(Toggled::True)
        );
        assert_eq!(
            state
                .node_by_tree_local_id(a11y_id(prog_handle.root()), TreeId::ROOT)
                .expect("prog")
                .data()
                .numeric_value(),
            Some(75.0)
        );
        assert_eq!(
            state
                .node_by_tree_local_id(a11y_id(tab_handle.tabs()[1]), TreeId::ROOT)
                .expect("t1")
                .data()
                .is_selected(),
            Some(true)
        );
    }

    assert!(h.dispatch_a11y_action(
        win,
        ActionRequest {
            action: Action::Click,
            target_tree: accesskit::TreeId::ROOT,
            target_node: a11y_id(btn_node),
            data: None,
        }
    ));
    assert_eq!(clicks.get(), 1);

    assert!(h.dispatch_a11y_action(
        win,
        ActionRequest {
            action: Action::SetValue,
            target_tree: accesskit::TreeId::ROOT,
            target_node: a11y_id(input_node),
            data: Some(ActionData::Value("42.5".into())),
        }
    ));
    assert_eq!(
        h.window(win).expect("w").editor_text(input_node).as_deref(),
        Some("42.5")
    );

    assert!(h.dispatch_a11y_action(
        win,
        ActionRequest {
            action: Action::ScrollDown,
            target_tree: accesskit::TreeId::ROOT,
            target_node: a11y_id(scroll_vp),
            data: None,
        }
    ));
    assert!(h.window(win).expect("w").scroll_offset(scroll_vp).y.value() > 0.0);

    let (scrim, modal, pid) = {
        let w = h.window_mut(win).expect("w");
        let root = w.root();
        let mut ctx = UiContext::new(w, Theme::dark());
        let (scrim, body, pid) =
            Dialog::new("Modal Gate").mount_with(&mut ctx, root, || {}, || {}, None);
        let modal = ctx.window.parent(body).expect("modal");
        (scrim, modal, pid)
    };
    let _ = h.step_window(win, 16.0).expect("modal step");
    assert!(!h.dispatch_a11y_action(
        win,
        ActionRequest {
            action: Action::Click,
            target_tree: accesskit::TreeId::ROOT,
            target_node: a11y_id(btn_node),
            data: None,
        }
    ));
    assert_eq!(clicks.get(), 1);
    Dialog::dismiss(
        h.window_mut(win).expect("w"),
        scrim,
        Some(modal),
        pid,
        &theme,
    );

    let (fr_box, ed_for_drag) = {
        let w = h.window_mut(win).expect("w");
        let root = w.root();
        let chart_node = w
            .create_chart(
                root,
                ChartNodeId(77),
                LayoutStyle::default().size(px(20.0), px(20.0)),
                VisualStyle::default(),
                ChartContent::new(),
            )
            .expect("chart");
        let disabled_node = w
            .create_box(
                root,
                LayoutStyle::default().size(px(20.0), px(20.0)),
                VisualStyle::default(),
            )
            .expect("dis");
        let _ = w.set_inherited_patch(
            disabled_node,
            InheritedPatch {
                enabled: InheritValue::Value(false),
                ..Default::default()
            },
        );
        let zero_img = std::sync::Arc::new(DecodedImage::from_linear_premul_srgba8(0, 0, Bytes::new()));
        let _ = w.create_image(
            root,
            ImageNodeId(78),
            LayoutStyle::default().size(px(16.0), px(16.0)),
            VisualStyle::default(),
            ImageContent::new(ResourceId(78), std::sync::Arc::clone(&zero_img)),
        );
        let _ = w.create_image(
            root,
            ImageNodeId(79),
            LayoutStyle::default().width(px(16.0)),
            VisualStyle::default(),
            ImageContent::new(ResourceId(79), std::sync::Arc::clone(&zero_img)),
        );
        let _ = w.create_image(
            root,
            ImageNodeId(80),
            LayoutStyle::default().height(px(16.0)),
            VisualStyle::default(),
            ImageContent::new(ResourceId(80), zero_img),
        );
        let fr_box = w
            .create_box(
                root,
                LayoutStyle::default().size(px(24.0), px(24.0)),
                VisualStyle::default().with_focus_ring(FocusRingStyle {
                    width: px(2.0),
                    offset: px(2.0),
                    color: Color::WHITE,
                }),
            )
            .expect("fr_box");
        w.set_focus_policy(fr_box, FocusPolicy::TabStop);
        w.focus_node(fr_box, false);
        assert!(w.focused_editor_ime_snapshot().is_none());

        let dead = w
            .create_box(root, LayoutStyle::default(), VisualStyle::default())
            .expect("dead");
        w.remove_node(dead);
        assert!(w.set_layout_style(dead, LayoutStyle::default()).is_err());
        assert!(w.set_visual_style(dead, VisualStyle::default()).is_err());
        w.set_pointer_transparent(dead, true);
        w.set_a11y(dead, Role::GenericContainer, "x", None);
        w.set_a11y_label(dead, "x");
        w.set_a11y_value(dead, None);
        w.set_a11y_toggled(dead, None);
        w.set_a11y_expanded(dead, None);
        w.set_a11y_selected(dead, None);
        w.set_a11y_modal(dead, false);
        w.set_a11y_numeric(dead, None);
        w.set_state_style(dead, NodeStateStyle::default());
        assert!(!w.set_editor_text_undoable(input_node, "42.5", false));
        let pre_layout_ed = w
            .create_box(root, LayoutStyle::default(), VisualStyle::default())
            .expect("pre");
        w.focus_editor_at(pre_layout_ed, LogicalPoint::ZERO, false, 1);
        let _ = chart_node;
        (fr_box, input_node)
    };
    let _ = h.step_window(win, 16.0).expect("a11y chart step");
    h.window_mut(win).expect("w").mark_paint_dirty(fr_box);
    let _ = h.step_window(win, 16.0).expect("fr dirty step");
    let _ = h.take_a11y_update(win);
    let ed_pt = h
        .window(win)
        .expect("w")
        .node_rect(ed_for_drag)
        .expect("ed rect")
        .center();
    h.window_mut(win).expect("w").focus_node(ed_for_drag, false);
    h.inject_input(
        win,
        InputKind::PointerDown {
            position: ed_pt,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    h.inject_input(
        win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(ed_pt.x.value() + 12.0), ed_pt.y),
            modifiers: Modifiers::empty(),
        },
    );
    h.inject_input(
        win,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(ed_pt.x.value() + 12.0), ed_pt.y),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    let img = h.readback(win).expect("rb");
    let empty_roi = img.region_stats(9999, 9999, 0, 0, [0; 4], 0);
    assert_eq!(empty_roi.non_bg_ratio(), 0.0);
    assert_eq!(RegionStats::default().non_bg_ratio(), 0.0);

    h.deactivate_a11y(win);
    assert!(h.take_a11y_update(win).is_none());
    assert!(h.close_window(win));
    assert!(h.ime_snapshot(win).is_none());
    h.activate_a11y(win);
    h.deactivate_a11y(win);
    assert!(h.take_a11y_update(win).is_none());
    assert!(h.sample_motion(win, fr_box).is_none());
    assert!(h.inspect_scene(win).is_none());
    assert!(h.step_until_idle(win, 16.0, 2).is_err());

    let drag_win = h
        .create_window(
            "editor-drag",
            LogicalSize::new(px(240.0), px(120.0)),
            ScaleFactor::ONE,
        )
        .expect("drag win");
    let (drag_ed, detach_ed, detach_txt) = {
        let w = h.window_mut(drag_win).expect("dw");
        let root = w.root();
        let mut ctx = UiContext::new(w, Theme::dark());
        let (_, drag_ed) = TextInput::new("alpha beta gamma")
            .width(px(180.0))
            .mount(&mut ctx, root);
        let detach_ed = ctx
            .window
            .create_box(
                root,
                LayoutStyle::default().size(px(120.0), px(24.0)),
                VisualStyle::default(),
            )
            .expect("de");
        let detach_txt = ctx
            .window
            .create_text(
                detach_ed,
                ui::tree::TextNodeId(901),
                LayoutStyle::default(),
                VisualStyle::default(),
                ui::text::shaper::TextContent::plain("detach"),
            )
            .expect("dt");
        let mut te = ui::text::edit::TextEditor::with_text("detach");
        te.target_text_node = Some(detach_txt);
        ctx.window.insert_editor(detach_ed, te);
        (drag_ed, detach_ed, detach_txt)
    };
    let _ = h.step_window(drag_win, 16.0).expect("drag step");
    {
        let w = h.window_mut(drag_win).expect("dw");
        w.remove_node(detach_txt);
        w.focus_editor_at(detach_ed, LogicalPoint::ZERO, false, 1);
        w.release_pointer(detach_ed);
    }
    let d_rect = h
        .window(drag_win)
        .expect("dw")
        .node_rect(drag_ed)
        .expect("dr");
    let d_pt = LogicalPoint::new(
        px(d_rect.origin.x.value() + 6.0),
        px(d_rect.origin.y.value() + d_rect.size.height.value() * 0.5),
    );
    let hit = h.window(drag_win).expect("dw").hit_test(d_pt);
    assert_eq!(hit, Some(drag_ed), "d_rect={d_rect:?} d_pt={d_pt:?}");
    h.window_mut(drag_win)
        .expect("dw")
        .focus_node(drag_ed, false);
    h.inject_input(
        drag_win,
        InputKind::PointerDown {
            position: d_pt,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    let move_out = h.inject_input(
        drag_win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(d_pt.x.value() + 48.0), d_pt.y),
            modifiers: Modifiers::empty(),
        },
    );
    assert!(move_out.target.is_some());
    assert!(
        !h.window(drag_win)
            .expect("dw")
            .editor(drag_ed)
            .expect("ed")
            .selection
            .is_collapsed()
    );
    h.inject_input(
        drag_win,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(d_pt.x.value() + 48.0), d_pt.y),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    let _ = h.close_window(drag_win);
}
