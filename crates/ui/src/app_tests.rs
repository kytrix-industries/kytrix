use std::sync::Arc;

use accesskit::{Action, ActionData, ActionRequest, NodeId as A11yNodeId, Role, Toggled, TreeId};
use bytes::Bytes;

use crate::{
    animation::{Easing, MotionTable, PropertyKind, RepeatMode, TransitionCurve},
    app::{App, DamageState, FramePacer, clamp_damage, measure_leaf, quantize_damage_px},
    chart::{ChartContent, GpuChartGlow},
    color::Color,
    error::RenderError,
    event::{InputKind, Modifiers, PointerButton},
    headless::{
        HeadlessApp, HeadlessBackend, ImageDiffMetrics, RegionStats, RenderStats, RgbaImage,
    },
    interaction::{PopupAlign, PopupKind, PopupPlacement, PopupSide},
    math::{LogicalPoint, LogicalRect, LogicalSize, ScaleFactor, Vec2, px},
    render::types::{RenderDamage, RendererBackend},
    resources::{DecodedImage, ImageContent, ResourceId},
    scene::{BackdropBlurItem, ChartDrawItem, DisplayList, EffectQuad, TexQuad, TexSource},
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

    let mut hw = HeadlessApp::new(HeadlessBackend::Hardware);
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
        let decoded = Arc::new(DecodedImage::from_linear_premul_srgba8(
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
    assert!(pacer.is_active());
    assert_eq!(pacer.refresh_rate_hz(), 60.0);
    pacer.set_refresh_rate_hz(144.0);
    assert_eq!(pacer.refresh_rate_hz(), 144.0);
    pacer.set_refresh_rate_hz(f64::NAN);
    assert_eq!(pacer.refresh_rate_hz(), 60.0);
    pacer.record_rendered(1.0, 4.0);
    assert!(!pacer.is_active());
    pacer.request_redraw();
    assert!(pacer.is_active());
    assert_eq!(pacer.next_deadline_s(1.05, true), Some(1.05));
    assert!(pacer.next_deadline_s(1.002, true).unwrap() > 1.002);

    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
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
        let zero_img = Arc::new(DecodedImage::from_linear_premul_srgba8(0, 0, Bytes::new()));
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

        let nonzero_img = Arc::new(DecodedImage::from_linear_premul_srgba8(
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
                align: PopupAlign::Start,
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
                align: PopupAlign::Start,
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
    assert_eq!(clamp_damage(None, [100, 100]), DamageState::Empty);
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
        let zero_img = Arc::new(DecodedImage::from_linear_premul_srgba8(0, 0, Bytes::new()));
        let z_img_node = w
            .create_image(
                root,
                ImageNodeId(779),
                LayoutStyle::default(),
                VisualStyle::default(),
                ImageContent::new(ResourceId(779), zero_img),
            )
            .unwrap();
        let nz_img = Arc::new(DecodedImage::from_linear_premul_srgba8(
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
            top_tint: Color::rgba8(200, 228, 255, 16),
            top_diffusion: 0.65,
            bottom_bounce: Color::hex(0x48BFFF),
            bottom_bounce_intensity: 0.14,
            bottom_arch: 0.5,
            top_rim: 0.05,
            bottom_rim: 0.08,
            rim_width: px(1.8),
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
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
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

#[test]
fn set_image_identical_content_is_noop_and_keeps_frame_idle() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "image-noop",
            LogicalSize::new(px(160.0), px(80.0)),
            ScaleFactor::ONE,
        )
        .unwrap();
    let icon_node = {
        let w = app.window_mut(wid).unwrap();
        let root = w.root();
        let theme = crate::theme::Theme::from_config(crate::theme::ThemeConfig::default());
        let mut ctx = crate::kit::context::UiContext::new(w, theme);
        crate::kit::icon::Icon::new(crate::kit::icon::IconName::SquareLogo)
            .size(px(16.0))
            .color(Color::hex(0x66D2FF))
            .mount(&mut ctx, root)
    };
    let first = app.step_window(wid, 16.0).unwrap();
    assert!(!first.idle);
    let settled = app.step_window(wid, 16.0).unwrap();
    assert!(settled.idle);

    {
        let w = app.window_mut(wid).unwrap();
        crate::kit::icon::Icon::new(crate::kit::icon::IconName::SquareLogo)
            .size(px(16.0))
            .color(Color::hex(0x66D2FF))
            .update_node(w, icon_node, Color::hex(0x66D2FF));
    }
    let after_same = app.step_window(wid, 16.0).unwrap();
    assert!(after_same.idle);

    {
        let w = app.window_mut(wid).unwrap();
        crate::kit::icon::Icon::new(crate::kit::icon::IconName::NumberSquareOne)
            .size(px(16.0))
            .color(Color::hex(0x66D2FF))
            .update_node(w, icon_node, Color::hex(0x66D2FF));
    }
    let after_diff = app.step_window(wid, 16.0).unwrap();
    assert!(!after_diff.idle);
}

#[test]
fn capture_pointer_with_cursor_is_immediate_zero_cascade_and_clears_atomically() {
    use crate::{
        event::PointerButton,
        interaction::{EventPhase, Propagation, RoutedEvent},
        style::{Cursor, InheritValue, InheritedPatch},
    };

    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "capture-cursor",
            LogicalSize::new(px(200.0), px(120.0)),
            ScaleFactor::ONE,
        )
        .unwrap();
    let handle = {
        let w = app.window_mut(wid).unwrap();
        let root = w.root();
        let node = w
            .create_box(
                root,
                LayoutStyle::default().size(px(40.0), px(40.0)),
                VisualStyle::default().with_background(Color::hex(0x334455)),
            )
            .unwrap();
        let _ = w.set_inherited_patch(
            node,
            InheritedPatch {
                cursor: InheritValue::Value(Cursor::Grab),
                ..Default::default()
            },
        );
        w.on_event(node, EventPhase::Target, move |ev, win| {
            if matches!(
                ev.event,
                RoutedEvent::PointerDown {
                    button: PointerButton::Primary,
                    ..
                }
            ) {
                win.capture_pointer_with_cursor(node, Cursor::Grabbing);
                return Propagation::Stop;
            }
            Propagation::Continue
        });
        node
    };
    app.step_window(wid, 16.0).unwrap();
    assert!(app.step_window(wid, 16.0).unwrap().idle);

    let pt = LogicalPoint::new(px(20.0), px(20.0));
    let hover = app.inject_input(
        wid,
        InputKind::PointerMove {
            position: pt,
            modifiers: Modifiers::empty(),
        },
    );
    assert_eq!(hover.cursor, Cursor::Grab);

    let down = app.inject_input(
        wid,
        InputKind::PointerDown {
            position: pt,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    assert_eq!(down.cursor, Cursor::Grabbing);
    let frame_after_down = app.step_window(wid, 16.0).unwrap();
    assert!(frame_after_down.idle);

    let moved_away = app.inject_input(
        wid,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(150.0), px(90.0)),
            modifiers: Modifiers::empty(),
        },
    );
    assert_eq!(moved_away.cursor, Cursor::Grabbing);

    let up = app.inject_input(
        wid,
        InputKind::PointerUp {
            position: pt,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    assert_eq!(up.cursor, Cursor::Grab);
    assert_eq!(app.window(wid).unwrap().pointer_capture(), None);

    let down2 = app.inject_input(
        wid,
        InputKind::PointerDown {
            position: pt,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    assert_eq!(down2.cursor, Cursor::Grabbing);
    let _ = app.inject_input(wid, InputKind::WindowFocusChanged { focused: false });
    assert_eq!(app.window(wid).unwrap().pointer_capture(), None);
    let after_blur = app.inject_input(
        wid,
        InputKind::PointerMove {
            position: pt,
            modifiers: Modifiers::empty(),
        },
    );
    assert_eq!(after_blur.cursor, Cursor::Grab);

    let down3 = app.inject_input(
        wid,
        InputKind::PointerDown {
            position: pt,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    assert_eq!(down3.cursor, Cursor::Grabbing);
    app.window_mut(wid).unwrap().remove_node(handle);
    assert_eq!(app.window(wid).unwrap().pointer_capture(), None);
}

#[test]
fn tooltip_delay_zero_idle_frames_warm_handoff_clamping_and_dismissal() {
    use crate::{
        controls::button::{IconButton, IconButtonStyle},
        kit::{context::UiContext, icon::IconName},
        theme::{ControlSize, Theme},
    };

    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "tooltip-test",
            LogicalSize::new(px(240.0), px(120.0)),
            ScaleFactor::ONE,
        )
        .expect("win");

    let (btn_a, btn_right, btn_bottom) = {
        let mut ctx = UiContext::new(app.window_mut(wid).unwrap(), Theme::dark());
        let root = ctx.root();
        ctx.set_layout_style(root, LayoutStyle::default().fill());
        let a_box = ctx.mount_box_plain(
            root,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(40.0), px(12.0)),
        );
        let a = IconButton::new(IconName::Settings, "Settings")
            .size(ControlSize::Xs)
            .style(IconButtonStyle::TintOnly)
            .tooltip("Settings Tip")
            .mount_with_nodes(&mut ctx, a_box, || {})
            .button;
        let r_box = ctx.mount_box_plain(
            root,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(218.0), px(12.0)),
        );
        let r = IconButton::new(IconName::Close, "Close")
            .size(ControlSize::Xs)
            .style(IconButtonStyle::TintOnly)
            .tooltip("Very Long Right Edge Tooltip Text")
            .mount_with_nodes(&mut ctx, r_box, || {})
            .button;
        let b_box = ctx.mount_box_plain(
            root,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(80.0), px(98.0)),
        );
        let b = IconButton::new(IconName::Maximize, "Bottom")
            .size(ControlSize::Xs)
            .style(IconButtonStyle::TintOnly)
            .tooltip("Bottom Edge Tooltip")
            .mount_with_nodes(&mut ctx, b_box, || {})
            .button;
        (a, r, b)
    };
    app.step_window(wid, 16.0).unwrap();

    let center_of =
        |app: &HeadlessApp, n: NodeId| app.window(wid).unwrap().node_rect(n).unwrap().center();
    let pt_a = center_of(&app, btn_a);
    let pt_r = center_of(&app, btn_right);
    let pt_b = center_of(&app, btn_bottom);

    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: pt_a,
            modifiers: Modifiers::empty(),
        },
    );
    app.step_until_idle(wid, 16.0, 20).unwrap();
    assert_eq!(app.window(wid).unwrap().active_tooltip(), None);
    assert!(app.window(wid).unwrap().next_timer_deadline_s().is_some());

    let dwell_outcome = app.step_window(wid, 100.0).unwrap();
    assert!(dwell_outcome.idle);
    assert_eq!(app.window(wid).unwrap().active_tooltip(), None);

    let show_outcome = app.step_window(wid, 350.0).unwrap();
    assert!(!show_outcome.idle);
    let (anchor, tip_root) = app
        .window(wid)
        .unwrap()
        .active_tooltip()
        .expect("tooltip visible after 420ms");
    assert_eq!(anchor, btn_a);
    {
        let w = app.window(wid).unwrap();
        assert!(!w.has_open_popups());
        assert_eq!(w.a11y_role(tip_root), Some(Role::Tooltip));
        assert_eq!(w.a11y_label(tip_root), Some("Settings Tip"));
        assert!(w.is_pointer_transparent(tip_root));
        let ar = w.node_rect(btn_a).unwrap();
        let tr = w.node_rect(tip_root).unwrap();
        assert!(tr.origin.y.0 >= ar.origin.y.0 + ar.size.height.0);
        let a_mid = ar.origin.x.0 + ar.size.width.0 * 0.5;
        let t_mid = tr.origin.x.0 + tr.size.width.0 * 0.5;
        assert!((a_mid - t_mid).abs() <= 1.5);
    }

    app.window_mut(wid)
        .unwrap()
        .set_tooltip(btn_a, Some("Updated Tip".into()));
    app.step_window(wid, 16.0).unwrap();
    assert_eq!(
        app.window(wid).unwrap().a11y_label(tip_root),
        Some("Updated Tip")
    );

    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: pt_r,
            modifiers: Modifiers::empty(),
        },
    );
    app.step_window(wid, 16.0).unwrap();
    let (anchor_r, tip_r) = app
        .window(wid)
        .unwrap()
        .active_tooltip()
        .expect("warm handoff immediate");
    assert_eq!(anchor_r, btn_right);
    {
        let w = app.window(wid).unwrap();
        let tr = w.node_rect(tip_r).unwrap();
        assert!(tr.origin.x.0 >= 5.5);
        assert!(tr.origin.x.0 + tr.size.width.0 <= 240.0 - 5.5);
    }

    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: pt_b,
            modifiers: Modifiers::empty(),
        },
    );
    app.step_window(wid, 16.0).unwrap();
    let (anchor_b, tip_b) = app
        .window(wid)
        .unwrap()
        .active_tooltip()
        .expect("bottom tooltip");
    assert_eq!(anchor_b, btn_bottom);
    {
        let w = app.window(wid).unwrap();
        let br = w.node_rect(btn_bottom).unwrap();
        let tr = w.node_rect(tip_b).unwrap();
        assert!(tr.origin.y.0 + tr.size.height.0 <= br.origin.y.0 + 0.5);
    }

    app.inject_input(
        wid,
        InputKind::PointerDown {
            position: pt_b,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    assert_eq!(app.window(wid).unwrap().active_tooltip(), None);
    app.inject_input(
        wid,
        InputKind::PointerUp {
            position: pt_b,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    app.step_window(wid, 500.0).unwrap();
    assert!(app.window(wid).unwrap().active_tooltip().is_some());

    app.key_tap(wid, crate::event::KeyCode::Escape, Modifiers::empty());
    assert_eq!(app.window(wid).unwrap().active_tooltip(), None);

    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: pt_a,
            modifiers: Modifiers::empty(),
        },
    );
    app.step_window(wid, 500.0).unwrap();
    assert!(app.window(wid).unwrap().active_tooltip().is_some());
    app.scroll(wid, pt_a.x.0, pt_a.y.0, 0.0, -1.0);
    assert_eq!(app.window(wid).unwrap().active_tooltip(), None);

    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: pt_a,
            modifiers: Modifiers::empty(),
        },
    );
    app.step_window(wid, 500.0).unwrap();
    assert!(app.window(wid).unwrap().active_tooltip().is_some());
    let root = app.window(wid).unwrap().root();
    let pop = app
        .window_mut(wid)
        .unwrap()
        .create_box(
            root,
            LayoutStyle::default().absolute().size(px(40.0), px(40.0)),
            VisualStyle::default(),
        )
        .unwrap();
    let pid =
        app.window_mut(wid)
            .unwrap()
            .open_owned_popup(pop, btn_a, PopupKind::Popover, None, None);
    assert_eq!(app.window(wid).unwrap().active_tooltip(), None);
    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: pt_a,
            modifiers: Modifiers::empty(),
        },
    );
    app.step_window(wid, 600.0).unwrap();
    assert_eq!(app.window(wid).unwrap().active_tooltip(), None);
    app.window_mut(wid).unwrap().discard_popup(pid);
    app.window_mut(wid).unwrap().remove_node(pop);

    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: pt_a,
            modifiers: Modifiers::empty(),
        },
    );
    app.step_window(wid, 500.0).unwrap();
    assert!(app.window(wid).unwrap().active_tooltip().is_some());
    app.window_mut(wid).unwrap().remove_node(btn_a);
    assert_eq!(app.window(wid).unwrap().active_tooltip(), None);
}

