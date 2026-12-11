use std::sync::Arc;

use accesskit::{Action, ActionData, ActionRequest, NodeId as A11yNodeId, Role, Toggled, TreeId};
use bytes::Bytes;

use crate::{
    animation::{Easing, MotionTable, PropertyKind, RepeatMode, TransitionCurve},
    app::{App, FramePacer, clamp_damage, measure_leaf},
    chart::ChartContent,
    color::Color,
    error::RenderError,
    event::{InputKind, Modifiers, PointerButton},
    headless::{
        HeadlessApp, HeadlessBackend, ImageDiffMetrics, RegionStats, RenderStats, RgbaImage,
    },
    interaction::{PopupKind, PopupPlacement, PopupSide},
    math::{LogicalPoint, LogicalRect, LogicalSize, ScaleFactor, Vec2, px},
    render::types::RendererBackend,
    resources::{DecodedImage, ImageContent, ResourceId},
    scene::DisplayList,
    style::{
        AmbientSpotlight, CanvasBackdrop, FocusRingStyle, InheritValue, InheritedPatch,
        LayoutStyle, NodeStateStyle, ProgressiveFrost, StateStyleTarget, VisualStyle,
    },
    text::{
        atlas::GlyphAtlas,
        edit::TextEditor,
        shaper::{TextContent, TextShaper},
    },
    tree::{ChartNodeId, FocusPolicy, ImageNodeId, NodeId, ScrollAxes, TextNodeId},
};

fn a11y_req(node: NodeId, action: Action, data: Option<ActionData>) -> ActionRequest {
    ActionRequest {
        action,
        target_tree: TreeId::ROOT,
        target_node: A11yNodeId(node.to_bits() + 1),
        data,
    }
}

#[test]
fn headless_utilities_closed_window_and_error_paths_covered() {
    assert_eq!(
        ImageDiffMetrics {
            max_channel_diff: 0,
            mean_abs_diff: 0.0,
            differing_pixels: 0,
            total_pixels: 0,
        }
        .differing_ratio(),
        0.0
    );
    assert_eq!(RegionStats::default().non_bg_ratio(), 0.0);

    let img = RgbaImage {
        width: 2,
        height: 2,
        pixels: vec![255; 16],
    };
    assert_eq!(img.pixel_at(9, 9), [0; 4]);
    assert_eq!(
        img.region_stats(5, 5, 2, 2, [0; 4], 0),
        RegionStats::default()
    );
    assert_eq!(
        img.region_stats(0, 0, 0, 2, [0; 4], 0),
        RegionStats::default()
    );

    let no_parent_path = "kytrix_headless_cov_noparent.png";
    img.save_png(no_parent_path).expect("save no parent");
    let _ = std::fs::remove_file(no_parent_path);

    let bad_img = RgbaImage {
        width: 4,
        height: 4,
        pixels: vec![1, 2, 3],
    };
    assert!(
        bad_img
            .save_png(std::env::temp_dir().join("bad.png"))
            .is_err()
    );
    assert!(img.save_png(std::env::temp_dir()).is_err());

    let other = RgbaImage {
        width: 3,
        height: 2,
        pixels: vec![0; 24],
    };
    assert!(img.diff(&other, 0).is_err());
    let zero = RgbaImage {
        width: 0,
        height: 0,
        pixels: Vec::new(),
    };
    assert_eq!(zero.diff(&zero, 0).unwrap().mean_abs_diff, 0.0);

    let mut hw = HeadlessApp::new(HeadlessBackend::WgpuHardware);
    let _ = hw.create_window("hw", LogicalSize::new(px(32.0), px(32.0)), ScaleFactor::ONE);

    let mut app = HeadlessApp::default();
    let wid = app
        .create_window(
            "hl",
            LogicalSize::new(px(200.0), px(120.0)),
            ScaleFactor::ONE,
        )
        .unwrap();
    let failed_id = app.app_mut().create_window(
        "fail",
        LogicalSize::new(px(10.0), px(10.0)),
        ScaleFactor::ONE,
    );
    assert!(
        app.attach_renderer(failed_id, Err(RenderError::NoAdapter))
            .is_err()
    );

    {
        let w = app.window_mut(wid).unwrap();
        let root = w.root();
        let _ = w.create_text(
            root,
            TextNodeId(1),
            LayoutStyle::default(),
            VisualStyle::default(),
            TextContent::plain("hi"),
        );
        let decoded = Arc::new(DecodedImage::from_premul_rgba8(
            1,
            1,
            Bytes::from(vec![255; 4]),
        ));
        let _ = w.create_image(
            root,
            ImageNodeId(1),
            LayoutStyle::default().size(px(10.0), px(10.0)),
            VisualStyle::default(),
            ImageContent::new(ResourceId(1), decoded),
        );
        let _ = w.create_chart(
            root,
            ChartNodeId(1),
            LayoutStyle::default().size(px(10.0), px(10.0)),
            VisualStyle::default(),
            ChartContent::default(),
        );
    }
    app.resize_window(
        wid,
        LogicalSize::new(px(220.0), px(140.0)),
        ScaleFactor::ONE,
    );
    let _ = app.step_window(wid, 16.0).unwrap();
    let dom = app.dump_dom(wid);
    assert!(dom.iter().any(|n| n.kind == "Image"));
    assert!(dom.iter().any(|n| n.kind == "Chart"));
    let _ = app.scroll(wid, 10.0, 10.0, 0.0, 10.0);
    let _ = app.advance_to(wid, 0.0, 0.0).unwrap();
    let target = app.clock_s() + 0.02;
    let _ = app.advance_to(wid, target, 0.0).unwrap();

    let stale_root = app.window(wid).unwrap().root();
    assert!(app.close_window(wid));
    app.resize_window(wid, LogicalSize::new(px(10.0), px(10.0)), ScaleFactor::ONE);
    app.activate_a11y(wid);
    app.deactivate_a11y(wid);
    assert!(app.take_a11y_update(wid).is_none());
    assert!(app.ime_snapshot(wid).is_none());
    assert!(app.sample_motion(wid, stale_root).is_none());
    assert!(app.inspect_scene(wid).is_none());
    assert!(app.dump_dom(wid).is_empty());
    assert!(app.step_window(wid, 16.0).is_err());
    assert!(app.step_until_idle(wid, 16.0, 2).is_err());
    assert!(app.advance_to(wid, app.clock_s() + 0.05, 16.0).is_err());
    assert!(app.readback(wid).is_err());
}

