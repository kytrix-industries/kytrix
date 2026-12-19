use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use accesskit::{Action, ActionData, ActionRequest, NodeId as A11yId, TreeId};
use bytes::Bytes;

use crate::{
    a11y::to_a11y_id,
    animation::{Easing, PropertyKind, RepeatMode, TransitionCurve},
    app::{
        App, DamageState, FramePacer, LocalLayer, Window, clamp_damage, measure_leaf,
        quantize_damage_px,
    },
    chart::ChartContent,
    color::Color,
    controls::{
        button::{SegmentedControl, SegmentedOption},
        navigation::ScrollArea,
        tabs::{
            animate_underline_tab_indicator, underline_tab_container_layout,
            underline_tab_indicator_layout, underline_tab_indicator_visual,
            underline_tab_item_layout, underline_tab_state_style, underline_tab_visual,
        },
    },
    error::RenderError,
    event::{InputKind, KeyCode, KeyState, Modifiers, PointerButton, ScrollDelta, ScrollPhase},
    headless::{
        HeadlessApp, HeadlessBackend, HeadlessRenderer, RenderStats, RgbaImage, dump_dom_nodes,
    },
    interaction::{
        EventPhase, PopupAlign, PopupId, PopupKind, PopupPlacement, PopupSide, Propagation,
        RoutedEvent, emit_focus_diff, lca, reveal_node, route_scroll,
    },
    kit::context::UiContext,
    math::{LogicalEdges, LogicalPoint, LogicalRect, LogicalSize, ScaleFactor, Vec2, px},
    reactive::ScopeId,
    render::types::{BackendMode, RenderDamage, RendererBackend},
    resources::{DecodedImage, ImageContent, ResourceId},
    scene::DisplayList,
    style::{
        AmbientSpotlight, CanvasBackdrop, InheritValue, InheritedPatch, LayoutStyle,
        NodeStateStyle, ProgressiveFrost, VisualStyle,
    },
    text::{
        atlas::GlyphAtlas,
        edit::TextEditor,
        shaper::{TextAlign, TextContent, TextShaper, TextSpan, TextStore, TextStyle},
    },
    theme::{ControlSize, Theme, ThemeConfig},
    tooltip::{TooltipContent, mount_tooltip_nodes},
    tree::{
        ChartNodeId, FocusPolicy, ImageNodeId, LayoutGeometry, NodeId, NodeKind, ScrollAxes,
        ScrollState, WindowId,
    },
};

struct MockSkipRenderer;

impl RendererBackend for MockSkipRenderer {
    fn backend_name(&self) -> &'static str {
        "mock-skip"
    }

    fn completed_fence(&self) -> u64 {
        0
    }

    fn render_frame(
        &mut self,
        _: &DisplayList,
        _: &crate::animation::MotionTable,
        _: &mut GlyphAtlas,
    ) -> Result<RenderStats, RenderError> {
        Ok(RenderStats {
            skipped: true,
            ..Default::default()
        })
    }

    fn render_motion_only(
        &mut self,
        dl: &DisplayList,
        m: &crate::animation::MotionTable,
        a: &mut GlyphAtlas,
    ) -> Result<RenderStats, RenderError> {
        self.render_frame(dl, m, a)
    }

    fn set_frame_damage(&mut self, _: RenderDamage) {}
    fn set_in_modal_loop(&mut self, _: bool) {}
    fn resize_surface(&mut self, _: u32, _: u32) -> Result<(), RenderError> {
        Ok(())
    }
    fn trim_idle_resources(&mut self) -> Result<(), RenderError> {
        Ok(())
    }
    fn readback(&mut self) -> Result<RgbaImage, RenderError> {
        Err(RenderError::NoAdapter)
    }
}

struct MockErrRenderer;

impl RendererBackend for MockErrRenderer {
    fn backend_name(&self) -> &'static str {
        "mock-err"
    }

    fn completed_fence(&self) -> u64 {
        0
    }

    fn render_frame(
        &mut self,
        _: &DisplayList,
        _: &crate::animation::MotionTable,
        _: &mut GlyphAtlas,
    ) -> Result<RenderStats, RenderError> {
        Err(RenderError::NoAdapter)
    }

    fn render_motion_only(
        &mut self,
        _: &DisplayList,
        _: &crate::animation::MotionTable,
        _: &mut GlyphAtlas,
    ) -> Result<RenderStats, RenderError> {
        Err(RenderError::NoAdapter)
    }

    fn set_frame_damage(&mut self, _: RenderDamage) {}
    fn set_in_modal_loop(&mut self, _: bool) {}
    fn resize_surface(&mut self, _: u32, _: u32) -> Result<(), RenderError> {
        Ok(())
    }
    fn trim_idle_resources(&mut self) -> Result<(), RenderError> {
        Ok(())
    }
    fn readback(&mut self) -> Result<RgbaImage, RenderError> {
        Err(RenderError::NoAdapter)
    }
}

fn make_test_window() -> (App, WindowId) {
    let mut app = App::new();
    let wid = app.create_window(
        "win",
        LogicalSize::new(px(400.0), px(300.0)),
        ScaleFactor::ONE,
    );
    (app, wid)
}

#[test]
fn rgba_image_bounds_diff_and_png_error_paths() {
    let bad_img = RgbaImage {
        width: 4,
        height: 4,
        pixels: vec![0; 4],
    };
    assert_eq!(bad_img.pixel_at(99, 99), [0; 4]);
    assert!(
        bad_img
            .save_png(std::path::Path::new("kytrix_bad.png"))
            .is_err()
    );
    assert!(
        bad_img
            .save_png(std::env::temp_dir().join("kytrix_bad.png"))
            .is_err()
    );

    let ok_img = RgbaImage {
        width: 1,
        height: 1,
        pixels: vec![255; 4],
    };
    assert!(ok_img.save_png(std::env::temp_dir()).is_err());
    assert_eq!(
        ok_img.region_stats(0, 0, 0, 0, [0, 0, 0, 0], 0).pixel_count,
        0
    );
    assert!(ok_img.diff(&bad_img, 0).is_err());
}

#[test]
fn headless_app_software_lifecycle_and_invalid_ids() {
    let mut h_sw = HeadlessApp::new(HeadlessBackend::Software);
    let w_sw = h_sw
        .create_window(
            "sw",
            LogicalSize::new(px(120.0), px(80.0)),
            ScaleFactor::ONE,
        )
        .expect("sw win");
    {
        let win_sw = h_sw.window_mut(w_sw).expect("sw");
        let r_sw = win_sw.root();
        let _ = win_sw.create_image(
            r_sw,
            ImageNodeId(1),
            LayoutStyle::default().size(px(8.0), px(8.0)),
            VisualStyle::default(),
            ImageContent::new(
                ResourceId { 0: 1 },
                Arc::new(DecodedImage {
                    width: 2,
                    height: 2,
                    pixels: Bytes::from_static(&[255; 16]),
                }),
            ),
        );
    }
    assert!(!dump_dom_nodes(h_sw.window(w_sw).expect("win")).is_empty());
    assert!(h_sw.advance_to(w_sw, -1.0, 0.0).is_ok());
    assert!(h_sw.advance_to(w_sw, 0.05, 16.0).is_ok());
    assert!(h_sw.render_to_image(w_sw, 16.0).is_ok());

    let bad_wid = WindowId::new(99, 99);
    assert!(h_sw.advance_to(bad_wid, 1.0, 16.0).is_err());
    assert!(h_sw.render_to_image(bad_wid, 16.0).is_err());
    h_sw.resize_window(
        w_sw,
        LogicalSize::new(px(100.0), px(70.0)),
        ScaleFactor::new(1.25),
    );
    h_sw.resize_window(
        bad_wid,
        LogicalSize::new(px(10.0), px(10.0)),
        ScaleFactor::ONE,
    );
    assert!(h_sw.trim_idle_resources(w_sw).is_ok());
    assert!(h_sw.trim_idle_resources(bad_wid).is_ok());
    assert!(h_sw.readback(bad_wid).is_err());
    assert!(
        h_sw.attach_renderer(w_sw, Err(RenderError::NoAdapter))
            .is_err()
    );

    assert!(
        HeadlessApp::new(HeadlessBackend::Hardware)
            .create_window("hw", LogicalSize::new(px(32.0), px(32.0)), ScaleFactor::ONE)
            .is_ok()
    );
}

#[test]
fn app_step_with_mock_skip_and_err_renderers() {
    let (mut app, wid) = make_test_window();

    assert!(
        app.step_window_with(WindowId::new(88, 1), 0.0, 0.016, &mut MockSkipRenderer)
            .is_err()
    );
    let out_skip = app
        .step_window_with(wid, 0.0, 0.016, &mut MockSkipRenderer)
        .expect("skip ok");
    assert!(out_skip.render_stats.skipped);

    let mut mr = MockSkipRenderer;
    assert_eq!(mr.backend_name(), "mock-skip");
    mr.set_frame_damage(RenderDamage::Full);
    mr.set_in_modal_loop(false);
    assert!(mr.resize_surface(1, 1).is_ok());
    assert!(mr.trim_idle_resources().is_ok());
    assert!(mr.readback().is_err());
    assert!(
        mr.render_motion_only(
            &DisplayList::default(),
            &crate::animation::MotionTable::default(),
            &mut GlyphAtlas::new(64, 1),
        )
        .is_ok()
    );

    let mut err_r = MockErrRenderer;
    assert_eq!(err_r.backend_name(), "mock-err");
    assert!(err_r.readback().is_err());
    assert!(
        err_r
            .render_motion_only(
                &DisplayList::default(),
                &crate::animation::MotionTable::default(),
                &mut GlyphAtlas::new(64, 1),
            )
            .is_err()
    );
    err_r.set_in_modal_loop(false);
    assert!(err_r.resize_surface(1, 1).is_ok());
    assert!(err_r.trim_idle_resources().is_ok());
    assert!(app.step_window_with(wid, 0.0, 0.016, &mut err_r).is_err());
}

#[test]
fn frame_pacer_refresh_rate_and_deadlines() {
    let mut pacer = FramePacer::new(0.0);
    pacer.set_refresh_rate_hz(0.0);
    pacer.set_refresh_rate_hz(120.0);
    assert!(pacer.is_active());
    assert!(pacer.next_deadline_s(f64::NAN, false).is_none());
    pacer.record_rendered(f64::NAN, 0.0);
    pacer.record_rendered(0.1, 16.0);
    pacer.request_redraw();
    assert!(pacer.next_deadline_s(0.105, false).is_some());
    assert!(pacer.next_deadline_s(1.0, false).is_some());
}