#[test]
fn tint_only_icon_button_motion_only_fast_path_and_no_stale_color_override() {
    use crate::{
        controls::button::{IconButton, IconButtonStyle, IconTintColors},
        kit::{context::UiContext, icon::IconName},
        theme::{ControlSize, Theme},
    };

    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "tint-btn",
            LogicalSize::new(px(160.0), px(80.0)),
            ScaleFactor::new(1.25),
        )
        .expect("win");
    let theme = Theme::dark();
    let nodes = {
        let mut ctx = UiContext::new(app.window_mut(wid).unwrap(), Arc::clone(&theme));
        let root = ctx.root();
        ctx.set_layout_style(root, LayoutStyle::default().fill());
        IconButton::new(IconName::SquareSplitHorizontal, "Split")
            .size(ControlSize::Xs)
            .style(IconButtonStyle::TintOnly)
            .mount_with_nodes(&mut ctx, root, || {})
    };
    app.step_window(wid, 16.0).unwrap();
    {
        let w = app.window(wid).unwrap();
        let vis = w.visual_style(nodes.button).unwrap();
        assert!(vis.background.is_transparent());
        assert_eq!(vis.border.width.0, 0.0);
        assert_eq!(w.display_list().quads.len(), 0);
    }

    let center = app
        .window(wid)
        .unwrap()
        .node_rect(nodes.button)
        .unwrap()
        .center();
    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: center,
            modifiers: Modifiers::empty(),
        },
    );
    let hover_frame = app.step_window(wid, 16.0).unwrap();
    assert!(hover_frame.motion_only_update);
    assert!(!hover_frame.did_layout);
    assert!(!hover_frame.did_paint);

    app.step_window(wid, 200.0).unwrap();
    let hovered_slot = app.window(wid).unwrap().gpu_motion_slot(nodes.icon);
    let exp_hover = theme.palette.text_primary.to_premul_linear();
    for (actual, expected) in hovered_slot.color_override.iter().zip(exp_hover.iter()) {
        assert!((actual - expected).abs() <= 0.02);
    }

    let custom_hover = Color::hex(0x66D2FF);
    let updated_spec = IconButton::new(IconName::SquareSplitHorizontal, "Split")
        .size(ControlSize::Xs)
        .style(IconButtonStyle::TintOnly)
        .tint_colors(IconTintColors {
            rest: Color::hex(0x56E0AA),
            hover: custom_hover,
            pressed: custom_hover.with_opacity(0.75),
        });
    updated_spec.apply_in_place(app.window_mut(wid).unwrap(), &theme, nodes);
    app.step_window(wid, 16.0).unwrap();
    let hovered_after = app.window(wid).unwrap().gpu_motion_slot(nodes.icon);
    let exp_custom = custom_hover.to_premul_linear();
    for (actual, expected) in hovered_after.color_override.iter().zip(exp_custom.iter()) {
        assert!((actual - expected).abs() <= 0.02);
    }

    app.inject_input(wid, InputKind::PointerLeave);
    app.step_window(wid, 250.0).unwrap();
    let rest_spec = IconButton::new(IconName::SquareSplitHorizontal, "Split")
        .size(ControlSize::Xs)
        .style(IconButtonStyle::TintOnly)
        .active(true);
    rest_spec.apply_in_place(app.window_mut(wid).unwrap(), &theme, nodes);
    app.step_window(wid, 16.0).unwrap();
    let rest_slot = app.window(wid).unwrap().gpu_motion_slot(nodes.icon);
    assert_eq!(rest_slot.params[1], 0.0);
    assert_eq!(
        app.window(wid)
            .unwrap()
            .image_content(nodes.icon)
            .unwrap()
            .tint,
        theme.palette.accent
    );
}

