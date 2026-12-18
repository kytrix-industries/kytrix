use std::sync::Arc;

use bytes::Bytes;
use smol_str::SmolStr;

use crate::{
    capacity::{
        AUX_TARGET_QUANTUM, BackendMode, BufferDamage, DamageTracker, SURFACE_CAPACITY_QUANTUM,
        clamp_u32_rect, expand_u32_rect_for_f32, quantize_aux_capacity, quantize_surface_capacity,
        rect_u32_overlaps_f32_padded, rects_overlap_padded, select_adapter_mode,
        should_trim_capacity, surface_err, union_u32_rect, uv_subregion_params,
    },
    color::{linear_to_srgb_u8, nth_root, pow_u32, premultiply_linear_srgba8, srgb_u8_to_linear},
    error::RenderError,
    packet::{
        AtlasDirtyRectRef, AtlasKind, AtlasPageRef, AtlasSource, BatchPlan, DecodedImage,
        EffectQuad, FramePacket, GpuMotionSlot, ImageDiffMetrics, RegionStats, RenderBatch,
        RenderDamage, RgbaImage, TessellatedChart, TexQuad, TexSource,
    },
};

struct MockAtlas {
    page_pixels: Vec<u8>,
}

impl AtlasSource for MockAtlas {
    fn current_seq(&self) -> u64 {
        1
    }

    fn page_size(&self) -> u16 {
        8
    }

    fn page_count(&self) -> usize {
        1
    }