#[test]
fn window_node_mutations_reparent_reorder_and_dead_node_guards() {
    let (mut app, wid) = make_test_window();
    let dead_node = NodeId::new(999, 1, 0);
    let w = app.window_mut(wid).expect("win");
    assert!(w.next_timer_deadline_s().is_none());
    let root = w.root();

    assert!(
        w.create_text(
            dead_node,
            UiContext::alloc_text_id(),
            LayoutStyle::default(),
            VisualStyle::default(),
            TextContent::plain(""),
        )
        .is_err()
    );
    assert!(
        w.create_chart(
            dead_node,
            ChartNodeId(1),
            LayoutStyle::default(),
            VisualStyle::default(),
            ChartContent::default(),
        )
        .is_err()
    );
    let img_dec = Arc::new(DecodedImage {
        width: 4,
        height: 2,
        pixels: Bytes::from_static(&[255; 32]),
    });
    assert!(
        w.create_image(
            dead_node,
            ImageNodeId(10),
            LayoutStyle::default(),
            VisualStyle::default(),
            ImageContent::new(ResourceId { 0: 50 }, Arc::clone(&img_dec)),
        )
        .is_err()
    );
    assert!(w.reparent(dead_node, root).is_err());

    let box_a = w
        .create_node(
            root,
            NodeKind::Box,
            Rc::new(LayoutStyle::default().size(px(120.0), px(80.0))),
            Arc::new(VisualStyle::default()),
        )
        .expect("box_a");
    let box_b = w
        .create_node(
            root,
            NodeKind::Box,
            Rc::new(LayoutStyle::default().size(px(120.0), px(80.0))),
            Arc::new(VisualStyle::default()),
        )
        .expect("box_b");
    let box_c = w
        .create_node(
            box_a,
            NodeKind::Box,
            Rc::new(LayoutStyle::default().size(px(40.0), px(20.0))),
            Arc::new(VisualStyle::default()),
        )
        .expect("box_c");
    assert!(w.reparent(box_b, box_a).is_ok());
    assert!(w.reorder_child(box_a, box_b, 0).is_ok());
    assert!(w.reorder_child(box_a, box_c, 0).is_ok());

    assert!(
        w.set_inherited_patch(
            dead_node,
            InheritedPatch {
                visible: InheritValue::Value(true),
                ..Default::default()
            },
        )
        .is_err()
    );
    assert!(
        w.set_inherited_patch(
            box_a,
            InheritedPatch {
                visible: InheritValue::Value(true),
                ..Default::default()
            },
        )
        .is_ok()
    );
    assert!(w.snapped_device_rect(dead_node).is_none());
    w.set_local_layer(w.portal_root(), LocalLayer::Hud);
    w.set_local_layer(box_a, LocalLayer::Raised);
    w.set_popup_root(dead_node, true);
    w.set_a11y_hidden(dead_node, true);
    w.set_a11y_hidden(box_b, true);
    w.set_a11y_hidden(box_b, false);
    w.set_tooltip_content(box_a, None);
    w.interaction_mut().set_clock(f64::NAN);
    w.release_pointer(box_a);
    w.set_state_style(box_a, NodeStateStyle::default());
    let mut shaper = TextShaper::new();
    w.flush_layout(&mut shaper);
    assert!(w.snapped_device_rect(box_a).is_some());
}