#[test]
fn rich_dynamic_tooltip_zero_unhovered_cost_live_updates_and_paint_only_recolor() {
    use std::{
        cell::RefCell,
        rc::Rc,
        sync::atomic::{AtomicUsize, Ordering},
    };

    use smol_str::SmolStr;

    use crate::{
        kit::context::UiContext, text::shaper::TextSpan, theme::Theme, tooltip::TooltipContent,
    };

    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "rich-dyn-tip",
            LogicalSize::new(px(280.0), px(140.0)),
            ScaleFactor::ONE,
        )
        .expect("win");

    let build_calls = Rc::new(AtomicUsize::new(0));
    let state: Rc<RefCell<Option<(SmolStr, Color)>>> = Rc::new(RefCell::new(Some((
        SmolStr::new_static("Line1: 100.00\nLine2: +1.50"),
        Color::hex(0x46C98E),
    ))));

    let anchor = {
        let mut ctx = UiContext::new(app.window_mut(wid).unwrap(), Theme::dark());
        let root = ctx.root();
        ctx.set_layout_style(root, LayoutStyle::default().fill());
        let box_node = ctx.mount_box_plain(
            root,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(100.0), px(12.0))
                .size(px(80.0), px(22.0)),
        );
        let calls = Rc::clone(&build_calls);
        let st = Rc::clone(&state);
        ctx.set_dynamic_tooltip(box_node, move || {
            calls.fetch_add(1, Ordering::Relaxed);
            let guard = st.borrow();
            let (text, col) = guard.as_ref()?;
            let line1_end = text.find('\n').unwrap_or(text.len());
            let spans = vec![TextSpan {
                start: 7,
                end: line1_end,
                color: Some(*col),
                font_weight: None,
                font_slant: None,
                underline: None,
            }];
            Some(TooltipContent::rich(text.clone(), spans).with_tabular_nums(true))
        });
        box_node
    };
    app.step_window(wid, 16.0).unwrap();

    for _ in 0..10 {
        app.window_mut(wid).unwrap().refresh_active_tooltip();
    }
    assert_eq!(build_calls.load(Ordering::Relaxed), 0);

    let pt = app.window(wid).unwrap().node_rect(anchor).unwrap().center();
    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: pt,
            modifiers: Modifiers::empty(),
        },
    );
    app.step_window(wid, 16.0).unwrap();
    app.step_window(wid, 200.0).unwrap();
    assert_eq!(app.window(wid).unwrap().active_tooltip(), None);
    assert_eq!(build_calls.load(Ordering::Relaxed), 0);

    app.step_window(wid, 260.0).unwrap();
    let (active_anchor, tip_root) = app
        .window(wid)
        .unwrap()
        .active_tooltip()
        .expect("dynamic tooltip visible after dwell");
    assert_eq!(active_anchor, anchor);
    assert_eq!(build_calls.load(Ordering::Relaxed), 1);

    let tip_label = app
        .window(wid)
        .unwrap()
        .active_tooltip_label()
        .expect("tooltip label");
    {
        let w = app.window(wid).unwrap();
        let tc = w.text_content(tip_label).expect("tooltip text content");
        assert_eq!(tc.text.as_str(), "Line1: 100.00\nLine2: +1.50");
        assert_eq!(tc.spans.len(), 1);
        assert_eq!(tc.spans[0].start, 7);
        assert_eq!(tc.spans[0].end, 13);
        assert_eq!(tc.spans[0].color, Some(Color::hex(0x46C98E)));
        assert!(tc.style_override.as_ref().is_some_and(|s| s.tabular_nums));
        assert_eq!(w.a11y_label(tip_root), Some("Line1: 100.00\nLine2: +1.50"));
    }

    state.borrow_mut().as_mut().unwrap().1 = Color::hex(0xEF6E78);
    app.window_mut(wid).unwrap().refresh_active_tooltip();
    let recolor_frame = app.step_window(wid, 16.0).unwrap();
    assert!(!recolor_frame.did_layout);
    assert!(recolor_frame.did_paint);
    {
        let w = app.window(wid).unwrap();
        let tc = w.text_content(tip_label).expect("recolored text");
        assert_eq!(tc.spans[0].color, Some(Color::hex(0xEF6E78)));
    }

    *state.borrow_mut() = Some((
        SmolStr::new_static("Line1: 999,999.99\nLine2: +12,345.67"),
        Color::hex(0x46C98E),
    ));
    app.window_mut(wid).unwrap().refresh_active_tooltip();
    let grow_frame = app.step_window(wid, 16.0).unwrap();
    assert!(grow_frame.did_layout);
    {
        let w = app.window(wid).unwrap();
        let tc = w.text_content(tip_label).expect("updated text");
        assert_eq!(tc.text.as_str(), "Line1: 999,999.99\nLine2: +12,345.67");
        assert_eq!(tc.spans[0].color, Some(Color::hex(0x46C98E)));
        assert_eq!(
            w.a11y_label(tip_root),
            Some("Line1: 999,999.99\nLine2: +12,345.67")
        );
        let tr = w.node_rect(tip_root).unwrap();
        assert!(tr.origin.x.0 >= 5.5);
        assert!(tr.origin.x.0 + tr.size.width.0 <= 280.0 - 5.5);
    }

    *state.borrow_mut() = None;
    app.window_mut(wid).unwrap().refresh_active_tooltip();
    assert_eq!(app.window(wid).unwrap().active_tooltip(), None);
}

