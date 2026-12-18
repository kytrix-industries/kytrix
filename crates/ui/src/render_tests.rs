use std::{collections::VecDeque, sync::Arc};

use smol_str::SmolStr;

use crate::{
    animation::{AnimationTimeline, MotionTable, PropertyKind},
    app::{App, DamageState, clamp_damage, quantize_damage_px},
    chart::{GpuChartGlow, GpuChartVertex, TessellatedChart},
    color::Color,
    error::RenderError,
    event::{InputKind, Modifiers},
    headless::{HeadlessApp, HeadlessBackend, RenderStats, RgbaImage},
    math::{Affine2D, LogicalPoint, LogicalSize, ScaleFactor, Vec2, px},
    render::{
        capacity::{
            AUX_TARGET_QUANTUM, BackendMode, BufferDamage, DamageTracker, SURFACE_CAPACITY_QUANTUM,
            clamp_u32_rect, expand_u32_rect_for_f32, quantize_aux_capacity,
            quantize_surface_capacity, rect_u32_overlaps_f32_padded, rects_overlap_padded,
            select_adapter_mode, should_trim_capacity, surface_err, union_u32_rect,
            uv_subregion_params,
        },
        types::{RenderDamage, RendererBackend},
    },
    scene::{BackdropBlurItem, ChartDrawItem, DisplayList, EffectQuad, TexQuad, TexSource},
    style::{Clip, FocusRingStyle, LayoutStyle, ShadowStyle, VisualStyle},
    text::{atlas::GlyphAtlas, edit::TextEditor, shaper::TextContent},
    tree::{FocusPolicy, TextNodeId},
};

struct MinimalBackend(u64);

impl RendererBackend for MinimalBackend {
    fn backend_name(&self) -> &'static str {
        "minimal"
    }

    fn completed_fence(&self) -> u64 {
        self.0
    }

    fn render_frame(
        &mut self,
        _dl: &DisplayList,
        _motion: &MotionTable,
        _atlas: &mut GlyphAtlas,
    ) -> Result<RenderStats, RenderError> {
        self.0 += 1;
        Ok(RenderStats::default())
    }

    fn readback(&mut self) -> Result<RgbaImage, RenderError> {
        Ok(RgbaImage {
            width: 1,
            height: 1,
            pixels: vec![0; 4],
        })
    }
}

struct RecordingBackend {
    pending: RenderDamage,
    recorded: Vec<RenderDamage>,
    skips: VecDeque<bool>,
    fence: u64,
}

impl RecordingBackend {
    fn new() -> Self {
        Self {
            pending: RenderDamage::Full,
            recorded: Vec::new(),
            skips: VecDeque::new(),
            fence: 0,
        }
    }
}