#[test]
fn app_and_window_facade_dead_nodes_a11y_actions_and_editor_paths_covered() {
    let mut pacer = FramePacer::new(60.0);
    pacer.record_rendered(1.0, 4.0);
    pacer.request_redraw();
    assert_eq!(pacer.next_deadline_s(1.05, true), Some(1.05));
    assert!(pacer.next_deadline_s(1.002, true).unwrap() > 1.002);

    let mut headless = HeadlessApp::new(HeadlessBackend::WgpuAuto);
    let wid = headless
        .create_window(
            "app-cov",
            LogicalSize::new(px(320.0), px(220.0)),
            ScaleFactor::ONE,
        )
        .unwrap();

    let (dead, box_a, box_b, txt_node, ed_node, scroll_box, offscreen_child, dis_node) = {
        let _ = headless.app().resources().budget_bytes();
        let _ = headless.app_mut().resources_mut().budget_bytes();
        let (w, rt) = headless.window_and_reactive_mut(wid).unwrap();
        assert_eq!(w.id(), wid);
        assert_eq!(w.title(), "app-cov");
        assert_eq!(w.frame_index(), 0);
        assert!(!w.is_a11y_active());
        assert_eq!(w.last_a11y_update_nodes(), 0);
        let root = w.root();
        let _ = w.set_layout_style(root, LayoutStyle::default().column().fill());

        let dead = w
            .create_box(root, LayoutStyle::default(), VisualStyle::default())
            .unwrap();
        let s1 = rt.create_scope(None);
        let s2 = rt.create_scope(None);
        w.bind_scope(dead, s1);
        w.bind_scope(dead, s2);
        w.remove_node(dead);
        let s3 = rt.create_scope(None);
        w.bind_scope(dead, s3);

        assert!(
            w.create_text(
                dead,
                TextNodeId(99),
                LayoutStyle::default(),
                VisualStyle::default(),
                TextContent::plain("x"),
            )
            .is_err()
        );
        assert!(
            w.create_chart(
                dead,
                ChartNodeId(99),
                LayoutStyle::default(),
                VisualStyle::default(),
                ChartContent::default(),
            )
            .is_err()
        );
        let zero_img = Arc::new(DecodedImage::from_premul_rgba8(0, 0, Bytes::new()));
        assert!(
            w.create_image(
                dead,
                ImageNodeId(99),
                LayoutStyle::default(),
                VisualStyle::default(),
                ImageContent::new(ResourceId(99), Arc::clone(&zero_img)),
            )
            .is_err()
        );
        assert!(w.reparent(dead, root).is_err());
        assert!(w.set_layout_style(dead, LayoutStyle::default()).is_err());
        assert!(w.set_visual_style(dead, VisualStyle::default()).is_err());
        assert!(
            w.set_inherited_patch(dead, InheritedPatch::default())
                .is_err()
        );
        assert!(
            w.merge_inherited_patch(dead, InheritedPatch::default())
                .is_err()
        );
        assert!(w.snapped_device_rect(dead).is_none());
        w.set_z_index(dead, 5);
        w.set_focus_policy(dead, FocusPolicy::TabStop);
        w.set_pointer_transparent(dead, true);
        w.set_popup_root(dead, true);
        w.set_a11y(dead, Role::Button, "d", None);
        w.set_a11y_label(dead, "d");
        w.set_a11y_value(dead, None);
        w.set_a11y_hidden(dead, true);
        w.set_a11y_toggled(dead, Some(Toggled::True));
        w.set_a11y_expanded(dead, Some(true));
        w.set_a11y_selected(dead, Some(true));
        w.set_a11y_modal(dead, true);
        w.set_a11y_numeric(dead, Some((1.0, 0.0, 2.0)));
        w.set_text_color(dead, Color::WHITE);
        assert!(!w.set_scroll_offset(dead, LogicalPoint::ZERO));
        w.restore_scroll_offset(dead, LogicalPoint::ZERO);
        assert_eq!(w.scroll_max_offset(dead), LogicalPoint::ZERO);
        assert_eq!(w.scroll_viewport(dead), LogicalSize::ZERO);
        assert_eq!(w.scroll_content_size(dead), LogicalSize::ZERO);
        w.capture_pointer(dead);
        w.release_pointer(dead);
        assert!(!w.focus_node(dead, true));
        w.focus_editor_at(dead, LogicalPoint::ZERO, false, 1);
        w.clear_editor(dead, false);
        assert!(!w.set_editor_text_undoable(dead, "x", false));
        w.set_editor_text(dead, "x");
        w.sync_editor_visuals(dead);
        let h_tmp = w.animate_scalar(
            None,
            PropertyKind::Opacity,
            0.0,
            1.0,
            TransitionCurve::Timed {
                duration_s: 0.1,
                easing: Easing::Linear,
                repeat: RepeatMode::Once,
            },
            0.0,
        );
        assert!(w.animation_value(h_tmp).is_some());
        w.schedule_exit_removal(dead, h_tmp);
        w.cancel_animation(h_tmp);

        let box_a = w
            .create_box(
                root,
                LayoutStyle::default().size(px(80.0), px(24.0)),
                VisualStyle::default().with_focus_ring(FocusRingStyle {
                    width: px(2.0),
                    offset: px(2.0),
                    color: Color::WHITE,
                }),
            )
            .unwrap();
        let box_b = w
            .create_box(
                root,
                LayoutStyle::default().size(px(80.0), px(24.0)),
                VisualStyle::default(),
            )
            .unwrap();
        w.reparent(box_b, box_a).unwrap();
        assert!(w.visual_style(box_a).is_some());
        w.set_z_index(box_a, 3);
        assert_eq!(w.z_index(box_a), 3);
        w.set_popup_root(box_a, true);
        assert!(w.is_popup_root(box_a));
        assert!(
            !w.set_inherited_patch(box_a, InheritedPatch::default())
                .unwrap()
        );
        assert!(
            !w.merge_inherited_patch(box_a, InheritedPatch::default())
                .unwrap()
        );
        assert!(
            w.merge_inherited_patch(
                box_a,
                InheritedPatch {
                    font_size: InheritValue::Value(px(15.0)),
                    ..Default::default()
                },
            )
            .unwrap()
        );
        w.set_state_style(dead, NodeStateStyle::default());
        w.reconcile_interactive_states();

        let txt_node = w
            .create_text(
                root,
                TextNodeId(2),
                LayoutStyle::default().size(px(120.0), px(20.0)),
                VisualStyle::default(),
                TextContent::plain("alpha beta"),
            )
            .unwrap();
        w.set_text_color(txt_node, Color::hex(0x38BDF8));

        let unlaid_txt = w
            .create_text(
                root,
                TextNodeId(3),
                LayoutStyle::default(),
                VisualStyle::default(),
                TextContent::plain("unlaid"),
            )
            .unwrap();
        w.remove_node(unlaid_txt);
        let mut sh0 = TextShaper::new();
        assert!(
            w.text_byte_index_at(unlaid_txt, LogicalPoint::ZERO, &mut sh0)
                .is_none()
        );

        let nonzero_img = Arc::new(DecodedImage::from_premul_rgba8(
            4,
            2,
            Bytes::from(vec![255u8; 4 * 2 * 4]),
        ));
        let _ = w
            .create_image(
                root,
                ImageNodeId(10),
                LayoutStyle::default().width(px(20.0)),
                VisualStyle::default(),
                ImageContent::new(ResourceId(110), Arc::clone(&nonzero_img)),
            )
            .unwrap();
        let _ = w
            .create_image(
                root,
                ImageNodeId(11),
                LayoutStyle::default().height(px(10.0)),
                VisualStyle::default(),
                ImageContent::new(ResourceId(111), Arc::clone(&nonzero_img)),
            )
            .unwrap();
        let _ = w
            .create_image(
                root,
                ImageNodeId(12),
                LayoutStyle::default(),
                VisualStyle::default(),
                ImageContent::new(ResourceId(112), nonzero_img),
            )
            .unwrap();
        let _ = w
            .create_text(
                root,
                TextNodeId(13),
                LayoutStyle::default(),
                VisualStyle::default(),
                TextContent::plain("auto sized text"),
            )
            .unwrap();

        let _ = w
            .create_image(
                root,
                ImageNodeId(2),
                LayoutStyle::default().size(px(20.0), px(10.0)),
                VisualStyle::default(),
                ImageContent::new(ResourceId(100), Arc::clone(&zero_img)),
            )
            .unwrap();
        let _ = w
            .create_image(
                root,
                ImageNodeId(3),
                LayoutStyle::default().width(px(20.0)),
                VisualStyle::default(),
                ImageContent::new(ResourceId(101), Arc::clone(&zero_img)),
            )
            .unwrap();
        let _ = w
            .create_image(
                root,
                ImageNodeId(4),
                LayoutStyle::default().height(px(20.0)),
                VisualStyle::default(),
                ImageContent::new(ResourceId(102), zero_img),
            )
            .unwrap();

        let ed_node = w
            .create_text(
                root,
                TextNodeId(4),
                LayoutStyle::default().size(px(180.0), px(24.0)),
                VisualStyle::default(),
                TextContent::plain("hello world"),
            )
            .unwrap();
        w.set_focus_policy(ed_node, FocusPolicy::TabStop);
        w.insert_editor(ed_node, TextEditor::with_text("hello world"));
        w.set_editor_text(ed_node, "hello world");
        w.focus_node(ed_node, false);
        assert!(w.focused_editor_ime_snapshot().is_some());
        w.focus_editor_at(ed_node, LogicalPoint::new(px(10.0), px(10.0)), false, 1);
        w.focus_editor_at(box_a, LogicalPoint::new(px(10.0), px(10.0)), false, 1);

        let scroll_box = w
            .create_box(
                root,
                LayoutStyle::default()
                    .column()
                    .size(px(120.0), px(40.0))
                    .flex_shrink(0.0)
                    .overflow_hidden(),
                VisualStyle::default(),
            )
            .unwrap();
        w.enable_scroll(scroll_box, ScrollAxes::Both);
        let _ = w
            .create_box(
                scroll_box,
                LayoutStyle::default()
                    .size(px(300.0), px(80.0))
                    .flex_shrink(0.0),
                VisualStyle::default(),
            )
            .unwrap();
        let offscreen_child = w
            .create_box(
                scroll_box,
                LayoutStyle::default()
                    .size(px(60.0), px(20.0))
                    .flex_shrink(0.0),
                VisualStyle::default(),
            )
            .unwrap();

        let dis_node = w
            .create_box(
                root,
                LayoutStyle::default().size(px(20.0), px(20.0)),
                VisualStyle::default(),
            )
            .unwrap();
        w.set_inherited_patch(
            dis_node,
            InheritedPatch {
                enabled: InheritValue::Value(false),
                ..Default::default()
            },
        )
        .unwrap();

        let big_parent = w
            .create_box(root, LayoutStyle::default(), VisualStyle::default())
            .unwrap();
        for _ in 0..20 {
            let c = w
                .create_box(big_parent, LayoutStyle::default(), VisualStyle::default())
                .unwrap();
            w.insert_editor(c, TextEditor::new());
            w.set_state_style(c, NodeStateStyle::default());
        }
        w.remove_node(big_parent);
        w.remove_node(root);

        let pop_node = w
            .create_box(root, LayoutStyle::default(), VisualStyle::default())
            .unwrap();
        let pid = w.open_popup(pop_node, PopupKind::Popover, None, None);
        let _ = w.close_popup(pid);
        let _ = w.open_popup(pop_node, PopupKind::Popover, None, None);
        let h_done = w.animate_scalar(
            Some(pop_node),
            PropertyKind::Opacity,
            1.0,
            0.0,
            TransitionCurve::Timed {
                duration_s: 0.0,
                easing: Easing::Linear,
                repeat: RepeatMode::Once,
            },
            0.0,
        );
        w.schedule_exit_removal(pop_node, h_done);

        let def_dead = w
            .create_box(root, LayoutStyle::default(), VisualStyle::default())
            .unwrap();
        let h_long = w.animate_scalar(
            Some(def_dead),
            PropertyKind::Opacity,
            1.0,
            0.0,
            TransitionCurve::Timed {
                duration_s: 1.0,
                easing: Easing::Linear,
                repeat: RepeatMode::Once,
            },
            0.0,
        );
        w.schedule_exit_removal(def_dead, h_long);
        w.remove_node(def_dead);

        (
            dead,
            box_a,
            box_b,
            txt_node,
            ed_node,
            scroll_box,
            offscreen_child,
            dis_node,
        )
    };

    let _ = (dead, box_b);
    headless.step_window(wid, 16.0).unwrap();

    {
        let w = headless.window_mut(wid).unwrap();
        w.resize(LogicalSize::new(px(320.0), px(220.0)), ScaleFactor::ONE);
        w.resize(
            LogicalSize::new(px(320.0), px(220.0)),
            ScaleFactor::new(1.5),
        );
        w.resize(LogicalSize::new(px(320.0), px(220.0)), ScaleFactor::ONE);

        let mut sh = TextShaper::new();
        assert!(
            w.text_byte_index_at(txt_node, LogicalPoint::new(px(10.0), px(10.0)), &mut sh)
                .is_some()
        );
        assert!(
            w.text_byte_index_at(box_a, LogicalPoint::ZERO, &mut sh)
                .is_none()
        );

        assert!(!w.set_scroll_offset(scroll_box, LogicalPoint::ZERO));
        assert!(w.set_scroll_offset(scroll_box, LogicalPoint::new(px(20.0), px(20.0))));
        w.restore_scroll_offset(scroll_box, LogicalPoint::ZERO);
        assert!(w.scroll_max_offset(scroll_box).y.0 > 0.0);
        assert!(w.scroll_viewport(scroll_box).height.0 > 0.0);
        assert!(w.scroll_content_size(scroll_box).height.0 > 0.0);

        assert!(!w.handle_a11y_action(a11y_req(dis_node, Action::Click, None)));
        assert!(w.handle_a11y_action(a11y_req(ed_node, Action::Focus, None)));
        let _ = w.handle_a11y_action(a11y_req(box_a, Action::Click, None));
        assert!(!w.handle_a11y_action(a11y_req(ed_node, Action::SetValue, None)));
        assert!(w.handle_a11y_action(a11y_req(
            ed_node,
            Action::SetValue,
            Some(ActionData::Value("typed".into())),
        )));
        assert!(w.handle_a11y_action(a11y_req(
            ed_node,
            Action::ReplaceSelectedText,
            Some(ActionData::Value("!".into())),
        )));
        assert!(!w.handle_a11y_action(a11y_req(
            box_a,
            Action::ReplaceSelectedText,
            Some(ActionData::Value("!".into())),
        )));
        assert!(!w.handle_a11y_action(a11y_req(ed_node, Action::ReplaceSelectedText, None)));
        assert!(w.handle_a11y_action(a11y_req(offscreen_child, Action::ScrollIntoView, None)));
        assert!(!w.handle_a11y_action(a11y_req(offscreen_child, Action::ScrollIntoView, None)));
        assert!(w.handle_a11y_action(a11y_req(scroll_box, Action::ScrollUp, None)));
        assert!(w.handle_a11y_action(a11y_req(scroll_box, Action::ScrollDown, None)));
        assert!(w.handle_a11y_action(a11y_req(scroll_box, Action::ScrollRight, None)));
        assert!(w.handle_a11y_action(a11y_req(scroll_box, Action::ScrollLeft, None)));
        w.restore_scroll_offset(scroll_box, LogicalPoint::ZERO);
        assert!(!w.handle_a11y_action(a11y_req(scroll_box, Action::ScrollUp, None)));
        assert!(!w.handle_a11y_action(a11y_req(scroll_box, Action::Expand, None)));

        let modal_root = w
            .create_box(
                w.root(),
                LayoutStyle::default().absolute().size(px(40.0), px(40.0)),
                VisualStyle::default(),
            )
            .unwrap();
        let modal_pid = w.open_popup(
            modal_root,
            PopupKind::Modal { dismissible: false },
            Some(PopupPlacement {
                anchor: LogicalRect::new(px(10.0), px(10.0), px(20.0), px(20.0)),
                side: PopupSide::Bottom,
                offset: 4.0,
                margin: 4.0,
            }),
            None,
        );
        assert!(!w.handle_a11y_action(a11y_req(ed_node, Action::Focus, None)));
        let _ = w.close_popup(modal_pid);
        w.remove_node(modal_root);

        let detached_ed = w
            .create_box(w.root(), LayoutStyle::default(), VisualStyle::default())
            .unwrap();
        let detached_txt = w
            .create_text(
                detached_ed,
                TextNodeId(99),
                LayoutStyle::default(),
                VisualStyle::default(),
                TextContent::plain("bye"),
            )
            .unwrap();
        let mut te = TextEditor::with_text("bye");
        te.target_text_node = Some(detached_txt);
        w.insert_editor(detached_ed, te);
        w.remove_node(detached_txt);
        w.sync_editor_visuals(detached_ed);
        w.remove_node(detached_ed);

        w.clear_editor(ed_node, true);
        w.clear_editor(ed_node, false);
        assert!(!w.set_editor_text_undoable(ed_node, "", false));
        w.set_editor_text(ed_node, "alpha beta gamma");
        w.focus_node(ed_node, false);
        w.mark_paint_dirty(box_a);
    }

    headless.step_window(wid, 16.0).unwrap();
    let placed_pop = {
        let w = headless.window_mut(wid).unwrap();
        let p = w
            .create_box(
                w.root(),
                LayoutStyle::default().absolute().size(px(40.0), px(20.0)),
                VisualStyle::default(),
            )
            .unwrap();
        let _ = w.open_popup(
            p,
            PopupKind::Popover,
            Some(PopupPlacement {
                anchor: LogicalRect::new(px(10.0), px(10.0), px(20.0), px(20.0)),
                side: PopupSide::Bottom,
                offset: 4.0,
                margin: 4.0,
            }),
            None,
        );
        p
    };
    headless.step_window(wid, 16.0).unwrap();
    headless.window_mut(wid).unwrap().mark_paint_dirty(box_a);
    headless.step_window(wid, 16.0).unwrap();
    headless.window_mut(wid).unwrap().remove_node(placed_pop);
    let ed_pt = headless
        .window(wid)
        .unwrap()
        .node_rect(ed_node)
        .unwrap()
        .center();
    headless.inject_input(
        wid,
        InputKind::PointerDown {
            position: ed_pt,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    headless.inject_input(
        wid,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(ed_pt.x.0 + 20.0), ed_pt.y),
            modifiers: Modifiers::empty(),
        },
    );
    headless.inject_input(
        wid,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(ed_pt.x.0 + 20.0), ed_pt.y),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    {
        let w = headless.window_mut(wid).unwrap();
        w.focus_editor_at(ed_node, ed_pt, false, 1);
        w.focus_editor_at(ed_node, ed_pt, false, 2);
        w.focus_editor_at(ed_node, ed_pt, false, 3);
    }
    let rim_win = headless
        .create_window(
            "rim-hover",
            LogicalSize::new(px(120.0), px(80.0)),
            ScaleFactor::ONE,
        )
        .unwrap();
    let rim_node = {
        let w = headless.window_mut(rim_win).unwrap();
        let r = w.root();
        let n = w
            .create_box(
                r,
                LayoutStyle::default().size(px(80.0), px(40.0)),
                VisualStyle::default().with_border(px(1.0), Color::hex(0x334455)),
            )
            .unwrap();
        w.set_state_style(
            n,
            NodeStateStyle::default().with_hover(StateStyleTarget {
                border_color: Some(Color::hex(0x60A5FA)),
                ..Default::default()
            }),
        );
        n
    };
    headless.step_window(rim_win, 16.0).unwrap();
    headless.inject_input(
        rim_win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(20.0), px(20.0)),
            modifiers: Modifiers::empty(),
        },
    );
    assert!(headless.window(rim_win).unwrap().is_hovered(rim_node));
    headless.step_window(rim_win, 16.0).unwrap();
    headless.step_window(wid, 600.0).unwrap();
    assert!(clamp_damage(None, [100, 100]).is_none());
    let img_bad = RgbaImage {
        width: 1,
        height: 1,
        pixels: vec![0, 0, 0, 255],
    };
    assert!(img_bad.save_png("").is_err());

    struct FailRender {
        fail_motion: bool,
    }
    impl RendererBackend for FailRender {
        fn backend_name(&self) -> &'static str {
            "fail"
        }
        fn render_frame(
            &mut self,
            _dl: &DisplayList,
            _motion: &MotionTable,
            _atlas: &mut GlyphAtlas,
        ) -> Result<RenderStats, RenderError> {
            if self.fail_motion {
                Ok(RenderStats::default())
            } else {
                Err(RenderError::Surface("boom".into()))
            }
        }
        fn render_motion_only(
            &mut self,
            _dl: &DisplayList,
            _motion: &MotionTable,
            _atlas: &mut GlyphAtlas,
        ) -> Result<RenderStats, RenderError> {
            Err(RenderError::Surface("motion boom".into()))
        }
        fn completed_fence(&self) -> u64 {
            0
        }
        fn readback(&mut self) -> Result<RgbaImage, RenderError> {
            Err(RenderError::Readback("fail".into()))
        }
    }

    let mut raw_app = App::new();
    let rwid = raw_app.create_window("r", LogicalSize::new(px(80.0), px(80.0)), ScaleFactor::ONE);
    let rnode = {
        let w = raw_app.window_mut(rwid).unwrap();
        let root = w.root();
        w.create_box(
            root,
            LayoutStyle::default().size(px(20.0), px(20.0)),
            VisualStyle::default(),
        )
        .unwrap()
    };
    let mut fr = FailRender { fail_motion: false };
    assert!(
        raw_app
            .step_window_with(rwid, 0.016, 0.016, &mut fr)
            .is_err()
    );
    let mut fm = FailRender { fail_motion: true };
    raw_app
        .step_window_with(rwid, 0.032, 0.016, &mut fm)
        .unwrap();
    raw_app.window_mut(rwid).unwrap().animate_scalar(
        Some(rnode),
        PropertyKind::TranslateX,
        0.0,
        10.0,
        TransitionCurve::Timed {
            duration_s: 0.5,
            easing: Easing::Linear,
            repeat: RepeatMode::Once,
        },
        0.0,
    );
    raw_app
        .step_window_with(rwid, 0.048, 0.016, &mut fm)
        .unwrap();
    assert!(
        raw_app
            .step_window_with(rwid, 0.064, 0.016, &mut fm)
            .is_err()
    );

    let rnode2 = {
        let w = raw_app.window_mut(rwid).unwrap();
        let root = w.root();
        let n = w
            .create_box(
                root,
                LayoutStyle::default().size(px(20.0), px(20.0)),
                VisualStyle::default(),
            )
            .unwrap();
        w.animate_scalar(
            Some(n),
            PropertyKind::TranslateX,
            1.0,
            1.0,
            TransitionCurve::Timed {
                duration_s: 1.0,
                easing: Easing::Linear,
                repeat: RepeatMode::Once,
            },
            0.0,
        );
        n
    };
    raw_app.window_mut(rwid).unwrap().remove_node(rnode);
    raw_app
        .step_window_with(rwid, 0.080, 0.016, &mut fm)
        .unwrap();
    let idle_motion = raw_app
        .step_window_with(rwid, 0.096, 0.016, &mut fm)
        .unwrap();
    assert!(idle_motion.idle);
    let (sig, scoped_node) = {
        let (w, rx) = raw_app.window_and_reactive_mut(rwid).unwrap();
        let root = w.root();
        let scoped = w
            .create_box(root, LayoutStyle::default(), VisualStyle::default())
            .unwrap();
        let child_scope = rx.create_scope(None);
        w.bind_scope(scoped, child_scope);
        let sig = rx.create_signal(0u32);
        let eff_scope = rx.create_scope(None);
        rx.create_effect(w, Some(eff_scope), move |rt, win| {
            let v = rt.read(sig).copied().unwrap_or(0);
            if v == 1 {
                win.remove_node(scoped);
            }
        });
        (sig, scoped)
    };
    raw_app.reactive_mut().write(sig, 1u32);
    assert!(raw_app.flush_reactive(rwid) >= 1);
    assert!(!raw_app.window(rwid).unwrap().is_alive(scoped_node));
    let _ = rnode2;

    {
        let w = raw_app.window_mut(rwid).unwrap();
        let root = w.root();
        let missing_txt = w
            .create_node(
                root,
                crate::tree::NodeKind::Text(TextNodeId(777)),
                std::rc::Rc::new(LayoutStyle::default()),
                VisualStyle::default_arc(),
            )
            .unwrap();
        let live_txt = w
            .create_text(
                root,
                TextNodeId(778),
                LayoutStyle::default(),
                VisualStyle::default(),
                TextContent::plain("measure me"),
            )
            .unwrap();
        let zero_img = Arc::new(DecodedImage::from_premul_rgba8(0, 0, Bytes::new()));
        let z_img_node = w
            .create_image(
                root,
                ImageNodeId(779),
                LayoutStyle::default(),
                VisualStyle::default(),
                ImageContent::new(ResourceId(779), zero_img),
            )
            .unwrap();
        let nz_img = Arc::new(DecodedImage::from_premul_rgba8(
            4,
            2,
            Bytes::from(vec![255u8; 4 * 2 * 4]),
        ));
        let nz_img_node = w
            .create_image(
                root,
                ImageNodeId(780),
                LayoutStyle::default(),
                VisualStyle::default(),
                ImageContent::new(ResourceId(780), nz_img),
            )
            .unwrap();
        let chart_node = w
            .create_chart(
                root,
                ChartNodeId(781),
                LayoutStyle::default(),
                VisualStyle::default(),
                ChartContent::new(),
            )
            .unwrap();
        let mut sh = TextShaper::new();
        let avail_max = taffy::Size {
            width: taffy::AvailableSpace::MaxContent,
            height: taffy::AvailableSpace::MaxContent,
        };
        let avail_min = taffy::Size {
            width: taffy::AvailableSpace::MinContent,
            height: taffy::AvailableSpace::MinContent,
        };
        let avail_def = taffy::Size {
            width: taffy::AvailableSpace::Definite(120.0),
            height: taffy::AvailableSpace::Definite(40.0),
        };
        let _ = measure_leaf(
            w.tree(),
            w.texts(),
            w.images(),
            &mut sh,
            missing_txt,
            crate::tree::NodeKind::Text(TextNodeId(777)),
            taffy::Size::NONE,
            avail_max,
        );
        let _ = measure_leaf(
            w.tree(),
            w.texts(),
            w.images(),
            &mut sh,
            live_txt,
            crate::tree::NodeKind::Text(TextNodeId(778)),
            taffy::Size::NONE,
            avail_def,
        );
        let _ = measure_leaf(
            w.tree(),
            w.texts(),
            w.images(),
            &mut sh,
            live_txt,
            crate::tree::NodeKind::Text(TextNodeId(778)),
            taffy::Size::NONE,
            avail_min,
        );
        let _ = measure_leaf(
            w.tree(),
            w.texts(),
            w.images(),
            &mut sh,
            live_txt,
            crate::tree::NodeKind::Text(TextNodeId(778)),
            taffy::Size {
                width: Some(50.0),
                height: Some(20.0),
            },
            avail_max,
        );
        for (img_n, kind_id) in [(z_img_node, 779), (nz_img_node, 780)] {
            for known in [
                taffy::Size {
                    width: Some(20.0),
                    height: Some(10.0),
                },
                taffy::Size {
                    width: Some(20.0),
                    height: None,
                },
                taffy::Size {
                    width: None,
                    height: Some(10.0),
                },
                taffy::Size::NONE,
            ] {
                let _ = measure_leaf(
                    w.tree(),
                    w.texts(),
                    w.images(),
                    &mut sh,
                    img_n,
                    crate::tree::NodeKind::Image(ImageNodeId(kind_id)),
                    known,
                    avail_max,
                );
            }
        }
        let _ = measure_leaf(
            w.tree(),
            w.texts(),
            w.images(),
            &mut sh,
            chart_node,
            crate::tree::NodeKind::Chart(ChartNodeId(781)),
            taffy::Size::NONE,
            avail_max,
        );
    }

    struct OkRender;
    impl RendererBackend for OkRender {
        fn backend_name(&self) -> &'static str {
            "ok"
        }
        fn render_frame(
            &mut self,
            _dl: &DisplayList,
            _motion: &MotionTable,
            _atlas: &mut GlyphAtlas,
        ) -> Result<RenderStats, RenderError> {
            Ok(RenderStats::default())
        }
        fn render_motion_only(
            &mut self,
            _dl: &DisplayList,
            _motion: &MotionTable,
            _atlas: &mut GlyphAtlas,
        ) -> Result<RenderStats, RenderError> {
            Ok(RenderStats::default())
        }
        fn completed_fence(&self) -> u64 {
            0
        }
        fn readback(&mut self) -> Result<RgbaImage, RenderError> {
            Err(RenderError::Readback("unused".into()))
        }
    }

    let mut ok_render = OkRender;
    let bwid = raw_app.create_window("b", LogicalSize::new(px(80.0), px(80.0)), ScaleFactor::ONE);
    let bd = CanvasBackdrop {
        base: Color::hex(0x18181C),
        spotlight: AmbientSpotlight {
            origin_norm: Vec2::new(0.5, 0.0),
            spread_norm: Vec2::new(1.0, 0.9),
            color: Color::hex(0x48BFFF),
            core_intensity: 0.22,
            glow_intensity: 0.14,
            falloff_power: 1.5,
        },
        frost: ProgressiveFrost {
            top_height: px(48.0),
            bottom_height: px(48.0),
            tint: Color::rgba8(200, 228, 255, 16),
            diffusion: 0.65,
            grain: 0.008,
        },
    };
    raw_app
        .step_window_with(bwid, 0.016, 0.016, &mut ok_render)
        .unwrap();
    raw_app
        .window_mut(bwid)
        .unwrap()
        .set_canvas_backdrop(Some(bd));
    let bd_out = raw_app
        .step_window_with(bwid, 0.032, 0.016, &mut ok_render)
        .unwrap();
    assert!(bd_out.motion_only_update);
    assert!(raw_app.close_window(bwid));

    assert!(raw_app.close_window(rwid));
    assert!(raw_app.window_and_reactive_mut(rwid).is_none());
    assert_eq!(raw_app.flush_reactive(rwid), 0);
    assert!(raw_app.step_window_with(rwid, 0.1, 0.016, &mut fm).is_err());
}