#[test]
fn hide_overflow_children_single_pass_monotonic_no_oscillation_and_tooltip_dismiss() {
    use crate::{
        headless::dump_dom_nodes, kit::context::UiContext, math::LogicalEdges, theme::Theme,
    };

    for scale in [1.0f32, 1.5f32] {
        let mut app = HeadlessApp::new(HeadlessBackend::Auto);
        let wid = app
            .create_window(
                "overflow-hide",
                LogicalSize::new(px(420.0), px(60.0)),
                ScaleFactor::new(scale),
            )
            .expect("win");

        let (strip, items, right_fixed) = {
            let mut ctx = UiContext::new(app.window_mut(wid).unwrap(), Theme::dark());
            let root = ctx.root();
            ctx.set_layout_style(
                root,
                LayoutStyle::default()
                    .fill()
                    .row()
                    .align_center()
                    .gap(px(8.0), px(0.0))
                    .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                    .overflow_hidden(),
            );
            let strip = ctx.mount_box_plain(
                root,
                LayoutStyle::default()
                    .row()
                    .flex_grow(1.0)
                    .flex_shrink(1.0)
                    .flex_basis(px(0.0))
                    .min_width(px(0.0))
                    .height(px(24.0))
                    .align_center()
                    .gap(px(10.0), px(0.0))
                    .hide_overflow_children(),
            );
            let widths = [80.0f32, 70.0, 90.0, 30.0];
            let mut items = Vec::new();
            for (idx, w) in widths.into_iter().enumerate() {
                let item = ctx.mount_box_plain(
                    strip,
                    LayoutStyle::default()
                        .row()
                        .size(px(w), px(20.0))
                        .flex_shrink(0.0)
                        .align_center(),
                );
                ctx.set_tooltip(item, format!("Item {idx}"));
                ctx.set_a11y(item, Role::GenericContainer, format!("Item {idx}"), None);
                items.push(item);
            }
            let right = ctx.mount_box_plain(
                root,
                LayoutStyle::default()
                    .size(px(80.0), px(24.0))
                    .flex_shrink(0.0),
            );
            (strip, items, right)
        };

        app.step_window(wid, 16.0).unwrap();
        let vis_mask = |app: &HeadlessApp| -> Vec<bool> {
            let dump = dump_dom_nodes(app.window(wid).unwrap());
            items
                .iter()
                .map(|id| dump.iter().find(|n| n.id == *id).is_some_and(|n| n.visible))
                .collect()
        };

        assert_eq!(vis_mask(&app), vec![true, true, true, true]);
        for _ in 0..5 {
            assert!(app.step_window(wid, 16.0).unwrap().idle);
        }

        let item2_pt = app
            .window(wid)
            .unwrap()
            .node_rect(items[2])
            .unwrap()
            .center();
        app.inject_input(
            wid,
            InputKind::PointerMove {
                position: item2_pt,
                modifiers: Modifiers::empty(),
            },
        );
        app.step_window(wid, 16.0).unwrap();
        app.step_window(wid, 460.0).unwrap();
        assert_eq!(
            app.window(wid).unwrap().active_tooltip().map(|(a, _)| a),
            Some(items[2])
        );

        app.resize_window(
            wid,
            LogicalSize::new(px(310.0), px(60.0)),
            ScaleFactor::new(scale),
        );
        app.step_window(wid, 16.0).unwrap();
        assert_eq!(vis_mask(&app), vec![true, true, false, false]);
        assert_eq!(app.window(wid).unwrap().active_tooltip(), None);
        app.step_window(wid, 16.0).unwrap();
        for _ in 0..5 {
            assert!(app.step_window(wid, 16.0).unwrap().idle);
        }

        let strip_r = app.window(wid).unwrap().node_rect(strip).unwrap();
        for &id in &items[..2] {
            let r = app.window(wid).unwrap().node_rect(id).unwrap();
            assert!(
                r.origin.x.0 + r.size.width.0 <= strip_r.origin.x.0 + strip_r.size.width.0 + 1.0
            );
        }
        assert!(
            dump_dom_nodes(app.window(wid).unwrap())
                .iter()
                .find(|n| n.id == right_fixed)
                .is_some_and(|n| n.visible)
        );

        app.resize_window(
            wid,
            LogicalSize::new(px(140.0), px(60.0)),
            ScaleFactor::new(scale),
        );
        app.step_window(wid, 16.0).unwrap();
        assert_eq!(vis_mask(&app), vec![false, false, false, false]);
        for _ in 0..5 {
            assert!(app.step_window(wid, 16.0).unwrap().idle);
        }
        assert!(
            dump_dom_nodes(app.window(wid).unwrap())
                .iter()
                .find(|n| n.id == right_fixed)
                .is_some_and(|n| n.visible)
        );

        app.resize_window(
            wid,
            LogicalSize::new(px(420.0), px(60.0)),
            ScaleFactor::new(scale),
        );
        app.step_window(wid, 16.0).unwrap();
        assert_eq!(vis_mask(&app), vec![true, true, true, true]);
    }
}