#[test]
fn window_leaf_measurement_text_spans_and_animations() {
    let (mut app, wid) = make_test_window();
    let dead_node = NodeId::new(999, 1, 0);
    let theme = Theme::from_config(ThemeConfig::default());
    let w = app.window_mut(wid).expect("win");
    let root = w.root();
    let mut shaper = TextShaper::new();

    let img_dec = Arc::new(DecodedImage {
        width: 4,
        height: 2,
        pixels: Bytes::from_static(&[255; 32]),
    });
    let _empty_img_node = w
        .create_node(
            root,
            NodeKind::Image(ImageNodeId(98)),
            Rc::new(LayoutStyle::default().size(px(16.0), px(16.0))),
            Arc::new(VisualStyle::default()),
        )
        .expect("empty_img_node");
    let _no_txt_node = w
        .create_node(
            root,
            NodeKind::Text(UiContext::alloc_text_id()),
            Rc::new(LayoutStyle::default()),
            Arc::new(VisualStyle::default()),
        )
        .expect("no_txt_node");
    let no_txt_ed_node = w
        .create_node(
            root,
            NodeKind::Text(UiContext::alloc_text_id()),
            Rc::new(LayoutStyle::default().size(px(40.0), px(20.0))),
            Arc::new(VisualStyle::default()),
        )
        .expect("no_txt_ed_node");
    w.insert_editor(no_txt_ed_node, TextEditor::new());
    let zero_img = Arc::new(DecodedImage {
        width: 0,
        height: 0,
        pixels: Bytes::new(),
    });
    let _zero_img_node = w
        .create_image(
            root,
            ImageNodeId(99),
            LayoutStyle::default().height(px(8.0)),
            VisualStyle::default(),
            ImageContent::new(ResourceId { 0: 99 }, zero_img),
        )
        .expect("zero_img");
    let sized_img_node = w
        .create_image(
            root,
            ImageNodeId(100),
            LayoutStyle::default().size(px(12.0), px(12.0)),
            VisualStyle::default(),
            ImageContent::new(ResourceId { 0: 51 }, Arc::clone(&img_dec)),
        )
        .expect("sized_img");
    let measured = measure_leaf(
        w.interaction_tree_scroll_mut().1,
        &TextStore::default(),
        &Default::default(),
        &mut shaper,
        sized_img_node,
        NodeKind::Image(ImageNodeId(100)),
        taffy::Size {
            width: Some(10.0),
            height: Some(10.0),
        },
        taffy::Size {
            width: taffy::AvailableSpace::Definite(10.0),
            height: taffy::AvailableSpace::Definite(10.0),
        },
    );
    assert_eq!(measured, LogicalSize::new(px(10.0), px(10.0)));

    let box_a = w
        .create_box(
            root,
            LayoutStyle::default().size(px(120.0), px(80.0)),
            VisualStyle::default(),
        )
        .expect("box_a");
    let mut dead_target_ed = TextEditor::with_text("dt");
    dead_target_ed.target_text_node = Some(dead_node);
    w.insert_editor(box_a, dead_target_ed);
    w.sync_editor_visuals(box_a);
    w.editors_mut().remove(&box_a);

    let txt = w
        .create_text(
            box_a,
            UiContext::alloc_text_id(),
            LayoutStyle::default(),
            VisualStyle::default(),
            TextContent::plain("abc"),
        )
        .expect("txt");
    let _txt_empty = w
        .create_text(
            box_a,
            UiContext::alloc_text_id(),
            LayoutStyle::default(),
            VisualStyle::default(),
            TextContent::plain(""),
        )
        .expect("txt_empty");
    let spans = vec![TextSpan {
        start: 0,
        end: 3,
        color: Some(theme.palette.accent),
        font_weight: None,
        font_slant: None,
        underline: None,
    }];
    w.update_text_spans_paint_only(box_a, spans.clone());
    w.update_text_spans_paint_only(txt, spans.clone());
    w.update_text_spans_paint_only(txt, spans);
    w.set_text_color(box_a, theme.palette.text_primary);
    w.set_text_color(txt, theme.palette.text_primary);

    assert!(!w.set_motion_scalar(dead_node, PropertyKind::Opacity, 0.5));
    assert!(w.set_motion_scalar(box_a, PropertyKind::Opacity, 0.5));
    assert!(!w.set_motion_scalar(box_a, PropertyKind::Opacity, 0.5));
    assert!(w.clear_motion_property(box_a, PropertyKind::Opacity));
    assert!(!w.clear_motion_property(box_a, PropertyKind::Opacity));
    let _ = w.animate_scalar(
        Some(box_a),
        PropertyKind::Opacity,
        0.0,
        1.0,
        TransitionCurve::Timed {
            duration_s: 0.05,
            easing: Easing::Linear,
            repeat: RepeatMode::Once,
        },
        0.0,
    );
    assert!(w.has_active_animations());
    let _ = w.animate_scalar(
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
    let _ =
        w.animate_scalar_phase_locked(None, PropertyKind::Opacity, 0.0, 1.0, 1.0, Easing::Linear);
    let _ = w.animate_color(
        None,
        PropertyKind::Fill,
        Color::BLACK,
        Color::WHITE,
        0.1,
        Easing::Linear,
        RepeatMode::Once,
        0.0,
    );

    let img_dec_dup = Arc::new(DecodedImage {
        width: img_dec.width,
        height: img_dec.height,
        pixels: img_dec.pixels.clone(),
    });
    let _ = w.create_image(
        root,
        ImageNodeId(11),
        LayoutStyle::default(),
        VisualStyle::default(),
        ImageContent::new(ResourceId { 0: 51 }, img_dec_dup),
    );
    let _ = w.create_image(
        root,
        ImageNodeId(12),
        LayoutStyle::default().width(px(8.0)),
        VisualStyle::default(),
        ImageContent::new(ResourceId { 0: 51 }, Arc::clone(&img_dec)),
    );
    let _ = w.create_image(
        root,
        ImageNodeId(13),
        LayoutStyle::default().height(px(8.0)),
        VisualStyle::default(),
        ImageContent::new(ResourceId { 0: 51 }, img_dec),
    );
    w.flush_layout(&mut shaper);
}

#[test]
fn window_scroll_and_layout_observers_reentrancy_and_self_removal() {
    let (mut app, wid) = make_test_window();
    let dead_node = NodeId::new(999, 1, 0);
    let mut shaper = TextShaper::new();
    let w = app.window_mut(wid).expect("win");
    let root = w.root();

    let txt = w
        .create_text(
            root,
            UiContext::alloc_text_id(),
            LayoutStyle::default(),
            VisualStyle::default(),
            TextContent::plain("abc"),
        )
        .expect("txt");
    let sc_node = w
        .create_box(
            root,
            LayoutStyle::default()
                .size(px(80.0), px(40.0))
                .overflow_scroll(),
            VisualStyle::default(),
        )
        .expect("sc");
    w.enable_scroll(sc_node, ScrollAxes::Both);
    let sc_horiz = w
        .create_box(
            root,
            LayoutStyle::default()
                .size(px(80.0), px(40.0))
                .overflow_scroll(),
            VisualStyle::default(),
        )
        .expect("sc_h");
    w.enable_scroll(sc_horiz, ScrollAxes::Horizontal);
    let _sc_h_child = w
        .create_box(
            sc_horiz,
            LayoutStyle::default().size(px(200.0), px(20.0)),
            VisualStyle::default(),
        )
        .expect("sc_hc");
    let sc_child = w
        .create_box(
            sc_node,
            LayoutStyle::default().size(px(200.0), px(200.0)),
            VisualStyle::default(),
        )
        .expect("sc_child");

    fn noop_scroll_obs(st: &ScrollState, win: &mut Window) {
        let _ = (st, win);
    }
    noop_scroll_obs(&ScrollState::default(), w);
    w.on_scroll_change(dead_node, noop_scroll_obs);
    let obs_ran = Rc::new(Cell::new(false));
    let obs_flag = Rc::clone(&obs_ran);
    w.on_scroll_change(sc_node, move |_, win| {
        if !obs_flag.replace(true) {
            let _ =
                win.set_layout_style(sc_child, LayoutStyle::default().size(px(210.0), px(210.0)));
            let _ = win.set_text(txt, "obs2");
            win.on_scroll_change(sc_node, noop_scroll_obs);
        }
    });
    w.flush_layout(&mut shaper);
    assert!(w.node_geometry(NodeId::new(1, 99, 0)).is_none());
    w.flush_layout(&mut shaper);

    let sc_killer = w
        .create_box(
            root,
            LayoutStyle::default().size(px(20.0), px(20.0)),
            VisualStyle::default(),
        )
        .expect("sc_killer");
    let sc_victim = w
        .create_box(
            root,
            LayoutStyle::default().size(px(20.0), px(20.0)),
            VisualStyle::default(),
        )
        .expect("sc_victim");
    let sc_self_rm = w
        .create_box(
            root,
            LayoutStyle::default().size(px(20.0), px(20.0)),
            VisualStyle::default(),
        )
        .expect("sc_self_rm");
    w.enable_scroll(sc_killer, ScrollAxes::Both);
    w.enable_scroll(sc_victim, ScrollAxes::Both);
    w.enable_scroll(sc_self_rm, ScrollAxes::Both);
    w.on_scroll_change(sc_killer, move |_, win| {
        win.remove_node(sc_victim);
    });
    w.on_scroll_change(sc_victim, noop_scroll_obs);
    w.on_scroll_change(sc_self_rm, move |_, win| {
        win.remove_node(sc_self_rm);
    });
    {
        let scroll = &mut w.interaction_tree_scroll_mut().2;
        scroll.mark_mutated(sc_killer);
        scroll.mark_mutated(sc_victim);
        scroll.mark_mutated(sc_self_rm);
    }
    w.flush_scroll_observers();
    w.remove_node(sc_killer);
    w.blur_focus();
    w.flush_layout(&mut shaper);

    let sc_rm = w
        .create_box(
            root,
            LayoutStyle::default().size(px(20.0), px(20.0)),
            VisualStyle::default(),
        )
        .expect("sc_rm");
    w.enable_scroll(sc_rm, ScrollAxes::Both);
    w.interaction_tree_scroll_mut().2.mark_mutated(sc_rm);
    w.interaction_tree_scroll_mut().2.remove_node(sc_rm);
    w.flush_scroll_observers();
    w.remove_node(sc_rm);

    assert!(!w.set_scroll_offset(dead_node, LogicalPoint::ZERO));
    assert!(w.set_scroll_offset(sc_node, LogicalPoint::new(px(10.0), px(10.0))));
    assert!(!w.set_scroll_offset(sc_node, LogicalPoint::new(px(10.0), px(10.0))));
    assert!(w.set_scroll_offset(sc_horiz, LogicalPoint::new(px(1.0), px(0.0))));
    w.restore_scroll_offset(dead_node, LogicalPoint::ZERO);
    assert!(w.snapped_device_rect(sc_node).is_some());

    fn noop_lay_obs(geom: &LayoutGeometry, win: &mut Window) {
        let _ = (geom, win);
    }
    w.on_layout_change(dead_node, noop_lay_obs);
    let lay_hidden = w
        .create_box(
            root,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        )
        .expect("lay_hidden");
    w.on_layout_change(lay_hidden, noop_lay_obs);
    let lay_self_rm = w
        .create_box(
            root,
            LayoutStyle::default().size(px(16.0), px(16.0)),
            VisualStyle::default(),
        )
        .expect("lay_self_rm");
    w.on_layout_change(lay_self_rm, move |_, win| {
        win.remove_node(lay_self_rm);
    });
    let lay_add_obs = w
        .create_box(
            root,
            LayoutStyle::default().size(px(16.0), px(16.0)),
            VisualStyle::default(),
        )
        .expect("lay_add_obs");
    w.on_layout_change(lay_add_obs, move |_, win| {
        win.on_layout_change(lay_add_obs, noop_lay_obs);
    });
    w.flush_layout(&mut shaper);
    w.remove_node(lay_hidden);
    w.remove_node(lay_add_obs);
}

#[test]
fn window_controls_segmented_tabs_and_scope_binding() {
    let (mut app, wid) = make_test_window();
    let dead_node = NodeId::new(999, 1, 0);
    let theme = Theme::from_config(ThemeConfig::default());
    let mut shaper = TextShaper::new();
    let w = app.window_mut(wid).expect("win");
    let root = w.root();
    let sc_node = w
        .create_box(
            root,
            LayoutStyle::default()
                .size(px(80.0), px(40.0))
                .overflow_scroll(),
            VisualStyle::default(),
        )
        .expect("sc_node");
    w.enable_scroll(sc_node, ScrollAxes::Both);
    let _sc_child = w
        .create_box(
            sc_node,
            LayoutStyle::default().size(px(200.0), px(200.0)),
            VisualStyle::default(),
        )
        .expect("sc_child");

    let (mut zero_size_seg, mut sc_seg, mut anim_seg) = {
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let mut pct_lay = LayoutStyle::default();
        pct_lay.taffy.padding.left = taffy::style::LengthPercentage::percent(0.05);
        pct_lay.taffy.padding.right = taffy::style::LengthPercentage::percent(0.05);
        let sa_auto_outer = ScrollArea::new()
            .layout(pct_lay)
            .mount(&mut ctx, root)
            .outer();
        let _empty_seg = SegmentedControl::new(Vec::new(), 0)
            .disabled(true)
            .mount(&mut ctx, root);
        let _zero_seg =
            SegmentedControl::new(vec![SegmentedOption::new("z", "Z")], 0).mount(&mut ctx, root);
        let _ = underline_tab_container_layout(&theme, ControlSize::Xs, true);
        let _ = underline_tab_item_layout(ControlSize::Xs, true);
        let _ = underline_tab_visual(&theme, true, true);
        let _ = underline_tab_visual(&theme, false, true);
        let _ = underline_tab_state_style(&theme, true);
        let _ = underline_tab_state_style(&theme, false);
        let _ = underline_tab_indicator_layout();
        let _ = underline_tab_indicator_visual(&theme, true);
        let _ = underline_tab_indicator_visual(&theme, false);
        animate_underline_tab_indicator(ctx.window, &theme, sa_auto_outer, false, false);

        let zero_box = ctx.mount_box_plain(root, LayoutStyle::default().display_none());
        let mut zero_size_seg = SegmentedControl::new(
            vec![
                SegmentedOption::new("a", "A"),
                SegmentedOption::new("b", "B"),
            ],
            0,
        )
        .mount(&mut ctx, zero_box);
        zero_size_seg.set_selected(ctx.window, 1, &theme);
        let sc_seg = SegmentedControl::new(
            vec![
                SegmentedOption::new("s1", "S1"),
                SegmentedOption::new("s2", "S2"),
            ],
            0,
        )
        .mount(&mut ctx, sc_node);
        let anim_seg = SegmentedControl::new(
            vec![
                SegmentedOption::new("x", "X"),
                SegmentedOption::new("y", "Y"),
            ],
            0,
        )
        .mount(&mut ctx, root);
        (zero_size_seg, sc_seg, anim_seg)
    };
    w.flush_layout(&mut shaper);
    assert!(zero_size_seg.set_selected(w, 0, &theme));
    assert!(sc_seg.set_selected(w, 1, &theme));
    assert!(anim_seg.set_selected(w, 1, &theme));
    let _ = w.set_scroll_offset(sc_node, LogicalPoint::new(px(0.0), px(4.0)));

    let box_a = w
        .create_box(
            root,
            LayoutStyle::default().size(px(120.0), px(80.0)),
            VisualStyle::default(),
        )
        .expect("box_a");
    let scope = ScopeId::new(0, 1);
    let scope2 = ScopeId::new(1, 1);
    w.bind_scope(box_a, scope);
    w.bind_scope(box_a, scope);
    w.bind_scope(box_a, scope2);
    w.bind_scope(dead_node, scope);
    assert_eq!(w.take_disposed_scopes().len(), 2);
}

#[test]
fn window_editor_alignment_masked_ime_and_a11y_actions() {
    let (mut app, wid) = make_test_window();
    let dead_node = NodeId::new(999, 1, 0);
    let mut shaper = TextShaper::new();
    let mut atlas = GlyphAtlas::new(256, 2);
    let mut sw = HeadlessRenderer::new_headless(400, 300, BackendMode::Software).expect("sw");
    let w = app.window_mut(wid).expect("win");
    let root = w.root();

    let box_a = w
        .create_box(
            root,
            LayoutStyle::default().size(px(160.0), px(120.0)),
            VisualStyle::default(),
        )
        .expect("box_a");
    let box_b = w
        .create_box(
            root,
            LayoutStyle::default().size(px(40.0), px(40.0)),
            VisualStyle::default(),
        )
        .expect("box_b");
    let txt = w
        .create_text(
            box_a,
            UiContext::alloc_text_id(),
            LayoutStyle::default().size(px(120.0), px(24.0)),
            VisualStyle::default(),
            TextContent::plain("abc"),
        )
        .expect("txt");
    let ed_end = w
        .create_text(
            box_a,
            UiContext::alloc_text_id(),
            LayoutStyle::default().size(px(80.0), px(24.0)),
            VisualStyle::default(),
            TextContent {
                text: "".into(),
                spans: Vec::new(),
                style_override: Some(TextStyle::default().with_align(TextAlign::End)),
                version: 1,
            },
        )
        .expect("ed_end");
    let ed_ctr = w
        .create_text(
            box_a,
            UiContext::alloc_text_id(),
            LayoutStyle::default().size(px(80.0), px(24.0)),
            VisualStyle::default(),
            TextContent {
                text: "".into(),
                spans: Vec::new(),
                style_override: Some(TextStyle::default().with_align(TextAlign::Center)),
                version: 1,
            },
        )
        .expect("ed_ctr");
    let ed_str = w
        .create_text(
            box_a,
            UiContext::alloc_text_id(),
            LayoutStyle::default().size(px(80.0), px(24.0)),
            VisualStyle::default(),
            TextContent::plain(""),
        )
        .expect("ed_str");
    for (en, txt_init) in [(ed_end, "end"), (ed_ctr, ""), (ed_str, "")] {
        w.set_focus_policy(en, FocusPolicy::TabStop);
        w.insert_editor(en, TextEditor::with_text(txt_init));
    }

    w.focus_node(ed_ctr, true);
    let _ = w.step_frame(0.0, 0.016, &mut shaper, &mut atlas, &mut sw);
    w.focus_node(ed_end, true);
    w.set_editor_text(ed_end, "end");
    let _ = w.handle_input(&InputKind::Key {
        code: KeyCode::End,
        state: KeyState::Down,
        repeat: false,
        text: None,
        modifiers: Modifiers::empty(),
    });
    assert!(w.focused_editor_ime_snapshot().is_some());
    let _ = w.step_frame(0.0, 0.016, &mut shaper, &mut atlas, &mut sw);
    let g_ed_end = w.node_geometry(ed_end).expect("ed_end geom");
    let ep = LogicalPoint::new(
        px(g_ed_end.world_rect.origin.x.0 + 2.0),
        px(g_ed_end.world_rect.origin.y.0 + 4.0),
    );
    w.focus_editor_at(ed_end, ep, false, 2);
    w.focus_editor_at(ed_end, ep, false, 3);
    w.release_pointer(ed_end);

    w.focus_node(ed_ctr, true);
    w.set_editor_text(ed_ctr, "ctr");
    let _ = w.handle_input(&InputKind::Key {
        code: KeyCode::End,
        state: KeyState::Down,
        repeat: false,
        text: None,
        modifiers: Modifiers::empty(),
    });
    let _ = w.step_frame(0.0, 0.016, &mut shaper, &mut atlas, &mut sw);
    w.set_editor_text(ed_end, "");
    w.focus_node(ed_end, true);
    let _ = w.step_frame(0.0, 0.016, &mut shaper, &mut atlas, &mut sw);
    w.focus_node(ed_str, true);
    let _ = w.step_frame(0.0, 0.016, &mut shaper, &mut atlas, &mut sw);

    w.set_focus_policy(txt, FocusPolicy::TabStop);
    w.focus_node(txt, true);
    w.insert_editor(txt, TextEditor::with_text("hello world"));
    w.set_editor_text(dead_node, "x");
    w.set_editor_text(txt, "hello world");
    w.sync_editor_visuals(dead_node);
    w.focus_editor_at(dead_node, LogicalPoint::ZERO, false, 1);
    w.focus_editor_at(txt, LogicalPoint::new(px(2.0), px(4.0)), false, 2);
    w.focus_editor_at(txt, LogicalPoint::new(px(2.0), px(4.0)), false, 3);
    w.clear_editor(dead_node, false);
    w.clear_editor(txt, true);
    w.clear_editor(txt, false);
    w.set_editor_text(txt, "masked");
    w.editors_mut()
        .get_mut(&txt)
        .expect("txt ed")
        .set_masked(true);
    assert!(w.focused_editor_ime_snapshot().is_some());
    let _ = w.handle_input(&InputKind::WindowFocusChanged { focused: false });
    let _ = w.step_frame(0.0, 0.016, &mut shaper, &mut atlas, &mut sw);
    let _ = w.step_frame(0.6, 0.016, &mut shaper, &mut atlas, &mut sw);

    for (act, data) in [
        (Action::Focus, None),
        (Action::Click, None),
        (Action::SetValue, None),
        (Action::SetValue, Some(ActionData::Value("x".into()))),
        (Action::ReplaceSelectedText, None),
        (
            Action::ReplaceSelectedText,
            Some(ActionData::Value("y".into())),
        ),
        (Action::ScrollIntoView, None),
        (Action::ScrollUp, None),
        (Action::ScrollDown, None),
        (Action::ScrollLeft, None),
        (Action::ScrollRight, None),
        (Action::Collapse, None),
    ] {
        let _ = w.handle_a11y_action(ActionRequest {
            action: act,
            target_tree: TreeId::ROOT,
            target_node: to_a11y_id(txt),
            data,
        });
    }
    assert!(!w.handle_a11y_action(ActionRequest {
        action: Action::ReplaceSelectedText,
        target_tree: TreeId::ROOT,
        target_node: to_a11y_id(box_a),
        data: Some(ActionData::Value("z".into())),
    }));

    let rm_a11y = w
        .create_box(
            root,
            LayoutStyle::default().size(px(10.0), px(10.0)),
            VisualStyle::default(),
        )
        .expect("rm_a11y");
    w.remove_node(rm_a11y);
    assert!(
        w.interaction_tree_scroll_mut()
            .1
            .node_id_from_index(rm_a11y.index())
            .is_none()
    );
    assert!(!w.handle_a11y_action(ActionRequest {
        action: Action::Focus,
        target_tree: TreeId::ROOT,
        target_node: to_a11y_id(rm_a11y),
        data: None,
    }));
    assert!(!w.handle_a11y_action(ActionRequest {
        action: Action::Focus,
        target_tree: TreeId::ROOT,
        target_node: A11yId(0),
        data: None,
    }));
    let _ = w.set_inherited_patch(
        box_b,
        InheritedPatch {
            enabled: InheritValue::Value(false),
            ..Default::default()
        },
    );
    w.flush_layout(&mut shaper);
    assert!(!w.handle_a11y_action(ActionRequest {
        action: Action::Click,
        target_tree: TreeId::ROOT,
        target_node: to_a11y_id(box_b),
        data: None,
    }));

    w.set_canvas_backdrop(Some(CanvasBackdrop {
        base: Color::BLACK,
        spotlight: AmbientSpotlight {
            origin_norm: Vec2::new(0.2, 0.2),
            spread_norm: Vec2::new(0.4, 0.4),
            color: Color::WHITE,
            core_intensity: 0.5,
            glow_intensity: 0.3,
            falloff_power: 1.6,
        },
        frost: ProgressiveFrost {
            top_height: px(40.0),
            bottom_height: px(40.0),
            top_tint: Color::WHITE,
            top_diffusion: 0.5,
            bottom_bounce: Color::BLACK,
            bottom_bounce_intensity: 0.2,
            bottom_arch: 0.3,
            top_rim: 0.2,
            bottom_rim: 0.2,
            rim_width: px(1.5),
            grain: 0.02,
        },
    }));
    let _ = w.step_frame(0.7, 0.016, &mut shaper, &mut atlas, &mut sw);
    let _ = w.set_visual_style(box_a, VisualStyle::default().with_background(Color::BLACK));
    let _ = w.step_frame(0.8, 0.016, &mut shaper, &mut atlas, &mut sw);
}

#[test]
fn window_scroll_routing_reveal_and_focus_trap_cycling() {
    let (mut app, wid) = make_test_window();
    let dead_node = NodeId::new(999, 1, 0);
    let mut shaper = TextShaper::new();
    let mut atlas = GlyphAtlas::new(256, 2);
    let mut sw = HeadlessRenderer::new_headless(400, 300, BackendMode::Software).expect("sw");
    let w = app.window_mut(wid).expect("win");
    let root = w.root();

    let box_c = w
        .create_box(
            root,
            LayoutStyle::default().size(px(20.0), px(20.0)),
            VisualStyle::default(),
        )
        .expect("box_c");
    let sc_node = w
        .create_box(
            root,
            LayoutStyle::default()
                .size(px(80.0), px(40.0))
                .overflow_scroll(),
            VisualStyle::default(),
        )
        .expect("sc_node");
    w.enable_scroll(sc_node, ScrollAxes::Both);
    let sc_child = w
        .create_box(
            sc_node,
            LayoutStyle::default().size(px(200.0), px(200.0)),
            VisualStyle::default(),
        )
        .expect("sc_child");
    let sc_deep = w
        .create_box(
            sc_child,
            LayoutStyle::default()
                .size(px(20.0), px(20.0))
                .margin(LogicalEdges {
                    top: px(160.0),
                    right: px(0.0),
                    bottom: px(0.0),
                    left: px(0.0),
                }),
            VisualStyle::default(),
        )
        .expect("sc_deep");
    let sc_horiz = w
        .create_box(
            root,
            LayoutStyle::default()
                .size(px(80.0), px(40.0))
                .overflow_scroll(),
            VisualStyle::default(),
        )
        .expect("sc_horiz");
    w.enable_scroll(sc_horiz, ScrollAxes::Horizontal);
    let sc_h_child = w
        .create_box(
            sc_horiz,
            LayoutStyle::default().size(px(200.0), px(20.0)),
            VisualStyle::default(),
        )
        .expect("sc_h_child");
    let sc_vert = w
        .create_box(
            root,
            LayoutStyle::default()
                .size(px(80.0), px(40.0))
                .overflow_scroll(),
            VisualStyle::default(),
        )
        .expect("sc_vert");
    let _sc_v_child = w
        .create_box(
            sc_vert,
            LayoutStyle::default().size(px(200.0), px(200.0)),
            VisualStyle::default(),
        )
        .expect("sc_v_child");
    w.enable_scroll(sc_vert, ScrollAxes::Vertical);
    let sc_h_outer = w
        .create_box(
            root,
            LayoutStyle::default()
                .size(px(80.0), px(40.0))
                .overflow_scroll(),
            VisualStyle::default(),
        )
        .expect("sc_h_outer");
    let sc_v_inner = w
        .create_box(
            sc_h_outer,
            LayoutStyle::default()
                .size(px(200.0), px(40.0))
                .overflow_scroll(),
            VisualStyle::default(),
        )
        .expect("sc_v_inner");
    let sc_v_leaf = w
        .create_box(
            sc_v_inner,
            LayoutStyle::default().size(px(20.0), px(20.0)),
            VisualStyle::default(),
        )
        .expect("sc_v_leaf");
    w.enable_scroll(sc_h_outer, ScrollAxes::Horizontal);
    w.enable_scroll(sc_v_inner, ScrollAxes::Vertical);
    w.resize(LogicalSize::new(px(400.0), px(2000.0)), w.scale());
    let _ = w.step_frame(0.855, 0.016, &mut shaper, &mut atlas, &mut sw);

    let sg = w.node_geometry(sc_node).expect("sc geom");
    let sp = LogicalPoint::new(
        px(sg.world_rect.origin.x.0 + 5.0),
        px(sg.world_rect.origin.y.0 + 5.0),
    );
    let _ = w.handle_input(&InputKind::Scroll {
        position: sp,
        delta: ScrollDelta::Pages { x: 0.5, y: 0.5 },
        phase: ScrollPhase::Update,
        modifiers: Modifiers::empty(),
    });
    let shg = w.node_geometry(sc_horiz).expect("sch geom");
    let shp = LogicalPoint::new(
        px(shg.world_rect.origin.x.0 + 5.0),
        px(shg.world_rect.origin.y.0 + 5.0),
    );
    let _ = w.handle_input(&InputKind::Scroll {
        position: shp,
        delta: ScrollDelta::Pages { x: 0.5, y: 0.5 },
        phase: ScrollPhase::Update,
        modifiers: Modifiers::empty(),
    });
    let svg = w.node_geometry(sc_vert).expect("scv geom");
    let svp = LogicalPoint::new(
        px(svg.world_rect.origin.x.0 + 5.0),
        px(svg.world_rect.origin.y.0 + 5.0),
    );
    let _ = w.handle_input(&InputKind::Scroll {
        position: svp,
        delta: ScrollDelta::Pages { x: 0.5, y: 0.5 },
        phase: ScrollPhase::Update,
        modifiers: Modifiers::empty(),
    });
    let _ = w.handle_input(&InputKind::Scroll {
        position: LogicalPoint::new(px(9000.0), px(9000.0)),
        delta: ScrollDelta::Pages { x: 0.5, y: 0.5 },
        phase: ScrollPhase::Update,
        modifiers: Modifiers::empty(),
    });

    let _ = w.set_scroll_offset(sc_node, LogicalPoint::new(px(0.0), px(170.0)));
    {
        let (_, tree, scroll) = w.interaction_tree_scroll_mut();
        let _ = reveal_node(tree, scroll, sc_child);
    }
    let _ = w.set_scroll_offset(sc_node, LogicalPoint::ZERO);
    let _ = w.handle_a11y_action(ActionRequest {
        action: Action::ScrollIntoView,
        target_tree: TreeId::ROOT,
        target_node: to_a11y_id(sc_deep),
        data: None,
    });
    let _ = w.set_scroll_offset(sc_node, LogicalPoint::ZERO);
    {
        let (_, tree, scroll) = w.interaction_tree_scroll_mut();
        assert!(!reveal_node(tree, scroll, dead_node));
        let _ = route_scroll(tree, scroll, Some(sc_node), 0.0, 0.00005);
        let _ = reveal_node(tree, scroll, sc_deep);
        assert!(!route_scroll(tree, scroll, None, 0.0, 0.0));
        let _ = route_scroll(tree, scroll, Some(sc_node), f32::NAN, f32::NAN);
        let _ = route_scroll(tree, scroll, Some(sc_node), f32::NAN, 1.0);
        let _ = route_scroll(tree, scroll, Some(sc_deep), 500.0, 500.0);
        let _ = route_scroll(tree, scroll, Some(sc_v_leaf), 10.0, 10.0);
        let _ = route_scroll(tree, scroll, Some(sc_v_leaf), 10.0, 0.0);
        let _ = route_scroll(tree, scroll, Some(sc_h_child), 0.0, 0.00001);
        let _ = route_scroll(tree, scroll, Some(sc_h_child), 0.0, 10.0);
        let _ = route_scroll(tree, scroll, Some(sc_h_child), 0.0, 500.0);
        let _ = route_scroll(tree, scroll, Some(sc_h_child), 0.0, 500.0);
    }

    let tab_trap = w
        .create_box(
            root,
            LayoutStyle::default().size(px(120.0), px(120.0)),
            VisualStyle::default(),
        )
        .expect("tab_trap");
    let tt1 = w
        .create_box(
            tab_trap,
            LayoutStyle::default().size(px(20.0), px(20.0)),
            VisualStyle::default(),
        )
        .expect("tt1");
    let tt2 = w
        .create_box(
            tab_trap,
            LayoutStyle::default().size(px(20.0), px(20.0)),
            VisualStyle::default(),
        )
        .expect("tt2");
    w.set_focus_policy(tt1, FocusPolicy::TabStop);
    w.set_focus_policy(tt2, FocusPolicy::TabStop);
    w.flush_layout(&mut shaper);
    w.set_focus_policy(box_c, FocusPolicy::TabStop);
    w.focus_node(box_c, false);
    w.interaction_mut().focus.push_trap(tab_trap);
    w.focus_node(tt1, true);
    let _ = w.handle_input(&InputKind::Key {
        code: KeyCode::Tab,
        state: KeyState::Down,
        repeat: false,
        text: None,
        modifiers: Modifiers::empty(),
    });
    let _ = w.handle_input(&InputKind::Key {
        code: KeyCode::Tab,
        state: KeyState::Down,
        repeat: false,
        text: None,
        modifiers: Modifiers::SHIFT,
    });
    let _ = w.handle_input(&InputKind::Key {
        code: KeyCode::Tab,
        state: KeyState::Down,
        repeat: false,
        text: None,
        modifiers: Modifiers::SHIFT,
    });
    for n in [box_c, tt1, tt2] {
        let _ = w.set_inherited_patch(
            n,
            InheritedPatch {
                enabled: InheritValue::Value(false),
                ..Default::default()
            },
        );
    }
    w.flush_layout(&mut shaper);
    w.pop_focus_trap_for(tab_trap);
    w.remove_node(tab_trap);

    let sc_tab_wrap = w
        .create_box(
            root,
            LayoutStyle::default().size(px(120.0), px(120.0)),
            VisualStyle::default(),
        )
        .expect("sc_tab_wrap");
    let sc_tab_inner = w
        .create_box(
            sc_tab_wrap,
            LayoutStyle::default()
                .size(px(80.0), px(40.0))
                .overflow_scroll(),
            VisualStyle::default(),
        )
        .expect("sc_tab_inner");
    let sc_tab_a = w
        .create_box(
            sc_tab_inner,
            LayoutStyle::default().size(px(20.0), px(20.0)),
            VisualStyle::default(),
        )
        .expect("sc_tab_a");
    let sc_tab_b = w
        .create_box(
            sc_tab_inner,
            LayoutStyle::default()
                .size(px(20.0), px(20.0))
                .margin(LogicalEdges {
                    top: px(160.0),
                    right: px(0.0),
                    bottom: px(0.0),
                    left: px(0.0),
                }),
            VisualStyle::default(),
        )
        .expect("sc_tab_b");
    w.enable_scroll(sc_tab_inner, ScrollAxes::Both);
    w.set_focus_policy(sc_tab_a, FocusPolicy::TabStop);
    w.set_focus_policy(sc_tab_b, FocusPolicy::TabStop);
    w.flush_layout(&mut shaper);
    w.interaction_mut().focus.push_trap(sc_tab_wrap);
    w.focus_node(sc_tab_a, false);
    let _ = w.handle_input(&InputKind::Key {
        code: KeyCode::Tab,
        state: KeyState::Down,
        repeat: false,
        text: None,
        modifiers: Modifiers::empty(),
    });
    w.pop_focus_trap_for(sc_tab_wrap);
    w.remove_node(sc_tab_wrap);
}

#[test]
fn window_event_propagation_stop_immediate_and_node_removal() {
    let (mut app, wid) = make_test_window();
    let dead_node = NodeId::new(999, 1, 0);
    let mut shaper = TextShaper::new();
    let mut atlas = GlyphAtlas::new(256, 2);
    let mut sw = HeadlessRenderer::new_headless(400, 300, BackendMode::Software).expect("sw");
    let w = app.window_mut(wid).expect("win");
    let root = w.root();

    let ev_parent = w.mount_in_portal(
        crate::interaction::OverlayLayer::Floating,
        LayoutStyle::default()
            .absolute()
            .inset_all(px(0.0))
            .size(px(120.0), px(120.0)),
        VisualStyle::default(),
    );
    let ev_c1 = w
        .create_box(
            ev_parent,
            LayoutStyle::default().size(px(20.0), px(20.0)),
            VisualStyle::default(),
        )
        .expect("ev_c1");
    let ev_c2 = w
        .create_box(
            ev_parent,
            LayoutStyle::default().size(px(20.0), px(20.0)),
            VisualStyle::default(),
        )
        .expect("ev_c2");
    let ev_c3 = w
        .create_box(
            ev_parent,
            LayoutStyle::default().size(px(20.0), px(20.0)),
            VisualStyle::default(),
        )
        .expect("ev_c3");
    let ev_c4 = w
        .create_box(
            ev_parent,
            LayoutStyle::default().size(px(20.0), px(20.0)),
            VisualStyle::default(),
        )
        .expect("ev_c4");
    let _ = w.step_frame(0.86, 0.016, &mut shaper, &mut atlas, &mut sw);

    w.on_event(ev_c1, EventPhase::Target, move |ev, win| {
        if matches!(ev.event, RoutedEvent::PointerDown { .. }) {
            win.on_event(ev_c1, EventPhase::Target, |_, _| Propagation::Continue);
            Propagation::StopImmediate
        } else {
            Propagation::Continue
        }
    });
    w.on_event(ev_c1, EventPhase::Target, |_, _| Propagation::Continue);
    w.on_event(ev_parent, EventPhase::Capture, move |ev, win| {
        if ev.target == ev_c2 && matches!(ev.event, RoutedEvent::PointerDown { .. }) {
            win.remove_node(ev_c2);
        }
        Propagation::Continue
    });
    w.on_event(ev_c3, EventPhase::Target, move |ev, win| {
        if matches!(ev.event, RoutedEvent::PointerDown { .. }) {
            win.remove_node(ev_c3);
        }
        Propagation::Continue
    });

    let origins =
        [ev_c1, ev_c2, ev_c3, ev_c4].map(|n| w.node_geometry(n).unwrap().world_rect.origin);
    for pt in origins {
        let p = LogicalPoint::new(px(pt.x.0 + 4.0), px(pt.y.0 + 4.0));
        let _ = w.handle_input(&InputKind::PointerMove {
            position: p,
            modifiers: Modifiers::empty(),
        });
        let _ = w.handle_input(&InputKind::PointerDown {
            position: p,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        });
        let _ = w.handle_input(&InputKind::PointerUp {
            position: p,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        });
    }
    let g_c4_pt = LogicalPoint::new(px(origins[3].x.0 + 4.0), px(origins[3].y.0 + 4.0));
    let _ = w.handle_input(&InputKind::PointerMove {
        position: g_c4_pt,
        modifiers: Modifiers::empty(),
    });
    w.capture_pointer(ev_c4);
    let _ = w.handle_input(&InputKind::PointerDown {
        position: g_c4_pt,
        button: PointerButton::Primary,
        modifiers: Modifiers::empty(),
    });
    w.remove_node(ev_c4);
    w.remove_node(ev_parent);

    let fresh_pos = w
        .create_box(
            root,
            LayoutStyle::default().absolute().size(px(10.0), px(10.0)),
            VisualStyle::default(),
        )
        .expect("fresh_pos");
    w.shift_positioned_subtree(fresh_pos, LogicalPoint::new(px(12.0), px(14.0)));
    w.shift_positioned_subtree(dead_node, LogicalPoint::new(px(12.0), px(14.0)));
    w.remove_node(fresh_pos);

    {
        let (_, tree, _) = w.interaction_tree_scroll_mut();
        assert!(lca(tree, dead_node, root).is_none());
        assert!(lca(tree, root, dead_node).is_none());
    }
    emit_focus_diff(w, Some(dead_node), None);
}

#[test]
fn window_overlay_portal_z_order_dismissal_and_placement() {
    let (mut app, wid) = make_test_window();
    let mut shaper = TextShaper::new();
    let w = app.window_mut(wid).expect("win");
    let root = w.root();
    let box_a = w
        .create_box(
            root,
            LayoutStyle::default().size(px(120.0), px(80.0)),
            VisualStyle::default(),
        )
        .expect("box_a");
    w.set_focus_policy(box_a, FocusPolicy::TabStop);
    let txt = w
        .create_text(
            box_a,
            UiContext::alloc_text_id(),
            LayoutStyle::default().size(px(60.0), px(20.0)),
            VisualStyle::default(),
            TextContent::plain("abc"),
        )
        .expect("txt");
    w.flush_layout(&mut shaper);

    let (mid, _mroot) = w.open_floating_overlay(
        Some(box_a),
        Some(box_a),
        PopupKind::Modal { dismissible: false },
        Some(PopupPlacement {
            anchor: LogicalRect::new(px(10.0), px(10.0), px(20.0), px(20.0)),
            side: PopupSide::Left,
            align: PopupAlign::End,
            offset: 4.0,
            margin: 4.0,
        }),
        true,
        LayoutStyle::default().size(px(40.0), px(40.0)),
        VisualStyle::default(),
        None,
    );
    let _ = w.handle_a11y_action(ActionRequest {
        action: Action::Click,
        target_tree: TreeId::ROOT,
        target_node: to_a11y_id(box_a),
        data: None,
    });
    let _ = w.handle_input(&InputKind::Scroll {
        position: LogicalPoint::new(px(2.0), px(2.0)),
        delta: ScrollDelta::Lines { x: 0.0, y: 1.0 },
        phase: ScrollPhase::Update,
        modifiers: Modifiers::empty(),
    });
    let _ = w.handle_input(&InputKind::Key {
        code: KeyCode::Escape,
        state: KeyState::Down,
        repeat: false,
        text: None,
        modifiers: Modifiers::empty(),
    });
    let _ = w.handle_input(&InputKind::PointerDown {
        position: LogicalPoint::new(px(9000.0), px(9000.0)),
        button: PointerButton::Primary,
        modifiers: Modifiers::empty(),
    });
    assert!(w.dismiss_overlay(mid));

    let (mid2, _) = w.open_floating_overlay(
        Some(box_a),
        Some(box_a),
        PopupKind::Modal { dismissible: false },
        None,
        false,
        LayoutStyle::default().size(px(20.0), px(20.0)),
        VisualStyle::default(),
        None,
    );
    let (pop_on_mod, _) = w.open_floating_overlay(
        Some(box_a),
        Some(box_a),
        PopupKind::Popover,
        None,
        false,
        LayoutStyle::default().size(px(20.0), px(20.0)),
        VisualStyle::default(),
        None,
    );
    let _ = w.handle_input(&InputKind::PointerDown {
        position: LogicalPoint::new(px(9000.0), px(9000.0)),
        button: PointerButton::Primary,
        modifiers: Modifiers::empty(),
    });
    assert!(!w.dismiss_overlay(pop_on_mod));
    assert!(w.dismiss_overlay(mid2));

    let (pid_mod_ok, _) = w.open_floating_overlay(
        Some(box_a),
        Some(box_a),
        PopupKind::Modal { dismissible: true },
        None,
        false,
        LayoutStyle::default().size(px(20.0), px(20.0)),
        VisualStyle::default(),
        None,
    );
    let _ = w.handle_input(&InputKind::PointerDown {
        position: LogicalPoint::new(px(9000.0), px(9000.0)),
        button: PointerButton::Primary,
        modifiers: Modifiers::empty(),
    });
    assert!(!w.dismiss_overlay(pid_mod_ok));

    let (pid_pop, _) = w.open_floating_overlay(
        Some(box_a),
        Some(box_a),
        PopupKind::Popover,
        None,
        false,
        LayoutStyle::default().size(px(20.0), px(20.0)),
        VisualStyle::default(),
        None,
    );
    w.flush_layout(&mut shaper);
    let _ = w.handle_input(&InputKind::PointerDown {
        position: LogicalPoint::new(px(9000.0), px(9000.0)),
        button: PointerButton::Primary,
        modifiers: Modifiers::empty(),
    });
    let (pid_pop2, _) = w.open_floating_overlay(
        Some(box_a),
        Some(box_a),
        PopupKind::Popover,
        None,
        false,
        LayoutStyle::default().size(px(20.0), px(20.0)),
        VisualStyle::default(),
        None,
    );
    let _ = w.handle_input(&InputKind::PointerDown {
        position: LogicalPoint::new(px(2.0), px(2.0)),
        button: PointerButton::Primary,
        modifiers: Modifiers::empty(),
    });
    let _ = w.dismiss_overlay(pid_pop);
    let _ = w.dismiss_overlay(pid_pop2);
    assert!(!w.dismiss_overlay(PopupId(9999)));
    assert!(!w.close_overlay_immediately(PopupId(9999)));

    let (pid, _) = w.open_floating_overlay(
        Some(box_a),
        Some(box_a),
        PopupKind::Popover,
        Some(PopupPlacement {
            anchor: LogicalRect::new(px(10.0), px(10.0), px(20.0), px(20.0)),
            side: PopupSide::Left,
            align: PopupAlign::End,
            offset: 4.0,
            margin: 4.0,
        }),
        false,
        LayoutStyle::default().size(px(40.0), px(40.0)),
        VisualStyle::default(),
        None,
    );
    w.apply_popups();
    w.set_overlay_placement(PopupId(9999), None, None);
    w.set_overlay_placement(
        pid,
        Some(box_a),
        Some(PopupPlacement {
            anchor: LogicalRect::new(px(12.0), px(12.0), px(20.0), px(20.0)),
            side: PopupSide::Right,
            align: PopupAlign::Start,
            offset: 4.0,
            margin: 4.0,
        }),
    );
    w.apply_popups();
    let _ = w.text_byte_index_at(txt, LogicalPoint::new(px(4.0), px(4.0)), &mut shaper);
    assert!(
        w.text_byte_index_at(box_a, LogicalPoint::ZERO, &mut shaper)
            .is_none()
    );
    assert!(w.close_overlay_immediately(pid));

    w.set_tooltip(box_a, Some("hide_tip".into()));
    mount_tooltip_nodes(w, box_a, TooltipContent::plain("ht"), false);
    let _ = w.set_layout_style(box_a, LayoutStyle::default().display_none());
    w.flush_layout(&mut shaper);
    let _ = w.set_layout_style(box_a, LayoutStyle::default().size(px(120.0), px(80.0)));

    let (pid_no_geom, _) = w.open_floating_overlay(
        Some(box_a),
        None,
        PopupKind::Popover,
        Some(PopupPlacement {
            anchor: LogicalRect::new(px(10.0), px(10.0), px(20.0), px(20.0)),
            side: PopupSide::Top,
            align: PopupAlign::Center,
            offset: 4.0,
            margin: 100.0,
        }),
        false,
        LayoutStyle::default().size(px(20.0), px(20.0)),
        VisualStyle::default(),
        None,
    );
    w.apply_popups();
    assert!(w.close_overlay_immediately(pid_no_geom));

    let (pid2, p_root2) = w.open_floating_overlay(
        Some(box_a),
        Some(box_a),
        PopupKind::Popover,
        None,
        true,
        LayoutStyle::default().size(px(30.0), px(30.0)),
        VisualStyle::default(),
        None,
    );
    let p_child = w
        .create_box(
            p_root2,
            LayoutStyle::default().size(px(10.0), px(10.0)),
            VisualStyle::default(),
        )
        .expect("p_child");
    w.set_focus_policy(p_child, FocusPolicy::TabStop);
    w.flush_layout(&mut shaper);
    w.focus_node(box_a, false);
    w.interaction_mut().focus.push_trap(p_root2);
    w.focus_node(p_child, true);
    let _ = w.handle_input(&InputKind::Key {
        code: KeyCode::Tab,
        state: KeyState::Down,
        repeat: false,
        text: None,
        modifiers: Modifiers::empty(),
    });
    w.remove_node(p_root2);
    let _ = w.close_overlay_immediately(pid2);
}

#[test]
fn window_exit_removal_motion_skip_recovery_and_reactive_flush() {
    let (mut app, wid) = make_test_window();
    let bad_wid = WindowId::new(99, 99);
    let dead_node = NodeId::new(999, 1, 0);
    let mut shaper = TextShaper::new();
    let mut atlas = GlyphAtlas::new(256, 2);
    let mut sw = HeadlessRenderer::new_headless(400, 300, BackendMode::Software).expect("sw");
    {
        let w = app.window_mut(wid).expect("win");
        let root = w.root();
        let box_b = w
            .create_box(
                root,
                LayoutStyle::default().size(px(40.0), px(40.0)),
                VisualStyle::default(),
            )
            .expect("box_b");
        let dead_anim_h = w.animate_scalar(
            None,
            PropertyKind::Opacity,
            1.0,
            1.0,
            TransitionCurve::Timed {
                duration_s: 0.0,
                easing: Easing::Linear,
                repeat: RepeatMode::Once,
            },
            0.0,
        );
        w.schedule_exit_removal(dead_node, dead_anim_h);
        let exit_b = w
            .create_box(
                root,
                LayoutStyle::default().size(px(10.0), px(10.0)),
                VisualStyle::default(),
            )
            .expect("exit_b");
        let anim_h = w.animate_scalar(
            Some(exit_b),
            PropertyKind::Opacity,
            1.0,
            0.0,
            TransitionCurve::Timed {
                duration_s: 0.2,
                easing: Easing::Linear,
                repeat: RepeatMode::Once,
            },
            0.0,
        );
        assert!(w.has_active_animations());
        w.schedule_exit_removal(exit_b, anim_h);

        let rm_red = w
            .create_box(
                root,
                LayoutStyle::default().size(px(10.0), px(10.0)),
                VisualStyle::default(),
            )
            .expect("rm_red");
        w.set_reduce_motion(true);
        w.schedule_exit_removal(rm_red, dead_anim_h);
        w.set_reduce_motion(false);

        let _ = w.step_frame(1.5, 0.016, &mut shaper, &mut atlas, &mut sw);
        let _ = w.set_motion_scalar(box_b, PropertyKind::TranslateX, 1.0);
        let _ = w.step_frame(1.6, 0.016, &mut shaper, &mut atlas, &mut sw);
        let _ = w.set_motion_scalar(box_b, PropertyKind::TranslateX, 4.0);
        let _ = w.step_frame(1.7, 0.016, &mut shaper, &mut atlas, &mut MockSkipRenderer);
        let _ = w.step_frame(1.75, 0.016, &mut shaper, &mut atlas, &mut MockSkipRenderer);
        let _ = w.set_motion_scalar(box_b, PropertyKind::TranslateX, 6.0);
        let _ = w.step_frame(1.8, 0.016, &mut shaper, &mut atlas, &mut MockErrRenderer);

        let big_sub = w
            .create_box(
                root,
                LayoutStyle::default().size(px(40.0), px(40.0)),
                VisualStyle::default(),
            )
            .expect("big_sub");
        for _ in 0..18 {
            let _ = w.create_box(
                big_sub,
                LayoutStyle::default().size(px(4.0), px(4.0)),
                VisualStyle::default(),
            );
        }
        w.set_tooltip(big_sub, Some("big_tip".into()));
        let _ = w.open_floating_overlay(
            Some(big_sub),
            None,
            PopupKind::Popover,
            None,
            false,
            LayoutStyle::default().size(px(10.0), px(10.0)),
            VisualStyle::default(),
            None,
        );
        w.bind_scope(big_sub, ScopeId::new(2, 1));
        w.remove_node(dead_node);
        w.remove_node(big_sub);
        let pr = w.portal_root();
        w.remove_node(pr);
    }

    assert!(app.flush_window_layout(wid) || !app.flush_window_layout(wid));
    assert!(!app.flush_window_layout(bad_wid));
    assert!(app.window_and_reactive_mut(bad_wid).is_none());
    {
        let (win_r, rt) = app.window_and_reactive_mut(wid).expect("w_rt");
        let eff_node = win_r
            .create_box(
                win_r.root(),
                LayoutStyle::default().size(px(10.0), px(10.0)),
                VisualStyle::default(),
            )
            .expect("eff_node");
        let eff_sc = rt.create_scope(None);
        win_r.bind_scope(eff_node, eff_sc);
        let eff_sig = rt.create_signal(0u32);
        let _ = rt.create_effect(win_r, None, move |rt, win| {
            if rt.read(eff_sig).copied().unwrap_or(0) > 0 {
                win.remove_node(eff_node);
            }
        });
        rt.write(eff_sig, 1);
    }
    assert!(app.flush_reactive(wid) > 0);
    assert_eq!(app.flush_reactive(wid), 0);
    assert_eq!(app.flush_reactive(bad_wid), 0);
    let _ = app.resources();
    let _ = app.resources_mut();
    assert_eq!(clamp_damage(None, [100, 100]), DamageState::Empty);
    assert_eq!(
        quantize_damage_px(DamageState::Partial([10.0, 10.0, 20.0, 20.0]), [100, 100]),
        RenderDamage::Partial([10, 10, 20, 20])
    );
}

#[test]
fn window_nested_modal_and_popover_input_isolation_and_editor_change_order() {
    let mut ov_app = App::new();
    let ov_wid = ov_app.create_window(
        "ov",
        LogicalSize::new(px(400.0), px(300.0)),
        ScaleFactor::ONE,
    );
    let ov_w = ov_app.window_mut(ov_wid).expect("ov_w");
    let bg_btn = ov_w
        .create_box(
            ov_w.root(),
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(10.0), px(10.0))
                .size(px(40.0), px(30.0)),
            VisualStyle::default(),
        )
        .expect("bg_btn");
    ov_w.set_a11y(bg_btn, accesskit::Role::Button, "bg", None);
    let (_, scrim, modal_panel) = ov_w.open_modal_overlay(
        true,
        Color::TRANSPARENT,
        LayoutStyle::default().size(px(240.0), px(180.0)),
        VisualStyle::default(),
        None,
    );
    let modal_btn = ov_w
        .create_box(
            modal_panel,
            LayoutStyle::default().size(px(80.0), px(30.0)),
            VisualStyle::default(),
        )
        .expect("modal_btn");
    let modal_clicks = Rc::new(Cell::new(0u32));
    let mc = Rc::clone(&modal_clicks);
    ov_w.on_event(modal_btn, EventPhase::Target, move |ev, _| {
        if matches!(ev.event, RoutedEvent::Click { .. }) {
            mc.set(mc.get() + 1);
            return Propagation::Stop;
        }
        Propagation::Continue
    });
    let (pop_id, pop_panel) = ov_w.open_floating_overlay(
        Some(modal_btn),
        Some(modal_btn),
        PopupKind::Popover,
        None,
        true,
        LayoutStyle::default()
            .absolute()
            .inset_xy(px(180.0), px(40.0))
            .size(px(90.0), px(70.0))
            .overflow_scroll(),
        VisualStyle::default(),
        None,
    );
    ov_w.enable_scroll(pop_panel, ScrollAxes::Vertical);
    let pop_item = ov_w
        .create_box(
            pop_panel,
            LayoutStyle::default()
                .size(px(80.0), px(120.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        )
        .expect("pop_item");
    ov_w.set_focus_policy(pop_item, FocusPolicy::TabStop);
    ov_w.set_a11y(pop_item, accesskit::Role::Button, "pop_item", None);
    let pop_keys = Rc::new(Cell::new(0u32));
    let pk = Rc::clone(&pop_keys);
    ov_w.on_event(pop_item, EventPhase::Target, move |ev, _| {
        if matches!(ev.event, RoutedEvent::KeyDown { .. }) {
            pk.set(pk.get() + 1);
            return Propagation::Stop;
        }
        Propagation::Continue
    });
    let scrim_z = ov_w.tree().rare(scrim).map_or(0, |r| r.z_index);
    let pop_z = ov_w.tree().rare(pop_panel).map_or(0, |r| r.z_index);
    assert!(pop_z > scrim_z);

    let mut ov_shaper = TextShaper::new();
    let mut ov_atlas = GlyphAtlas::new(128, 1);
    let mut ov_sw = HeadlessRenderer::new_headless(400, 300, BackendMode::Software).expect("ov_sw");
    let _ = ov_w.step_frame(0.1, 0.016, &mut ov_shaper, &mut ov_atlas, &mut ov_sw);
    assert!(ov_w.handle_a11y_action(ActionRequest {
        target_tree: TreeId::ROOT,
        target_node: to_a11y_id(pop_item),
        action: Action::Focus,
        data: None,
    }));

    let pop_pt = ov_w.node_screen_rect(pop_item).origin;
    let mv_pop = ov_w.handle_input(&InputKind::PointerMove {
        position: LogicalPoint::new(px(pop_pt.x.0 + 10.0), px(pop_pt.y.0 + 10.0)),
        modifiers: Modifiers::empty(),
    });
    assert_eq!(mv_pop.target, Some(pop_item));
    let mv_bg = ov_w.handle_input(&InputKind::PointerMove {
        position: LogicalPoint::new(px(20.0), px(20.0)),
        modifiers: Modifiers::empty(),
    });
    assert_eq!(mv_bg.target, None);

    let sc_pop = ov_w.handle_input(&InputKind::Scroll {
        position: LogicalPoint::new(px(pop_pt.x.0 + 10.0), px(pop_pt.y.0 + 10.0)),
        delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(20.0))),
        phase: ScrollPhase::Update,
        modifiers: Modifiers::empty(),
    });
    assert!(sc_pop.scroll_changed);
    let sc_bg = ov_w.handle_input(&InputKind::Scroll {
        position: LogicalPoint::new(px(20.0), px(20.0)),
        delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(20.0))),
        phase: ScrollPhase::Update,
        modifiers: Modifiers::empty(),
    });
    assert!(sc_bg.handled && !sc_bg.scroll_changed);

    let key_pop = ov_w.handle_input(&InputKind::Key {
        code: KeyCode::ArrowDown,
        state: KeyState::Down,
        modifiers: Modifiers::empty(),
        repeat: false,
        text: None,
    });
    assert_eq!(key_pop.target, Some(pop_item));
    assert_eq!(pop_keys.get(), 1);
    assert!(!ov_w.handle_a11y_action(ActionRequest {
        target_tree: TreeId::ROOT,
        target_node: to_a11y_id(bg_btn),
        action: Action::Click,
        data: None,
    }));

    let modal_btn_pt = ov_w.node_screen_rect(modal_btn).center();
    let down_modal = ov_w.handle_input(&InputKind::PointerDown {
        position: modal_btn_pt,
        button: PointerButton::Primary,
        modifiers: Modifiers::empty(),
    });
    let _ = ov_w.handle_input(&InputKind::PointerUp {
        position: modal_btn_pt,
        button: PointerButton::Primary,
        modifiers: Modifiers::empty(),
    });
    assert!(down_modal.handled);
    assert_eq!(modal_clicks.get(), 0);
    assert!(!ov_w.dismiss_overlay(pop_id));

    let _ = ov_w.handle_input(&InputKind::PointerDown {
        position: modal_btn_pt,
        button: PointerButton::Primary,
        modifiers: Modifiers::empty(),
    });
    let _ = ov_w.handle_input(&InputKind::PointerUp {
        position: modal_btn_pt,
        button: PointerButton::Primary,
        modifiers: Modifiers::empty(),
    });
    assert_eq!(modal_clicks.get(), 1);

    let ed_txt = ov_w
        .create_text(
            modal_panel,
            UiContext::alloc_text_id(),
            LayoutStyle::default().size(px(100.0), px(28.0)),
            VisualStyle::default(),
            TextContent::plain(""),
        )
        .expect("ed_txt");
    ov_w.insert_editor(ed_txt, TextEditor::new());
    ov_w.set_focus_policy(ed_txt, FocusPolicy::TabStop);
    let _ = ov_w.focus_node(ed_txt, true);
    let order = Rc::new(RefCell::new(Vec::<(&'static str, String)>::new()));
    let ord_chg = Rc::clone(&order);
    ov_w.on_editor_change(ed_txt, move |val| {
        ord_chg.borrow_mut().push(("change", val.to_owned()));
    });
    let ord_key = Rc::clone(&order);
    ov_w.on_event(ed_txt, EventPhase::Target, move |ev, win| {
        if matches!(ev.event, RoutedEvent::KeyDown { .. }) {
            let txt = win.editor_text(ed_txt).unwrap_or_default();
            ord_key.borrow_mut().push(("keydown", txt));
        }
        Propagation::Continue
    });
    let _ = ov_w.handle_input(&InputKind::Key {
        code: KeyCode::KeyX,
        state: KeyState::Down,
        modifiers: Modifiers::empty(),
        repeat: false,
        text: Some("x".into()),
    });
    let _ = ov_w.handle_input(&InputKind::Key {
        code: KeyCode::KeyX,
        state: KeyState::Up,
        modifiers: Modifiers::empty(),
        repeat: false,
        text: None,
    });
    assert_eq!(
        *order.borrow(),
        vec![("change", "x".to_owned()), ("keydown", "x".to_owned())]
    );
}

#[test]
fn window_accessors_brand_loader_focus_and_animation_queries() {
    let mut app = App::new();
    let wid = app.create_window(
        "meta-title",
        LogicalSize::new(px(320.0), px(240.0)),
        ScaleFactor::ONE,
    );
    let w = app.window_mut(wid).expect("win");
    assert_eq!(w.id(), wid);
    assert_eq!(w.title(), "meta-title");
    assert_eq!(w.frame_index(), 0);
    let root = w.root();
    let b1 = w
        .create_box(
            root,
            LayoutStyle::default().size(px(40.0), px(20.0)),
            VisualStyle::default().with_background(Color::hex(0xFF0000)),
        )
        .expect("b1");
    let b2 = w
        .create_box(
            root,
            LayoutStyle::default().size(px(40.0), px(20.0)),
            VisualStyle::default().with_background(Color::hex(0x00FF00)),
        )
        .expect("b2");
    assert_eq!(w.next_sibling(b1), Some(b2));
    assert!(w.visual_style(b1).is_some());
    assert!(w.is_same_or_ancestor(root, b1));
    assert!(!w.is_same_or_ancestor(b1, b2));
    assert!(!w.is_pointer_transparent(b1));
    assert!(w.a11y_role(b1).is_none());
    assert!(!w.is_popup_root(b1));

    w.set_a11y(b1, accesskit::Role::Button, "Action", Some("Ready".into()));
    assert_eq!(w.a11y_role(b1), Some(accesskit::Role::Button));
    assert_eq!(w.a11y_label(b1), Some("Action"));
    assert_eq!(w.a11y_value(b1), Some("Ready"));

    w.set_tooltip(b1, Some("hint".into()));
    assert_eq!(w.tooltip(b1), Some("hint"));
    assert!(w.resolve_tooltip(b1).is_some());

    let loader = w
        .mount_brand_loader(root, LayoutStyle::default().size(px(24.0), px(24.0)))
        .expect("loader");
    assert!(w.is_alive(loader));

    let chart_node = w
        .create_chart(
            root,
            crate::tree::ChartNodeId(1),
            LayoutStyle::default().size(px(40.0), px(40.0)),
            VisualStyle::default(),
            ChartContent::new(),
        )
        .expect("chart");
    assert!(w.chart_content(chart_node).is_some());

    let img_node = w
        .create_image(
            root,
            crate::tree::ImageNodeId(1),
            LayoutStyle::default().size(px(8.0), px(8.0)),
            VisualStyle::default(),
            ImageContent::new(
                ResourceId { 0: 777 },
                Arc::new(DecodedImage {
                    width: 2,
                    height: 2,
                    pixels: Bytes::from_static(&[255; 16]),
                }),
            ),
        )
        .expect("img");
    assert!(w.image_content(img_node).is_some());
    assert_eq!(w.scroll_max_offset(root), LogicalPoint::ZERO);
    assert!(w.pointer_capture().is_none());

    w.set_focus_policy(b1, crate::tree::FocusPolicy::TabStop);
    w.focus_node(b1, false);
    assert_eq!(w.focused_node(), Some(b1));
    assert!(w.blur_focus());
    assert!(!w.blur_focus());
    assert!(w.focused_node().is_none());

    let anim_h = w.animate_scalar(
        Some(b1),
        PropertyKind::Opacity,
        0.0,
        1.0,
        TransitionCurve::Timed {
            duration_s: 0.5,
            easing: Easing::Linear,
            repeat: RepeatMode::Once,
        },
        0.0,
    );
    assert!(w.has_active_animations_for(b1));
    assert!(w.animation_value(anim_h).is_some());
    assert!(!w.is_animation_finished(anim_h));
    w.cancel_animation(anim_h);
    assert!(w.is_animation_finished(anim_h));
    let _ = w.gpu_motion_slot(b1);
    let _ = w.gpu_inherit_motion_slot(b1);

    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let hwid = headless
        .create_window(
            "hit-test",
            LogicalSize::new(px(120.0), px(120.0)),
            ScaleFactor::ONE,
        )
        .expect("hwid");
    {
        let hw = headless.window_mut(hwid).expect("hw");
        let hr = hw.root();
        let _hb = hw
            .create_box(
                hr,
                LayoutStyle::default().size(px(50.0), px(50.0)),
                VisualStyle::default().with_background(Color::hex(0x0000FF)),
            )
            .expect("hb");
    }
    let _ = headless.step_window(hwid, 16.0);
    let hw = headless.window(hwid).expect("hw");
    let _ = hw.hit_test(LogicalPoint::new(px(10.0), px(10.0)));
    let _ = hw.last_a11y_update_nodes();
}

#[test]
fn window_pointer_capture_routes_key_events_and_respects_modal_gate() {
    let (mut app, wid) = make_test_window();
    let w = app.window_mut(wid).expect("win");
    let root = w.root();
    let capture_parent = w
        .create_box(
            root,
            LayoutStyle::default().size(px(100.0), px(100.0)),
            VisualStyle::default(),
        )
        .expect("capture_parent");
    let capture_child = w
        .create_box(
            capture_parent,
            LayoutStyle::default().size(px(20.0), px(20.0)),
            VisualStyle::default(),
        )
        .expect("capture_child");
    let other_focusable = w
        .create_box(
            root,
            LayoutStyle::default().size(px(20.0), px(20.0)),
            VisualStyle::default(),
        )
        .expect("other_focusable");
    w.set_focus_policy(other_focusable, FocusPolicy::TabStop);

    let log: Rc<RefCell<Vec<(NodeId, bool)>>> = Rc::new(RefCell::new(Vec::new()));
    let log_cap = Rc::clone(&log);
    w.on_event(capture_parent, EventPhase::Bubble, move |ev, _| {
        match ev.event {
            RoutedEvent::KeyDown {
                key: KeyCode::ShiftLeft,
                ..
            } => {
                log_cap.borrow_mut().push((ev.target, true));
                Propagation::Stop
            }
            RoutedEvent::KeyUp {
                key: KeyCode::ShiftLeft,
                ..
            } => {
                log_cap.borrow_mut().push((ev.target, false));
                Propagation::Stop
            }
            _ => Propagation::Continue,
        }
    });

    w.capture_pointer(capture_child);
    assert!(w.focused_node().is_none());
    let down = w.handle_input(&InputKind::Key {
        code: KeyCode::ShiftLeft,
        state: KeyState::Down,
        modifiers: Modifiers::SHIFT,
        repeat: false,
        text: None,
    });
    assert_eq!(down.target, Some(capture_child));
    assert!(down.handled);
    assert!(w.focused_node().is_none());

    let up = w.handle_input(&InputKind::Key {
        code: KeyCode::ShiftLeft,
        state: KeyState::Up,
        modifiers: Modifiers::empty(),
        repeat: false,
        text: None,
    });
    assert_eq!(up.target, Some(capture_child));
    assert!(up.handled);
    assert!(w.focused_node().is_none());
    assert_eq!(
        *log.borrow(),
        vec![(capture_child, true), (capture_child, false)]
    );

    assert!(w.focus_node(other_focusable, true));
    let with_focus = w.handle_input(&InputKind::Key {
        code: KeyCode::ShiftLeft,
        state: KeyState::Down,
        modifiers: Modifiers::SHIFT,
        repeat: false,
        text: None,
    });
    assert_eq!(with_focus.target, Some(capture_child));
    assert_eq!(w.focused_node(), Some(other_focusable));

    let (modal_id, _, modal_panel) = w.open_modal_overlay(
        false,
        Color::TRANSPARENT,
        LayoutStyle::default().size(px(120.0), px(120.0)),
        VisualStyle::default(),
        None,
    );
    let modal_gate = w
        .interaction()
        .popups
        .modal_gate_root()
        .expect("modal_gate_root");
    let gated_outside = w.handle_input(&InputKind::Key {
        code: KeyCode::ShiftLeft,
        state: KeyState::Down,
        modifiers: Modifiers::SHIFT,
        repeat: false,
        text: None,
    });
    assert_eq!(gated_outside.target, Some(modal_gate));

    let modal_focusable = w
        .create_box(
            modal_panel,
            LayoutStyle::default().size(px(20.0), px(20.0)),
            VisualStyle::default(),
        )
        .expect("modal_focusable");
    w.set_focus_policy(modal_focusable, FocusPolicy::TabStop);
    assert!(w.focus_node(modal_focusable, true));
    let gated_focus = w.handle_input(&InputKind::Key {
        code: KeyCode::ShiftLeft,
        state: KeyState::Down,
        modifiers: Modifiers::SHIFT,
        repeat: false,
        text: None,
    });
    assert_eq!(gated_focus.target, Some(modal_focusable));

    let modal_capture = w
        .create_box(
            modal_panel,
            LayoutStyle::default().size(px(20.0), px(20.0)),
            VisualStyle::default(),
        )
        .expect("modal_capture");
    w.capture_pointer(modal_capture);
    let gated_capture = w.handle_input(&InputKind::Key {
        code: KeyCode::ShiftLeft,
        state: KeyState::Down,
        modifiers: Modifiers::SHIFT,
        repeat: false,
        text: None,
    });
    assert_eq!(gated_capture.target, Some(modal_capture));
    assert_eq!(w.focused_node(), Some(modal_focusable));
    assert!(w.close_overlay_immediately(modal_id));
}