#[test]
fn stationary_pointer_hover_syncs_after_node_rebuild_and_ignores_never_entered_window() {
    let mut app = HeadlessApp::new(HeadlessBackend::WgpuAuto);
    let wid = app
        .create_window(
            "hover-sync",
            LogicalSize::new(px(160.0), px(96.0)),
            ScaleFactor::ONE,
        )
        .unwrap();

    let box_a = {
        let w = app.window_mut(wid).unwrap();
        let root = w.root();
        w.create_box(
            root,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .size(px(80.0), px(40.0)),
            VisualStyle::default(),
        )
        .unwrap()
    };

    app.step_window(wid, 16.0).unwrap();
    assert!(!app.window(wid).unwrap().is_hovered(box_a));

    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(20.0), px(20.0)),
            modifiers: Modifiers::empty(),
        },
    );
    app.step_window(wid, 16.0).unwrap();
    assert!(app.window(wid).unwrap().is_hovered(box_a));

    let box_b = {
        let w = app.window_mut(wid).unwrap();
        let root = w.root();
        w.remove_node(box_a);
        let b = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(0.0), px(0.0))
                    .size(px(80.0), px(40.0)),
                VisualStyle::default(),
            )
            .unwrap();
        w.set_state_style(
            b,
            NodeStateStyle::default()
                .with_rest(StateStyleTarget {
                    fill: Some(Color::hex(0x222222)),
                    ..Default::default()
                })
                .with_hover(StateStyleTarget {
                    fill: Some(Color::hex(0x60A5FA)),
                    ..Default::default()
                })
                .with_durations(0.05, 0.05),
        );
        b
    };

    assert!(!app.window(wid).unwrap().is_hovered(box_b));
    app.step_window(wid, 16.0).unwrap();
    assert!(app.window(wid).unwrap().is_hovered(box_b));

    app.inject_input(wid, InputKind::PointerLeave);
    let box_c = {
        let w = app.window_mut(wid).unwrap();
        let root = w.root();
        w.remove_node(box_b);
        w.create_box(
            root,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .size(px(80.0), px(40.0)),
            VisualStyle::default(),
        )
        .unwrap()
    };
    app.step_window(wid, 16.0).unwrap();
    assert!(!app.window(wid).unwrap().is_hovered(box_c));
}