#[test]
fn app_layout_and_scene_remaining_edge_branches_covered() {
    use crate::{
        animation::{Easing, MotionTable, PropertyKind, RepeatMode},
        app::App,
        chart::{ActiveBarGlow, ActiveBarGlowShape, ChartContent},
        error::RenderError,
        headless::{RenderStats, RgbaImage},
        math::{LogicalPoint, LogicalSize, ScaleFactor, px},
        render::types::RendererBackend,
        resources::{DecodedImage, ImageContent, ResourceId},
        scene::{BatchPlan, DisplayList, TexQuad, TexSource},
        style::{LayoutStyle, NodeStateStyle, StateStyleTarget, VisualStyle},
        text::{
            atlas::GlyphAtlas,
            edit::TextEditor,
            shaper::{TextContent, TextShaper, TextSpan},
        },
        tree::{ChartNodeId, FocusPolicy, ImageNodeId, TextNodeId, WindowId},
    };

    struct FailBackend {
        fail_motion: bool,
    }
    impl RendererBackend for FailBackend {
        fn backend_name(&self) -> &'static str {
            "fail"
        }
        fn completed_fence(&self) -> u64 {
            0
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
                Err(RenderError::Surface("fail frame".into()))
            }
        }
        fn render_motion_only(
            &mut self,
            _dl: &DisplayList,
            _motion: &MotionTable,
            _atlas: &mut GlyphAtlas,
        ) -> Result<RenderStats, RenderError> {
            Err(RenderError::Surface("fail motion".into()))
        }
        fn readback(&mut self) -> Result<RgbaImage, RenderError> {
            Err(RenderError::Readback("fail".into()))
        }
    }

    let mut app = App::new();
    assert!(!app.flush_window_layout(WindowId::new(999_999, 1)));
    let wid = app.create_window(
        "edges",
        LogicalSize::new(px(240.0), px(160.0)),
        ScaleFactor::ONE,
    );
    let (node, dead, ed) = {
        let w = app.window_mut(wid).unwrap();
        let root = w.root();
        let dead = w
            .create_box(root, LayoutStyle::default(), VisualStyle::default())
            .unwrap();
        w.remove_node(dead);

        let node = w
            .create_box(
                root,
                LayoutStyle::default().size(px(40.0), px(40.0)),
                VisualStyle::default().with_radius(px(20.0)),
            )
            .unwrap();

        let _ = w.animate_scalar_phase_locked(
            None,
            PropertyKind::Opacity,
            0.0,
            1.0,
            1.0,
            Easing::Linear,
        );
        let _ = w.animate_color(
            None,
            PropertyKind::Fill,
            Color::BLACK,
            Color::WHITE,
            0.2,
            Easing::Linear,
            RepeatMode::Once,
            0.0,
        );
        assert!(!w.set_motion_scalar(dead, PropertyKind::TranslateX, 1.0));
        assert!(w.set_motion_scalar(node, PropertyKind::TranslateX, 2.0));
        assert!(!w.set_motion_scalar(node, PropertyKind::TranslateX, 2.0));
        assert!(w.clear_motion_property(node, PropertyKind::TranslateX));
        assert!(!w.clear_motion_property(node, PropertyKind::TranslateX));
        w.cancel_node_animations(node);

        let txt = w
            .create_text(
                root,
                TextNodeId(7001),
                LayoutStyle::default().size(px(60.0), px(20.0)),
                VisualStyle::default(),
                TextContent::plain("abc"),
            )
            .unwrap();
        w.update_text_spans_paint_only(txt, vec![]);
        w.update_text_spans_paint_only(
            txt,
            vec![TextSpan {
                start: 0,
                end: 3,
                color: Some(Color::WHITE),
                font_weight: None,
                font_slant: None,
                underline: None,
            }],
        );
        w.update_text_spans_paint_only(node, vec![]);

        let st_hover = NodeStateStyle::default().with_hover(StateStyleTarget {
            fill: Some(Color::WHITE),
            ..Default::default()
        });
        w.set_state_style(node, st_hover.clone());
        w.set_state_style(node, st_hover);

        let col_clip = w
            .create_box(
                root,
                LayoutStyle::default()
                    .column()
                    .size(px(80.0), px(30.0))
                    .hide_overflow_children(),
                VisualStyle::default(),
            )
            .unwrap();
        let _ = w.create_box(
            col_clip,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let _ = w.create_box(
            col_clip,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .size(px(10.0), px(10.0)),
            VisualStyle::default(),
        );
        let _ = w.create_box(
            col_clip,
            LayoutStyle::default().size(px(40.0), px(20.0)),
            VisualStyle::default(),
        );
        let _ = w.create_box(
            col_clip,
            LayoutStyle::default().size(px(40.0), px(20.0)),
            VisualStyle::default(),
        );

        let zero_parent = w
            .create_box(
                root,
                LayoutStyle::default().size(px(0.0), px(0.0)),
                VisualStyle::default(),
            )
            .unwrap();
        let img_a = Arc::new(DecodedImage::from_linear_premul_srgba8(
            4,
            4,
            Bytes::from(vec![255u8; 4 * 4 * 4]),
        ));
        let img_b = Arc::new(DecodedImage::from_linear_premul_srgba8(
            4,
            4,
            Bytes::from(vec![255u8; 4 * 4 * 4]),
        ));
        let _ = w.create_image(
            zero_parent,
            ImageNodeId(7002),
            LayoutStyle::default().size(px(4.0), px(4.0)),
            VisualStyle::default(),
            ImageContent::new(ResourceId(7701), Arc::clone(&img_a)),
        );
        let _ = w.create_image(
            root,
            ImageNodeId(7003),
            LayoutStyle::default().size(px(12.0), px(12.0)),
            VisualStyle::default(),
            ImageContent::new(ResourceId(7702), img_a),
        );
        let _ = w.create_image(
            root,
            ImageNodeId(7004),
            LayoutStyle::default().size(px(12.0), px(12.0)),
            VisualStyle::default(),
            ImageContent::new(ResourceId(7702), img_b),
        );
        let orphan_img = w
            .create_image(
                root,
                ImageNodeId(7005),
                LayoutStyle::default().size(px(12.0), px(12.0)),
                VisualStyle::default(),
                ImageContent::new(
                    ResourceId(7703),
                    Arc::new(DecodedImage::from_linear_premul_srgba8(
                        2,
                        2,
                        Bytes::from(vec![255u8; 16]),
                    )),
                ),
            )
            .unwrap();
        w.images_mut().remove(&orphan_img);

        let mut glow_only = ChartContent::new();
        glow_only.push_active_glow(ActiveBarGlow {
            shape: ActiveBarGlowShape::SegmentTip {
                tip: LogicalPoint::new(px(10.0), px(10.0)),
                tip_radius: 2.0,
                stroke_width: 1.0,
                seg1_start: None,
                seg2_start: None,
            },
            color: Color::WHITE,
            inner_sigma: 2.0,
            outer_sigma: 6.0,
            inner_alpha: 0.5,
            outer_alpha: 0.3,
        });
        let _ = w.create_chart(
            root,
            ChartNodeId(7006),
            LayoutStyle::default().size(px(40.0), px(40.0)),
            VisualStyle::default(),
            glow_only,
        );

        let ed = w
            .create_text(
                root,
                TextNodeId(7007),
                LayoutStyle::default().size(px(80.0), px(20.0)),
                VisualStyle::default(),
                TextContent::plain("hi"),
            )
            .unwrap();
        w.set_focus_policy(ed, FocusPolicy::TabStop);
        w.insert_editor(ed, TextEditor::new());
        w.focus_node(ed, true);
        assert!(w.interaction().pointer_capture_cursor().is_none());
        let _ = w.interaction().last_pointer_pos();
        (node, dead, ed)
    };
    let _ = dead;

    let mut sh = TextShaper::new();
    {
        let w = app.window_mut(wid).unwrap();
        w.flush_layout(&mut sh);
        w.capture_pointer(node);
        w.release_pointer(node);
        let _ = w.flush_layout(&mut sh);
    }

    let mut fail_frame = FailBackend { fail_motion: false };
    assert!(
        app.step_window_with(wid, 0.016, 0.016, &mut fail_frame)
            .is_err()
    );

    let mut fail_motion = FailBackend { fail_motion: true };
    app.step_window_with(wid, 0.032, 0.016, &mut fail_motion)
        .unwrap();
    {
        let w = app.window_mut(wid).unwrap();
        w.handle_input(&InputKind::PointerMove {
            position: LogicalPoint::new(px(10.0), px(10.0)),
            modifiers: Modifiers::empty(),
        });
        w.reconcile_interactive_states();
        w.set_state_style(node, NodeStateStyle::default());
        let _ = w.set_motion_scalar(node, PropertyKind::TranslateX, 3.0);
        let _ = ed;
    }
    let _ = app.step_window_with(wid, 0.700, 0.668, &mut fail_motion);
    app.window_mut(wid)
        .unwrap()
        .set_motion_scalar(node, PropertyKind::TranslateX, 6.0);
    assert!(
        app.step_window_with(wid, 0.716, 0.016, &mut fail_motion)
            .is_err()
    );

    let mut dl = DisplayList::default();
    dl.reset([64, 64], Color::BLACK);
    dl.emit_tex_quad(
        TexQuad {
            rect: [0.0, 0.0, 0.0, 0.0],
            uv: [0.0, 0.0, 1.0, 1.0],
            color: [1.0; 4],
            radii: [0.0; 4],
            meta: [0, 0, TexQuad::MODE_IMAGE, 0],
        },
        TexSource::Atlas(0),
    );
    let mut bp = BatchPlan::default();
    bp.rebuild(&dl, None);

    let mut happ = HeadlessApp::new(HeadlessBackend::Auto);
    let hwid = happ
        .create_window(
            "app-tooltip-lib-cov",
            LogicalSize::new(px(320.0), px(240.0)),
            ScaleFactor::ONE,
        )
        .unwrap();
    let dyn_tip: std::rc::Rc<std::cell::RefCell<Option<crate::tooltip::TooltipContent>>> =
        std::rc::Rc::new(std::cell::RefCell::new(Some(
            crate::tooltip::TooltipContent::plain("D1"),
        )));
    let (hnode, tip1, tip2, tip_dyn, mover, hdead, dirty_rm) = {
        let w = happ.window_mut(hwid).unwrap();
        let r = w.root();
        let hdead = w
            .create_box(r, LayoutStyle::default(), VisualStyle::default())
            .unwrap();
        w.remove_node(hdead);
        w.set_tooltip_content(hdead, Some(crate::tooltip::TooltipContent::plain("dead")));

        let hnode = w
            .create_box(
                r,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(10.0), px(10.0))
                    .size(px(40.0), px(30.0)),
                VisualStyle::default().with_background(Color::hex(0x223344)),
            )
            .unwrap();
        w.set_state_style(
            hnode,
            NodeStateStyle::default().with_hover(StateStyleTarget {
                fill: Some(Color::WHITE),
                ..Default::default()
            }),
        );
        let _ = w.animate_scalar_phase_locked(
            Some(hnode),
            PropertyKind::Opacity,
            0.5,
            1.0,
            1.0,
            Easing::Linear,
        );
        let _ = w.animate_color(
            Some(hnode),
            PropertyKind::BorderColor,
            Color::BLACK,
            Color::WHITE,
            0.2,
            Easing::Linear,
            RepeatMode::Once,
            0.0,
        );
        w.cancel_node_animations(hnode);

        let tip1 = w
            .create_box(
                r,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(10.0), px(60.0))
                    .size(px(60.0), px(30.0)),
                VisualStyle::default(),
            )
            .unwrap();
        let tip2 = w
            .create_box(
                r,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(90.0), px(60.0))
                    .size(px(60.0), px(30.0)),
                VisualStyle::default(),
            )
            .unwrap();
        let tip_dyn = w
            .create_box(
                r,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(170.0), px(60.0))
                    .size(px(60.0), px(30.0)),
                VisualStyle::default(),
            )
            .unwrap();
        w.set_tooltip(tip1, Some(smol_str::SmolStr::new_static("T1")));
        w.set_tooltip(tip2, Some(smol_str::SmolStr::new_static("T2")));
        let dt = std::rc::Rc::clone(&dyn_tip);
        w.set_dynamic_tooltip(tip_dyn, move || dt.borrow().clone());

        let mover = w
            .create_box(
                r,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(10.0), px(150.0))
                    .size(px(40.0), px(30.0)),
                VisualStyle::default().with_background(Color::hex(0x334455)),
            )
            .unwrap();
        let dirty_rm = w
            .create_box(
                r,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(260.0), px(150.0))
                    .size(px(20.0), px(20.0)),
                VisualStyle::default(),
            )
            .unwrap();
        (hnode, tip1, tip2, tip_dyn, mover, hdead, dirty_rm)
    };
    let _ = hdead;
    happ.step_window(hwid, 16.0).unwrap();

    happ.inject_input(
        hwid,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(20.0), px(20.0)),
            modifiers: Modifiers::empty(),
        },
    );
    happ.step_window(hwid, 16.0).unwrap();
    {
        let w = happ.window_mut(hwid).unwrap();
        w.set_state_style(hnode, NodeStateStyle::default());
        w.mark_paint_dirty(dirty_rm);
        w.remove_node(dirty_rm);
        w.mark_paint_dirty(hnode);
    }
    happ.step_window(hwid, 16.0).unwrap();

    happ.inject_input(
        hwid,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(70.0), px(165.0)),
            modifiers: Modifiers::empty(),
        },
    );
    {
        let w = happ.window_mut(hwid).unwrap();
        let _ = w.animate_scalar(
            Some(mover),
            PropertyKind::TranslateX,
            0.0,
            60.0,
            TransitionCurve::Timed {
                duration_s: 0.05,
                easing: Easing::Linear,
                repeat: RepeatMode::Once,
            },
            0.0,
        );
    }
    happ.step_window(hwid, 16.0).unwrap();
    happ.step_window(hwid, 60.0).unwrap();

    happ.inject_input(
        hwid,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(30.0), px(75.0)),
            modifiers: Modifiers::empty(),
        },
    );
    happ.inject_input(
        hwid,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(110.0), px(75.0)),
            modifiers: Modifiers::empty(),
        },
    );
    happ.step_window(hwid, 500.0).unwrap();
    let (_, tip2_root) = happ
        .window(hwid)
        .unwrap()
        .active_tooltip()
        .expect("t2 visible");
    {
        let w = happ.window_mut(hwid).unwrap();
        w.refresh_active_tooltip();
        assert!(w.resolve_tooltip(hnode).is_none());
        let dis_child = w
            .create_box(
                tip1,
                LayoutStyle::default().size(px(20.0), px(20.0)),
                VisualStyle::default(),
            )
            .unwrap();
        let _ = w.set_inherited_patch(
            dis_child,
            InheritedPatch {
                enabled: InheritValue::Value(false),
                ..Default::default()
            },
        );
        let hide_child = w
            .create_box(
                tip2,
                LayoutStyle::default().size(px(20.0), px(20.0)),
                VisualStyle::default(),
            )
            .unwrap();
        let _ = (dis_child, hide_child);
    }
    happ.step_window(hwid, 16.0).unwrap();
    happ.window_mut(hwid).unwrap().remove_node(tip2_root);
    assert!(happ.window(hwid).unwrap().active_tooltip().is_none());
    happ.step_window(hwid, 400.0).unwrap();

    happ.inject_input(
        hwid,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(15.0), px(65.0)),
            modifiers: Modifiers::empty(),
        },
    );
    happ.step_window(hwid, 500.0).unwrap();
    let (_, tip_root) = happ
        .window(hwid)
        .unwrap()
        .active_tooltip()
        .expect("t1 visible");
    {
        let w = happ.window_mut(hwid).unwrap();
        let st = crate::tooltip::TooltipStyle {
            font_size: px(13.0),
            ..Default::default()
        };
        w.set_tooltip_style(st);
        w.set_tooltip_content(tip1, Some(crate::tooltip::TooltipContent::plain("T1")));
        w.set_pointer_transparent(tip_root, false);
        let _ = w.set_inherited_patch(
            tip_root,
            InheritedPatch {
                pointer_events: InheritValue::Value(true),
                ..Default::default()
            },
        );
    }
    happ.step_window(hwid, 16.0).unwrap();
    let tip_r = happ.window(hwid).unwrap().node_rect(tip_root).unwrap();
    happ.inject_input(
        hwid,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(tip_r.origin.x.0 + 4.0), px(tip_r.origin.y.0 + 4.0)),
            modifiers: Modifiers::empty(),
        },
    );
    happ.step_window(hwid, 400.0).unwrap();

    happ.inject_input(
        hwid,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(95.0), px(65.0)),
            modifiers: Modifiers::empty(),
        },
    );
    happ.step_window(hwid, 500.0).unwrap();
    assert!(happ.window(hwid).unwrap().active_tooltip().is_some());
    {
        let w = happ.window_mut(hwid).unwrap();
        let hide_child = w.first_child(tip2).unwrap();
        let _ = w.set_layout_style(hide_child, LayoutStyle::default().display_none());
    }
    happ.step_window(hwid, 16.0).unwrap();

    *dyn_tip.borrow_mut() = None;
    happ.inject_input(
        hwid,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(190.0), px(75.0)),
            modifiers: Modifiers::empty(),
        },
    );
    assert!(happ.window(hwid).unwrap().active_tooltip().is_none());

    happ.step_window(hwid, 400.0).unwrap();
    *dyn_tip.borrow_mut() = Some(crate::tooltip::TooltipContent::plain("D1"));
    happ.inject_input(
        hwid,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(190.0), px(75.0)),
            modifiers: Modifiers::empty(),
        },
    );
    happ.step_window(hwid, 500.0).unwrap();
    assert!(happ.window(hwid).unwrap().active_tooltip().is_some());
    *dyn_tip.borrow_mut() = Some(crate::tooltip::TooltipContent::plain("D1-updated"));
    happ.inject_input(
        hwid,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(192.0), px(75.0)),
            modifiers: Modifiers::empty(),
        },
    );
    assert!(happ.window(hwid).unwrap().active_tooltip().is_some());
    *dyn_tip.borrow_mut() = None;
    happ.inject_input(
        hwid,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(194.0), px(75.0)),
            modifiers: Modifiers::empty(),
        },
    );
    assert!(happ.window(hwid).unwrap().active_tooltip().is_none());

    happ.step_window(hwid, 400.0).unwrap();
    happ.inject_input(
        hwid,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(190.0), px(75.0)),
            modifiers: Modifiers::empty(),
        },
    );
    happ.step_window(hwid, 500.0).unwrap();
    assert!(happ.window(hwid).unwrap().active_tooltip().is_none());

    *dyn_tip.borrow_mut() = Some(crate::tooltip::TooltipContent::plain("D2"));
    happ.inject_input(
        hwid,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(110.0), px(75.0)),
            modifiers: Modifiers::empty(),
        },
    );
    happ.step_window(hwid, 500.0).unwrap();
    assert!(happ.window(hwid).unwrap().active_tooltip().is_some());

    happ.inject_input(
        hwid,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(300.0), px(10.0)),
            modifiers: Modifiers::empty(),
        },
    );
    happ.step_window(hwid, 50.0).unwrap();
    *dyn_tip.borrow_mut() = None;
    happ.inject_input(
        hwid,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(190.0), px(75.0)),
            modifiers: Modifiers::empty(),
        },
    );
    assert!(happ.window(hwid).unwrap().active_tooltip().is_none());
    *dyn_tip.borrow_mut() = Some(crate::tooltip::TooltipContent::plain("DWarm"));
    happ.inject_input(
        hwid,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(192.0), px(75.0)),
            modifiers: Modifiers::empty(),
        },
    );
    assert!(happ.window(hwid).unwrap().active_tooltip().is_some());

    {
        let w = happ.window_mut(hwid).unwrap();
        let _ = w.set_layout_style(tip_dyn, LayoutStyle::default().display_none());
    }
    happ.step_window(hwid, 16.0).unwrap();
    assert!(happ.window(hwid).unwrap().active_tooltip().is_none());

    {
        let w = happ.window_mut(hwid).unwrap();
        let _ = w.set_layout_style(
            tip_dyn,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(170.0), px(60.0))
                .size(px(60.0), px(30.0)),
        );
    }
    happ.step_window(hwid, 16.0).unwrap();
    {
        let w = happ.window_mut(hwid).unwrap();
        w.handle_input(&InputKind::PointerMove {
            position: LogicalPoint::new(px(190.0), px(75.0)),
            modifiers: Modifiers::empty(),
        });
        w.remove_node(tip_dyn);
        w.handle_input(&InputKind::PointerMove {
            position: LogicalPoint::new(px(110.0), px(75.0)),
            modifiers: Modifiers::empty(),
        });
        w.clear_tooltip(tip2);
        w.set_tooltip(tip2, Some(smol_str::SmolStr::new_static("T2")));
        w.handle_input(&InputKind::PointerMove {
            position: LogicalPoint::new(px(111.0), px(75.0)),
            modifiers: Modifiers::empty(),
        });
    }
    happ.step_window(hwid, 500.0).unwrap();
    {
        let w = happ.window_mut(hwid).unwrap();
        assert!(w.active_tooltip().is_some());
        w.set_tooltip(tip2, Some(smol_str::SmolStr::new_static("T2-changed")));
        assert!(w.active_tooltip().is_some());
        w.clear_tooltip(tip2);
        assert!(w.active_tooltip().is_none());
        w.set_tooltip(tip2, Some(smol_str::SmolStr::new_static("T2-again")));
        w.handle_input(&InputKind::PointerMove {
            position: LogicalPoint::new(px(112.0), px(75.0)),
            modifiers: Modifiers::empty(),
        });
    }
    happ.step_window(hwid, 500.0).unwrap();
    {
        let w = happ.window_mut(hwid).unwrap();
        let _ = w.set_layout_style(tip2, LayoutStyle::default().display_none());
        w.refresh_active_tooltip();
        assert!(w.active_tooltip().is_none());
    }
    let _ = tip1;
}