impl RendererBackend for RecordingBackend {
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

#[test]
fn buffer_damage_union_and_threshold_promotion() {
    let d_empty = RenderDamage::Empty;
    let d_part = RenderDamage::Partial([10, 10, 20, 20]);
    let d_full = RenderDamage::Full;
    assert_eq!(d_part, RenderDamage::Partial([10, 10, 20, 20]));
    assert_ne!(d_empty, d_part);
    assert_ne!(d_part, d_full);

    let mut bd = BufferDamage::Clean;
    assert_eq!(bd.into_render_damage((100, 100)), RenderDamage::Empty);
    bd.union_with(RenderDamage::Empty);
    assert_eq!(bd.into_render_damage((100, 100)), RenderDamage::Empty);
    bd.union_with(RenderDamage::Partial([10, 10, 0, 10]));
    assert_eq!(bd.into_render_damage((100, 100)), RenderDamage::Empty);
    bd.union_with(RenderDamage::Partial([10, 10, 10, 0]));
    assert_eq!(bd.into_render_damage((100, 100)), RenderDamage::Empty);

    bd.union_with(RenderDamage::Partial([10, 10, 20, 20]));
    assert_eq!(
        bd.into_render_damage((100, 100)),
        RenderDamage::Partial([10, 10, 20, 20])
    );
    bd.union_with(RenderDamage::Empty);
    bd.union_with(RenderDamage::Partial([20, 20, 20, 20]));
    assert_eq!(
        bd.into_render_damage((100, 100)),
        RenderDamage::Partial([10, 10, 30, 30])
    );
    assert_eq!(
        BufferDamage::Rect([200, 200, 10, 10]).into_render_damage((100, 100)),
        RenderDamage::Empty
    );
    bd.union_with(RenderDamage::Partial([0, 0, 95, 95]));
    assert_eq!(bd.into_render_damage((100, 100)), RenderDamage::Full);
    bd.union_with(RenderDamage::Full);
    assert_eq!(bd.into_render_damage((100, 100)), RenderDamage::Full);
    bd.union_with(RenderDamage::Partial([1, 1, 2, 2]));
    assert_eq!(bd.into_render_damage((100, 100)), RenderDamage::Full);
}

#[test]
fn damage_tracker_tracks_per_slot_and_present_history() {
    let mut tracker = DamageTracker::new(3);
    assert_eq!(tracker.render_rect_for(0, (200, 200)), RenderDamage::Full);
    assert_eq!(tracker.present_rect_for((200, 200)), RenderDamage::Full);
    tracker.mark_rendered(0);
    tracker.mark_rendered(1);
    tracker.mark_rendered(2);
    assert_eq!(tracker.present_rect_for((200, 200)), RenderDamage::Full);
    tracker.mark_presented();
    assert_eq!(tracker.render_rect_for(0, (200, 200)), RenderDamage::Empty);
    assert_eq!(tracker.present_rect_for((200, 200)), RenderDamage::Empty);

    tracker.record_frame_damage(RenderDamage::Empty);
    assert_eq!(tracker.render_rect_for(0, (200, 200)), RenderDamage::Empty);
    assert_eq!(tracker.present_rect_for((200, 200)), RenderDamage::Empty);

    tracker.record_frame_damage(RenderDamage::Partial([250, 250, 20, 20]));
    assert_eq!(tracker.render_rect_for(0, (200, 200)), RenderDamage::Empty);
    assert_eq!(tracker.present_rect_for((200, 200)), RenderDamage::Empty);
    tracker.mark_rendered(0);
    tracker.mark_rendered(1);
    tracker.mark_rendered(2);
    tracker.mark_presented();

    tracker.record_frame_damage(RenderDamage::Partial([10, 10, 20, 20]));
    assert_eq!(
        tracker.render_rect_for(0, (200, 200)),
        RenderDamage::Partial([10, 10, 20, 20])
    );
    assert_eq!(
        tracker.present_rect_for((200, 200)),
        RenderDamage::Partial([10, 10, 20, 20])
    );

    tracker.record_frame_damage(RenderDamage::Partial([50, 50, 20, 20]));
    assert_eq!(
        tracker.render_rect_for(0, (200, 200)),
        RenderDamage::Partial([10, 10, 60, 60])
    );
    assert_eq!(
        tracker.present_rect_for((200, 200)),
        RenderDamage::Partial([10, 10, 60, 60])
    );

    tracker.mark_rendered(0);
    tracker.record_frame_damage(RenderDamage::Partial([80, 10, 10, 10]));
    assert_eq!(
        tracker.render_rect_for(0, (200, 200)),
        RenderDamage::Partial([80, 10, 10, 10])
    );
    assert_eq!(
        tracker.render_rect_for(1, (200, 200)),
        RenderDamage::Partial([10, 10, 80, 60])
    );
    assert_eq!(
        tracker.present_rect_for((200, 200)),
        RenderDamage::Partial([10, 10, 80, 60])
    );

    tracker.mark_rendered(1);
    tracker.mark_presented();
    assert_eq!(tracker.present_rect_for((200, 200)), RenderDamage::Empty);

    tracker.record_frame_damage(RenderDamage::Full);
    assert_eq!(tracker.render_rect_for(0, (200, 200)), RenderDamage::Full);
    assert_eq!(tracker.present_rect_for((200, 200)), RenderDamage::Full);

    tracker.mark_presented();
    tracker.invalidate_all();
    assert_eq!(tracker.render_rect_for(0, (200, 200)), RenderDamage::Full);
    assert_eq!(tracker.present_rect_for((200, 200)), RenderDamage::Full);
}

#[test]
fn renderer_backend_trait_defaults_and_adapter_mode_selection() {
    let mut mb = MinimalBackend(0);
    let dl = DisplayList::default();
    let mot = MotionTable::default();
    let mut atl = GlyphAtlas::default();
    mb.set_frame_damage(RenderDamage::Partial([0, 0, 8, 8]));
    mb.set_in_modal_loop(true);
    assert!(mb.resize_surface(10, 10).is_ok());
    assert!(mb.trim_idle_resources().is_ok());
    assert_eq!(mb.last_gpu_time_us(), 0.0);
    assert!(mb.render_motion_only(&dl, &mot, &mut atl).is_ok());
    assert_eq!(mb.completed_fence(), 1);
    assert_eq!(mb.backend_name(), "minimal");
    assert!(mb.readback().is_ok());

    let mode = BackendMode::default();
    assert_eq!(mode, BackendMode::Auto);
    assert!(!select_adapter_mode(BackendMode::Hardware, Ok::<bool, ()>).unwrap());
    assert!(select_adapter_mode(BackendMode::Software, Ok::<bool, ()>).unwrap());
    assert!(
        select_adapter_mode(BackendMode::Auto, |fb| if fb { Ok(true) } else { Err(()) }).unwrap()
    );
    assert!(select_adapter_mode(BackendMode::Auto, |_| Err::<(), ()>(())).is_err());

    #[cfg(not(target_os = "windows"))]
    {
        use crate::render::capacity::{device_init_err, readback_err};
        assert!(matches!(device_init_err("e"), RenderError::DeviceInit(_)));
        assert!(matches!(readback_err("e"), RenderError::Readback(_)));
    }
    assert_eq!(
        std::mem::discriminant(&surface_err("e")),
        std::mem::discriminant(&RenderError::Surface(SmolStr::default()))
    );
}

#[test]
fn capacity_quantization_trim_and_rect_helpers() {
    assert_eq!(
        quantize_surface_capacity((100, 100), (0, 0), 16384),
        (512, 512)
    );
    assert_eq!(
        quantize_surface_capacity((300, 300), (512, 512), 16384),
        (1024, 1024)
    );
    assert_eq!(
        quantize_surface_capacity((2000, 2000), (0, 0), 1024),
        (1024, 1024)
    );
    assert_eq!(quantize_aux_capacity((400, 400), (0, 0)), (512, 512));
    assert_eq!(
        quantize_aux_capacity((400, 400), (1024, 1024)),
        (1024, 1024)
    );
    assert!(!should_trim_capacity(
        (0, 512),
        (512, 512),
        AUX_TARGET_QUANTUM
    ));
    assert!(!should_trim_capacity(
        (512, 0),
        (512, 512),
        AUX_TARGET_QUANTUM
    ));
    assert!(!should_trim_capacity(
        (512, 512),
        (512, 512),
        AUX_TARGET_QUANTUM
    ));
    assert!(should_trim_capacity(
        (2048, 1024),
        (1024, 1024),
        SURFACE_CAPACITY_QUANTUM
    ));
    assert!(should_trim_capacity(
        (1024, 2048),
        (1024, 1024),
        SURFACE_CAPACITY_QUANTUM
    ));
    assert!(should_trim_capacity((1024, 1024), (512, 512), 2048));
    assert!(!should_trim_capacity((1024, 1024), (1024, 768), 512));

    let (scale, lo, hi) = uv_subregion_params((100, 200), (200, 400));
    assert!((scale[0] - 0.5).abs() < 1e-5);
    assert!((scale[1] - 0.5).abs() < 1e-5);
    assert!(lo[0] > 0.0 && hi[0] < 0.5);

    assert!(rects_overlap_padded(
        [10.0, 10.0, 20.0, 20.0],
        [32.0, 10.0, 10.0, 10.0],
        5.0
    ));
    assert!(!rects_overlap_padded(
        [10.0, 10.0, 20.0, 20.0],
        [50.0, 10.0, 10.0, 10.0],
        5.0
    ));
    assert!(rect_u32_overlaps_f32_padded(
        [10, 10, 20, 20],
        [28.0, 12.0, 10.0, 10.0],
        4.0
    ));
    assert_eq!(
        union_u32_rect([10, 20, 30, 40], [25, 10, 50, 20]),
        [10, 10, 65, 50]
    );
    assert_eq!(
        clamp_u32_rect([90, 90, 50, 50], (100, 100)),
        Some([90, 90, 10, 10])
    );
    assert_eq!(clamp_u32_rect([100, 100, 10, 10], (100, 100)), None);
    assert_eq!(
        expand_u32_rect_for_f32([10, 10, 10, 10], [20.0, 20.0, 10.0, 10.0], 4.0, (100, 100)),
        [10, 10, 24, 24]
    );
}

#[test]
fn damage_state_clamp_and_quantize_px() {
    let d_empty = DamageState::Empty;
    let d_part = DamageState::Partial([10.4, 20.2, 30.1, 40.3]);
    let d_full = DamageState::Full;
    assert_eq!(d_part, DamageState::Partial([10.4, 20.2, 30.1, 40.3]));
    assert_ne!(d_empty, d_full);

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
}

#[test]
fn app_step_handles_offscreen_dirty_and_skipped_frame_retries() {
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
    let mut rb = RecordingBackend::new();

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
    assert_eq!(rb.backend_name(), "rec");
    assert!(rb.completed_fence() > 0);
    assert!(rb.readback().is_err());
}

#[test]
fn motion_table_damage_expands_for_focus_ring_shadow_chart_glow_and_backdrop() {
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
        assert_eq!(Clip::None, Clip::None);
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
        Affine2D::IDENTITY,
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
        Affine2D::IDENTITY,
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
        Affine2D::IDENTITY,
        false,
    );

    let mut dl = DisplayList::default();
    dl.reset([400, 400], Color::BLACK);
    let inner_clip = dl.push_clip([30.0, 30.0, 160.0, 160.0], [0.0; 4], i_parent);
    let nested_clip = dl.push_clip([35.0, 35.0, 150.0, 150.0], [0.0; 4], i_parent);
    assert!(nested_clip > inner_clip);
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
    assert!(dmg[0] <= 31.0);
    assert!(dmg[1] <= 31.0);
    assert!(dmg[0] + dmg[2] >= 180.0);
    assert!(dmg[1] + dmg[3] >= 247.0);
}

#[test]
fn wake_deadline_combines_caret_blink_and_tooltip_dwell() {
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
}
