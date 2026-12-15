use crate::{
    animation::MotionTable,
    error::RenderError,
    headless::{RenderStats, RgbaImage},
    render::{
        capacity::{
            AUX_TARGET_QUANTUM, BackendMode, BufferDamage, DamageTracker, SURFACE_CAPACITY_QUANTUM,
            clamp_u32_rect, device_init_err, expand_u32_rect_for_f32, quantize_aux_capacity,
            quantize_surface_capacity, readback_err, rect_u32_overlaps_f32_padded,
            rects_overlap_padded, select_adapter_mode, should_trim_capacity, surface_err,
            union_u32_rect, uv_subregion_params,
        },
        types::{RenderDamage, RendererBackend},
    },
    scene::DisplayList,
    text::atlas::GlyphAtlas,
};

#[test]
fn buffer_damage_and_damage_tracker_preserve_unpresented_and_empty_distinction() {
    let d_empty = RenderDamage::Empty;
    let d_part = RenderDamage::Partial([10, 10, 20, 20]);
    let d_full = RenderDamage::Full;
    let d_part_copy = d_part;
    assert_eq!(d_part, d_part_copy);
    assert_ne!(d_empty, d_part);
    assert_ne!(d_part, d_full);
    assert_ne!(format!("{d_empty:?}"), format!("{d_full:?}"));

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
fn capacity_helpers_and_renderer_backend_defaults_covered() {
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

    assert!(matches!(device_init_err("e"), RenderError::DeviceInit(_)));
    assert!(matches!(surface_err("e"), RenderError::Surface(_)));
    assert!(matches!(readback_err("e"), RenderError::Readback(_)));
}