#[test]
fn damage_state_three_state_and_damage_loss_fixes_covered() {
    use std::collections::VecDeque;

    let d_empty = DamageState::Empty;
    let d_part = DamageState::Partial([10.4, 20.2, 30.1, 40.3]);
    let d_full = DamageState::Full;
    let d_copy = d_part;
    assert_eq!(d_copy, d_part);
    assert_ne!(d_empty, d_full);
    assert!(!format!("{d_empty:?}{d_part:?}{d_full:?}").is_empty());

    assert_eq!(clamp_damage(None, [100, 100]), DamageState::Empty);
    assert_eq!(
        clamp_damage(Some([200.0, 200.0, 20.0, 20.0]), [100, 100]),
        DamageState::Empty
    );
    assert_eq!(
        clamp_damage(Some([10.0, 20.0, 30.0, 40.0]), [100, 100]),
        DamageState::Partial([10.0, 20.0, 30.0, 40.0])
    );

    assert_eq!(
        quantize_damage_px(DamageState::Empty, [100, 100]),
        RenderDamage::Empty
    );
    assert_eq!(
        quantize_damage_px(DamageState::Full, [100, 100]),
        RenderDamage::Full
    );
    assert_eq!(
        quantize_damage_px(DamageState::Partial([0.0, 0.0, 100.0, 100.0]), [100, 100]),
        RenderDamage::Full
    );
    assert_eq!(
        quantize_damage_px(DamageState::Partial([100.0, 100.0, 0.0, 0.0]), [100, 100]),
        RenderDamage::Empty
    );
    assert_eq!(
        quantize_damage_px(d_part, [100, 100]),
        RenderDamage::Partial([10, 20, 31, 41])
    );

    struct RecBackend {
        pending: RenderDamage,
        recorded: Vec<RenderDamage>,
        skips: VecDeque<bool>,
        fence: u64,
    }
    impl RendererBackend for RecBackend {
        fn backend_name(&self) -> &'static str {
            "rec"
        }
        fn completed_fence(&self) -> u64 {
            self.fence
        }
        fn set_frame_damage(&mut self, damage: RenderDamage) {
            self.pending = damage;
        }
        fn render_frame(
            &mut self,
            _dl: &DisplayList,
            _motion: &MotionTable,
            _atlas: &mut GlyphAtlas,
        ) -> Result<RenderStats, RenderError> {
            self.recorded.push(self.pending);
            self.fence += 1;
            let skipped = self.skips.pop_front().unwrap_or(false);
            Ok(RenderStats {
                backend_name: "rec",
                skipped,
                ..Default::default()
            })
        }
        fn render_motion_only(
            &mut self,
            _dl: &DisplayList,
            _motion: &MotionTable,
            _atlas: &mut GlyphAtlas,
        ) -> Result<RenderStats, RenderError> {
            self.recorded.push(self.pending);
            self.fence += 1;
            let skipped = self.skips.pop_front().unwrap_or(false);
            Ok(RenderStats {
                backend_name: "rec",
                skipped,
                ..Default::default()
            })
        }
        fn readback(&mut self) -> Result<RgbaImage, RenderError> {
            Err(RenderError::Readback("rec".into()))
        }
    }

    let mut app = App::new();
    let wid = app.create_window(
        "dmg-fixes",
        LogicalSize::new(px(200.0), px(200.0)),
        ScaleFactor::ONE,
    );
    let (vis_box, off_box) = {
        let w = app.window_mut(wid).unwrap();
        let r = w.root();
        let vis = w
            .create_box(
                r,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(10.0), px(10.0))
                    .size(px(20.0), px(20.0)),
                VisualStyle::default().with_background(Color::WHITE),
            )
            .unwrap();
        let off = w
            .create_box(
                r,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(400.0), px(400.0))
                    .size(px(20.0), px(20.0)),
                VisualStyle::default().with_background(Color::WHITE),
            )
            .unwrap();
        (vis, off)
    };
    let mut rb = RecBackend {
        pending: RenderDamage::Full,
        recorded: Vec::new(),
        skips: VecDeque::new(),
        fence: 0,
    };

    let init = app.step_window_with(wid, 0.016, 0.016, &mut rb).unwrap();
    assert!(init.did_render);
    assert_eq!(rb.recorded.pop(), Some(RenderDamage::Full));

    app.window_mut(wid).unwrap().mark_paint_dirty(off_box);
    let off_out = app.step_window_with(wid, 0.032, 0.016, &mut rb).unwrap();
    assert_eq!(off_out.damage_rect, None);
    assert_eq!(rb.recorded.pop(), Some(RenderDamage::Empty));

    let _ = app
        .window_mut(wid)
        .unwrap()
        .set_layout_style(
            vis_box,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(20.0), px(10.0))
                .size(px(20.0), px(20.0)),
        )
        .unwrap();
    assert!(app.flush_window_layout(wid));
    assert!(app.window(wid).unwrap().tree().dirty.full_paint);
    let post_flush = app.step_window_with(wid, 0.048, 0.016, &mut rb).unwrap();
    assert_eq!(post_flush.damage_rect, Some([0.0, 0.0, 200.0, 200.0]));
    assert_eq!(rb.recorded.pop(), Some(RenderDamage::Full));

    rb.skips.push_back(true);
    app.window_mut(wid).unwrap().mark_paint_dirty(vis_box);
    let skip_struct = app.step_window_with(wid, 0.064, 0.016, &mut rb).unwrap();
    assert!(skip_struct.render_stats.skipped);
    assert!(app.window(wid).unwrap().tree().dirty.full_paint);
    let retry_struct = app.step_window_with(wid, 0.080, 0.016, &mut rb).unwrap();
    assert!(retry_struct.did_render);
    assert_eq!(retry_struct.damage_rect, Some([0.0, 0.0, 200.0, 200.0]));
    assert_eq!(rb.recorded.pop(), Some(RenderDamage::Full));

    app.window_mut(wid)
        .unwrap()
        .set_motion_scalar(vis_box, PropertyKind::Opacity, 0.8);
    let bind_mot = app.step_window_with(wid, 0.096, 0.016, &mut rb).unwrap();
    assert!(bind_mot.did_render);

    rb.skips.push_back(true);
    app.window_mut(wid)
        .unwrap()
        .set_motion_scalar(vis_box, PropertyKind::Opacity, 0.5);
    let skip_mot = app.step_window_with(wid, 0.112, 0.016, &mut rb).unwrap();
    assert!(skip_mot.render_stats.skipped);
    assert!(app.window(wid).unwrap().tree().dirty.full_paint);
    let retry_mot = app.step_window_with(wid, 0.128, 0.016, &mut rb).unwrap();
    assert!(retry_mot.motion_only_update);
    assert!(retry_mot.did_render);
    assert!(!app.window(wid).unwrap().tree().dirty.full_paint);
    assert_eq!(rb.recorded.pop(), Some(RenderDamage::Full));

    rb.skips.push_back(true);
    app.window_mut(wid)
        .unwrap()
        .set_motion_scalar(vis_box, PropertyKind::Opacity, 0.25);
    let skip_mot2 = app.step_window_with(wid, 0.144, 0.016, &mut rb).unwrap();
    assert!(skip_mot2.render_stats.skipped);
    app.window_mut(wid).unwrap().mark_paint_dirty(vis_box);
    let trans_struct = app.step_window_with(wid, 0.160, 0.016, &mut rb).unwrap();
    assert!(!trans_struct.motion_only_update);
    assert_eq!(trans_struct.damage_rect, Some([0.0, 0.0, 200.0, 200.0]));
    assert_eq!(rb.recorded.pop(), Some(RenderDamage::Full));
}