    fn page_ref(&self, page: u16) -> Option<AtlasPageRef<'_>> {
        (page == 0).then_some(AtlasPageRef {
            kind: AtlasKind::Mask,
            size: 8,
            epoch: 1,
            revision: 1,
            pixels: &self.page_pixels,
        })
    }

    fn for_each_dirty_rect_since(
        &self,
        _after_seq: u64,
        _f: &mut dyn FnMut(AtlasDirtyRectRef<'_>),
    ) -> Option<()> {
        Some(())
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
    assert_eq!(
        BufferDamage::Clean.into_render_damage((0, 0)),
        RenderDamage::Empty
    );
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
    assert_eq!(tracker.render_rect_for(99, (200, 200)), RenderDamage::Full);
    assert_eq!(tracker.present_rect_for((200, 200)), RenderDamage::Full);
    tracker.mark_rendered(0);
    tracker.mark_rendered(1);
    tracker.mark_rendered(2);
    tracker.mark_rendered(99);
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
fn adapter_mode_and_error_helpers() {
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
        use crate::capacity::{device_init_err, readback_err};
        assert!(matches!(device_init_err("e"), RenderError::DeviceInit(_)));
        assert!(matches!(readback_err("e"), RenderError::Readback(_)));
    }
    assert_eq!(
        std::mem::discriminant(&surface_err("e")),
        std::mem::discriminant(&RenderError::Surface(SmolStr::default()))
    );

    let e_no = RenderError::NoAdapter;
    let e_dev = RenderError::DeviceInit("d".into());
    let e_surf = RenderError::Surface("s".into());
    let e_rb = RenderError::Readback("r".into());
    assert_eq!(e_no.to_string(), "no compatible GPU adapter found");
    assert_eq!(e_dev.to_string(), "GPU device initialization failed: d");
    assert_eq!(e_surf.to_string(), "surface configuration failed: s");
    assert_eq!(e_rb.to_string(), "readback failed: r");
    assert_ne!(e_no, e_dev);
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
    assert_eq!(
        expand_u32_rect_for_f32([10, 10, 10, 10], [12.0, 12.0, 2.0, 2.0], 1.0, (100, 100)),
        [10, 10, 10, 10]
    );
    assert_eq!(
        expand_u32_rect_for_f32([10, 10, 10, 10], [-20.0, -20.0, 5.0, 5.0], 1.0, (100, 100)),
        [0, 0, 20, 20]
    );
}

#[test]
fn color_conversion_and_premultiplication() {
    assert_eq!(srgb_u8_to_linear(0), 0.0);
    assert!((srgb_u8_to_linear(255) - 1.0).abs() < 1e-6);
    assert!(srgb_u8_to_linear(128) > 0.2 && srgb_u8_to_linear(128) < 0.25);

    assert_eq!(linear_to_srgb_u8(-0.5), 0);
    assert_eq!(linear_to_srgb_u8(f32::NAN), 0);
    assert_eq!(linear_to_srgb_u8(1.5), 255);
    for v in 0..=255u8 {
        let lin = srgb_u8_to_linear(v);
        assert_eq!(linear_to_srgb_u8(lin), v);
    }

    let mut rgba = vec![200, 100, 50, 0, 200, 100, 50, 255, 255, 128, 0, 128, 10, 20];
    premultiply_linear_srgba8(&mut rgba);
    assert_eq!(&rgba[0..4], &[0, 0, 0, 0]);
    assert_eq!(&rgba[4..8], &[200, 100, 50, 255]);
    assert_eq!(rgba[11], 128);
    assert!(rgba[8] > 180 && rgba[8] < 210);
    assert_eq!(&rgba[12..14], &[10, 20]);

    assert_eq!(
        pow_u32(std::hint::black_box(2.0), std::hint::black_box(5)),
        32.0
    );
    assert_eq!(
        pow_u32(std::hint::black_box(3.0), std::hint::black_box(0)),
        1.0
    );
    assert_eq!(
        nth_root(std::hint::black_box(-1.0), std::hint::black_box(5)),
        0.0
    );
    assert!((nth_root(std::hint::black_box(32.0), std::hint::black_box(5)) - 2.0).abs() < 1e-12);
}

#[test]
fn packet_pod_methods_and_image_helpers() {
    let q = EffectQuad::solid([1.0, 2.0, 30.0, 40.0], [4.0; 4], [1.0; 4], 2, 3);
    assert_eq!(q.flags(), 0);
    assert_eq!(q.meta[1], 2);
    assert_eq!(q.meta[2], 3);

    let g_mask = TexQuad::glyph([5.0, 6.0], [8, 16, 12, 14], 64.0, [1.0; 4], 1, 2, false);
    assert_eq!(g_mask.meta, [1, 2, TexQuad::MODE_MASK, 0]);
    let g_color = TexQuad::glyph([5.0, 6.0], [8, 16, 12, 14], 0.0, [1.0; 4], 1, 2, true);
    assert_eq!(g_color.meta, [1, 2, TexQuad::MODE_COLOR, 0]);

    let m = GpuMotionSlot {
        affine_row0: [2.0, 0.0, 10.0, 0.75],
        affine_row1: [0.0, 3.0, 20.0, 0.0],
        color_override: [1.0; 4],
        border_override: [0.5; 4],
        rect_override: [1.0, 2.0, 3.0, 4.0],
        params: [0.6, 1.0, 2.0, 1.0],
    };
    assert!((m.custom_scalar() - 0.75).abs() < 1e-6);
    assert!(m.has_rect_override());
    assert!((m.opacity() - 0.6).abs() < 1e-6);
    let raw = m.affine_raw();
    assert!(!GpuMotionSlot::is_affine_identity_raw(raw));
    assert!(GpuMotionSlot::is_affine_identity_raw(
        GpuMotionSlot::IDENTITY.affine_raw()
    ));
    assert_eq!(
        GpuMotionSlot::transform_rect_with_raw([1.0, 2.0, 3.0, 4.0], raw),
        [12.0, 26.0, 6.0, 12.0]
    );
    let no_paint = m.without_paint_overrides();
    assert_eq!(no_paint.custom_scalar(), 0.0);
    assert!(!no_paint.has_rect_override());
    assert!((no_paint.opacity() - 0.6).abs() < 1e-6);
    let no_op = m.without_opacity();
    assert!((no_op.opacity() - 1.0).abs() < 1e-6);
    let clean = m.without_opacity_and_overrides();
    assert_eq!(clean.opacity(), 1.0);
    assert!(!clean.has_rect_override());

    let img_srgb = DecodedImage::from_srgb_rgba8(1, 1, vec![255, 255, 255, 128]);
    assert_eq!(img_srgb.byte_len(), 4);
    let img_pre = DecodedImage::from_linear_premul_srgba8(1, 1, Bytes::from_static(&[1, 2, 3, 4]));
    assert_eq!(img_pre.byte_len(), 4);
    let img_bad = DecodedImage::from_linear_premul_srgba8(2, 2, Bytes::from_static(&[1, 2, 3, 4]));
    assert_eq!(
        (img_bad.width, img_bad.height, img_bad.byte_len()),
        (0, 0, 0)
    );

    let mut chart = TessellatedChart::default();
    assert!(chart.is_empty());
    assert!(!chart.has_content());
    chart.indices.extend_from_slice(&[0, 1, 2]);
    assert!(!chart.is_empty());
    assert!(chart.has_content());

    let atlas = MockAtlas {
        page_pixels: vec![0; 64],
    };
    assert_eq!(atlas.page_used_height(0), Some(8));
    assert_eq!(atlas.page_used_height(1), None);

    let img_a = RgbaImage {
        width: 2,
        height: 2,
        pixels: vec![
            10, 20, 30, 255, 10, 20, 30, 255, 200, 210, 220, 255, 10, 20, 30, 255,
        ],
    };
    assert_eq!(img_a.pixel_at(5, 0), [0; 4]);
    assert_eq!(img_a.pixel_at(0, 1), [200, 210, 220, 255]);
    let rs = img_a.region_stats(0, 0, 2, 2, [10, 20, 30, 255], 2);
    assert_eq!(rs.pixel_count, 4);
    assert_eq!(rs.non_bg_pixels, 1);
    assert!((rs.non_bg_ratio() - 0.25).abs() < 1e-6);
    assert_eq!(
        img_a.region_stats(5, 5, 2, 2, [0; 4], 0).non_bg_ratio(),
        0.0
    );
    assert_eq!(RegionStats::default().non_bg_ratio(), 0.0);

    let img_b = RgbaImage {
        width: 2,
        height: 2,
        pixels: vec![
            10, 20, 30, 255, 10, 20, 30, 255, 10, 20, 30, 255, 10, 20, 30, 255,
        ],
    };
    let diff = img_a.diff(&img_b, 0).unwrap();
    assert_eq!(diff.differing_pixels, 1);
    assert!((diff.differing_ratio() - 0.25).abs() < 1e-6);
    let empty_img = RgbaImage {
        width: 0,
        height: 0,
        pixels: vec![],
    };
    assert_eq!(
        empty_img.diff(&empty_img, 0).unwrap().differing_ratio(),
        0.0
    );
    assert!(img_a.diff(&empty_img, 0).is_err());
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

    let tmp = tempfile::tempdir().unwrap();
    let png_path = tmp.path().join("sub").join("out.png");
    img_a.save_png(&png_path).unwrap();
    assert!(png_path.exists());
    assert!(empty_img.save_png(tmp.path().join("empty.png")).is_err());
}

#[test]
fn batch_plan_rebuilds_merges_and_flushes_overlaps() {
    let mut fx_quad = EffectQuad::solid([10.0, 10.0, 30.0, 30.0], [2.0; 4], [1.0; 4], 0, 1);
    fx_quad.meta[3] = 1;
    fx_quad.metrics = [0.0, 4.0, 2.0, 0.0, 3.0, 1.0];
    let quads = [
        EffectQuad::solid([10.0, 10.0, 30.0, 30.0], [0.0; 4], [1.0; 4], 0, 1),
        fx_quad,
        EffectQuad::solid([200.0, 200.0, 20.0, 20.0], [0.0; 4], [1.0; 4], 0, 2),
        EffectQuad::solid([10.0, 10.0, 30.0, 30.0], [0.0; 4], [1.0; 4], 0, 0),
    ];
    let tex_quads = [
        TexQuad::glyph([10.0, 10.0], [0, 0, 20, 20], 64.0, [1.0; 4], 0, 0, false),
        TexQuad::glyph([120.0, 10.0], [0, 0, 20, 20], 64.0, [1.0; 4], 0, 0, true),
        TexQuad::glyph([15.0, 15.0], [0, 0, 16, 16], 64.0, [1.0; 4], 0, 0, false),
        TexQuad {
            rect: [10.0, 10.0, 10.0, 10.0],
            uv: [0.0, 0.0, 1.0, 1.0],
            color: [1.0; 4],
            radii: [0.0; 4],
            meta: [0, 2, TexQuad::MODE_IMAGE, 0],
        },
    ];
    let mut anim_slot = GpuMotionSlot::IDENTITY;
    anim_slot.affine_row0[2] = 5.0;
    let motion_slots = [GpuMotionSlot::IDENTITY, GpuMotionSlot::IDENTITY, anim_slot];
    let motion_affine_animated = [false, false, true];
    let items = [
        RenderBatch::TexQuads {
            start: 0,
            count: 0,
            source: TexSource::Atlas(0),
        },
        RenderBatch::TexQuads {
            start: 0,
            count: 1,
            source: TexSource::Atlas(0),
        },
        RenderBatch::TexQuads {
            start: 1,
            count: 1,
            source: TexSource::Atlas(1),
        },
        RenderBatch::TexQuads {
            start: 2,
            count: 1,
            source: TexSource::Atlas(0),
        },
        RenderBatch::Quads { start: 0, count: 1 },
        RenderBatch::Quads { start: 1, count: 1 },
        RenderBatch::Quads { start: 2, count: 2 },
        RenderBatch::TexQuads {
            start: 3,
            count: 1,
            source: TexSource::Image(7),
        },
        RenderBatch::PushLayer {
            bounds: [0.0, 0.0, 100.0, 100.0],
            opacity: 0.5,
            clip_id: 0,
            motion_id: 0,
        },
        RenderBatch::PopLayer,
    ];
    let packet = FramePacket {
        viewport_px: [256, 256],
        quads: &quads,
        tex_quads: &tex_quads,
        items: &items,
        motion_slots: &motion_slots,
        motion_affine_animated: &motion_affine_animated,
        ..FramePacket::default()
    };
    assert_eq!(packet.motion_slot(0), GpuMotionSlot::IDENTITY);
    assert_eq!(packet.motion_slot(99), GpuMotionSlot::IDENTITY);
    assert!(packet.is_motion_affine_animated(2));
    assert!(!packet.is_motion_affine_animated(99));

    let mut plan = BatchPlan::default();
    plan.rebuild(&packet);
    plan.rebuild(&packet);
    let stats = plan.stats(12, 64, 99, "test");
    assert_eq!(stats.solid_quads, 3);
    assert_eq!(stats.effect_quads, 1);
    assert_eq!(stats.glyph_quads, 3);
    assert_eq!(stats.chart_triangles, 12);
    assert_eq!(stats.atlas_upload_bytes, 64);
    assert_eq!(stats.frame_time_us, 99);
    assert_eq!(stats.backend_name, "test");
    assert!(!stats.skipped);

    let mut nan_fx = EffectQuad::solid([10.0, 10.0, 20.0, 20.0], [0.0; 4], [1.0; 4], 0, 0);
    nan_fx.meta[3] = 1;
    nan_fx.metrics = [0.0, -3.0, f32::NAN, 0.0, f32::INFINITY, f32::NEG_INFINITY];
    let nan_quad = EffectQuad::solid([f32::NAN, 0.0, 10.0, 10.0], [0.0; 4], [1.0; 4], 0, 0);
    let zero_tex = TexQuad::glyph([0.0, 0.0], [0, 0, 0, 0], 64.0, [1.0; 4], 0, 0, false);
    let anchor_tex = TexQuad::glyph([5.0, 5.0], [0, 0, 12, 12], 64.0, [1.0; 4], 0, 0, false);
    let pkt2 = FramePacket {
        viewport_px: [256, 256],
        quads: &[nan_quad, nan_fx],
        tex_quads: &[zero_tex, anchor_tex],
        items: &[
            RenderBatch::TexQuads {
                start: 0,
                count: 1,
                source: TexSource::Atlas(0),
            },
            RenderBatch::TexQuads {
                start: 1,
                count: 1,
                source: TexSource::Atlas(0),
            },
            RenderBatch::Quads { start: 0, count: 2 },
        ],
        ..FramePacket::empty()
    };
    plan.rebuild(&pkt2);
    assert_eq!(plan.quads.len(), 2);
    assert_eq!(GpuMotionSlot::default(), GpuMotionSlot::IDENTITY);
    let _ = Arc::new(TessellatedChart::default());
}