#[test]
fn motion_table_refresh_expands_aa_shadow_focus_ring_chart_glow_and_clip_none_overflow() {
    use crate::{
        animation::AnimationTimeline,
        chart::{GpuChartVertex, TessellatedChart},
        style::{Clip, ShadowStyle},
    };

    let mut app = App::new();
    let wid = app.create_window(
        "motion-bounds",
        LogicalSize::new(px(400.0), px(400.0)),
        ScaleFactor::ONE,
    );
    let (parent_box, shadow_box, empty_node) = {
        let w = app.window_mut(wid).unwrap();
        let r = w.root();
        let parent_box = w
            .create_box(
                r,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(40.0), px(40.0))
                    .size(px(40.0), px(40.0)),
                VisualStyle::default()
                    .with_background(Color::WHITE)
                    .with_focus_ring(FocusRingStyle {
                        width: px(3.0),
                        offset: px(4.0),
                        color: Color::hex(0x38BDF8),
                    }),
            )
            .unwrap();
        let _overflow_child = w
            .create_box(
                parent_box,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(70.0), px(0.0))
                    .size(px(30.0), px(20.0)),
                VisualStyle::default().with_background(Color::hex(0xF43F5E)),
            )
            .unwrap();
        let shadow_box = w
            .create_box(
                r,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(200.0), px(200.0))
                    .size(px(30.0), px(30.0)),
                VisualStyle::default()
                    .with_background(Color::WHITE)
                    .with_shadow(ShadowStyle {
                        color: Color::BLACK,
                        offset: LogicalPoint::new(px(-6.0), px(8.0)),
                        blur: px(10.0),
                        spread: px(2.0),
                    }),
            )
            .unwrap();
        let empty_node = w
            .create_box(
                r,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(300.0), px(300.0))
                    .size(px(0.0), px(0.0)),
                VisualStyle::default(),
            )
            .unwrap();
        let _ = Clip::None;
        (parent_box, shadow_box, empty_node)
    };

    let mut mt = MotionTable::new();
    let (o_parent, i_parent, _) = mt.bind_node_full(
        parent_box,
        0,
        Vec2::ZERO,
        1.0,
        Default::default(),
        true,
        [40.0, 40.0, 40.0, 40.0],
        crate::math::Affine2D::IDENTITY,
        false,
    );
    let (_, i_layer, l_shadow) = mt.bind_node_full(
        shadow_box,
        0,
        Vec2::ZERO,
        1.0,
        Default::default(),
        true,
        [200.0, 200.0, 30.0, 30.0],
        crate::math::Affine2D::IDENTITY,
        true,
    );
    let _ = mt.bind_node_full(
        empty_node,
        0,
        Vec2::ZERO,
        1.0,
        Default::default(),
        true,
        [0.0; 4],
        crate::math::Affine2D::IDENTITY,
        false,
    );

    let mut dl = DisplayList::default();
    dl.reset([400, 400], Color::BLACK);
    let inner_clip = dl.push_clip([30.0, 30.0, 160.0, 160.0], [0.0; 4], i_parent);
    let nested_clip = dl.push_clip([35.0, 35.0, 150.0, 150.0], [0.0; 4], i_parent);
    let _ = (inner_clip, nested_clip);
    dl.emit_quad(EffectQuad::solid(
        [40.0, 40.0, 40.0, 40.0],
        [0.0; 4],
        [1.0; 4],
        0,
        o_parent,
    ));
    dl.emit_quad(EffectQuad {
        rect: [33.0, 33.0, 54.0, 54.0],
        radii: [0.0; 4],
        fills: [[0.0; 4]; 2],
        border_shadow: [[1.0; 4], [0.0; 4]],
        metrics: [3.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        meta: [0, 0, i_parent, 1, 0, 0],
    });
    dl.emit_quad(EffectQuad::solid(
        [110.0, 40.0, 30.0, 20.0],
        [0.0; 4],
        [1.0; 4],
        0,
        i_parent,
    ));
    dl.emit_quad(EffectQuad::solid(
        [250.0, 250.0, 10.0, 10.0],
        [0.0; 4],
        [1.0; 4],
        0,
        i_parent,
    ));
    dl.emit_quad(EffectQuad::solid(
        [0.0, 0.0, 10.0, 10.0],
        [0.0; 4],
        [1.0; 4],
        0,
        0,
    ));
    dl.emit_quad(EffectQuad {
        rect: [200.0, 200.0, 30.0, 30.0],
        radii: [0.0; 4],
        fills: [[1.0; 4], [0.0; 4]],
        border_shadow: [[0.0; 4], [1.0; 4]],
        metrics: [2.0, 10.0, 2.0, 0.0, -6.0, 8.0],
        meta: [0, 0, l_shadow, 1, 0, 0],
    });
    dl.emit_tex_quad(
        TexQuad {
            rect: [120.0, 42.0, 18.0, 16.0],
            uv: [0.0, 0.0, 1.0, 1.0],
            color: [1.0; 4],
            radii: [0.0; 4],
            meta: [0, i_parent, TexQuad::MODE_MASK, 0],
        },
        TexSource::Atlas(0),
    );
    dl.emit_chart(ChartDrawItem {
        clip_id: 0,
        motion_id: i_parent,
        tess: Arc::new(TessellatedChart {
            vertices: vec![
                GpuChartVertex {
                    pos: [45.0, 95.0],
                    color: [1.0; 4],
                    aa_coord: 0.0,
                    aa_feather: 1.0,
                },
                GpuChartVertex {
                    pos: [150.0, 110.0],
                    color: [1.0; 4],
                    aa_coord: 0.0,
                    aa_feather: 1.0,
                },
            ],
            indices: vec![0, 1, 0],
            glows: Vec::new(),
        }),
    });
    dl.emit_chart(ChartDrawItem {
        clip_id: 0,
        motion_id: i_parent,
        tess: Arc::new(TessellatedChart::default()),
    });
    dl.emit_chart_glow(GpuChartGlow {
        bounds: [145.0, 105.0, 165.0, 125.0],
        motion_id: i_parent,
        max_r: 12.0,
        ..Default::default()
    });
    dl.emit_backdrop_blur(BackdropBlurItem {
        rect: [42.0, 42.0, 36.0, 36.0],
        radii: [0.0; 4],
        blur_px: 8.0,
        clip_id: 0,
        motion_id: i_layer,
        pad: 0,
    });
    dl.pop_clip();
    dl.push_clip([0.0, 0.0, 10.0, 10.0], [0.0; 4], 999);
    dl.emit_quad(EffectQuad::solid(
        [110.0, 40.0, 20.0, 20.0],
        [0.0; 4],
        [1.0; 4],
        0,
        i_parent,
    ));
    dl.pop_clip();
    dl.emit_quad(EffectQuad::solid(
        [0.0, 0.0, 5.0, 5.0],
        [0.0; 4],
        [1.0; 4],
        0,
        999,
    ));
    let mut bad_clip_q =
        EffectQuad::solid([110.0, 40.0, 20.0, 20.0], [0.0; 4], [1.0; 4], 0, i_parent);
    bad_clip_q.meta[1] = 999;
    dl.quads.push(bad_clip_q);

    mt.sync_bounds_from_display_list(&dl);

    let mut tl = AnimationTimeline::new();
    tl.set_scalar(parent_box, PropertyKind::TranslateX, 10.0);
    tl.set_scalar(shadow_box, PropertyKind::TranslateY, 5.0);
    tl.set_scalar(empty_node, PropertyKind::TranslateX, 4.0);
    let res = mt.refresh_from_timeline_damage(&tl);
    assert!(res.changed && res.affine_changed);
    let dmg = res.damage.expect("expanded damage");
    assert!(dmg[0] <= 31.0, "left focus ring + AA feather: {dmg:?}");
    assert!(dmg[1] <= 31.0, "top focus ring + AA feather: {dmg:?}");
    assert!(
        dmg[0] + dmg[2] >= 180.0,
        "right overflowing child + glow + translation: {dmg:?}"
    );
    assert!(
        dmg[1] + dmg[3] >= 247.0,
        "bottom shadow blur+spread+offset + translation: {dmg:?}"
    );

    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let hwid = headless
        .create_window(
            "wake-caret",
            LogicalSize::new(px(200.0), px(120.0)),
            ScaleFactor::ONE,
        )
        .unwrap();
    assert!(headless.step_window(hwid, 16.0).is_ok());
    let (ed, reset_s) = {
        let w = headless.window_mut(hwid).unwrap();
        assert!(w.next_wake_deadline_s(f64::NAN).is_none());
        assert!(w.next_wake_deadline_s(0.1).is_none());
        let r = w.root();
        let ed = w
            .create_text(
                r,
                TextNodeId(88),
                LayoutStyle::default().size(px(120.0), px(24.0)),
                VisualStyle::default(),
                TextContent::plain("abc"),
            )
            .unwrap();
        w.set_focus_policy(ed, FocusPolicy::TabStop);
        w.set_tooltip(ed, Some("tip".into()));
        w.insert_editor(ed, TextEditor::with_text("abc"));
        w.focus_node(ed, false);
        (ed, w.clock_s())
    };
    assert!(headless.step_window(hwid, 16.0).is_ok());
    {
        let w = headless.window(hwid).unwrap();
        let d0 = w
            .next_wake_deadline_s(reset_s + 0.1)
            .expect("caret blink wake");
        assert!((d0 - (reset_s + 0.53)).abs() < 1e-6);
        let d1 = w
            .next_wake_deadline_s(reset_s + 0.6)
            .expect("second blink wake");
        assert!((d1 - (reset_s + 1.06)).abs() < 1e-6);
    }
    let ed_center = headless
        .window(hwid)
        .unwrap()
        .node_rect(ed)
        .unwrap()
        .center();
    headless.inject_input(
        hwid,
        InputKind::PointerMove {
            position: ed_center,
            modifiers: Modifiers::empty(),
        },
    );
    {
        let w = headless.window_mut(hwid).unwrap();
        w.mark_paint_dirty(ed);
        let now = w.clock_s();
        assert!(w.next_timer_deadline_s().is_some());
        let d_active_tip = w
            .next_wake_deadline_s(now + 0.001)
            .expect("pacer + tooltip + caret wake");
        assert!(d_active_tip <= now + 0.53);
    }
    assert!(headless.step_window(hwid, 16.0).is_ok());
    {
        let w = headless.window(hwid).unwrap();
        let now = w.clock_s();
        let tip_dl = w.next_timer_deadline_s().expect("tooltip dwell timer");
        let d_tip_caret = w
            .next_wake_deadline_s(now + 0.001)
            .expect("tooltip + caret wake");
        assert!(d_tip_caret <= tip_dl);
    }
    headless.window_mut(hwid).unwrap().set_reduce_motion(true);
    headless.inject_input(hwid, InputKind::PointerLeave);
    assert!(headless.step_window(hwid, 16.0).is_ok());
    assert!(
        headless
            .window(hwid)
            .unwrap()
            .next_wake_deadline_s(0.1)
            .is_none()
    );
    let _ = ed;
}
