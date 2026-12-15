use std::{collections::VecDeque, sync::Arc};

use bytes::Bytes;
use windows::{
    Win32::{
        Foundation::{
            CloseHandle, DXGI_STATUS_OCCLUDED, E_FAIL, HWND, INVALID_HANDLE_VALUE, S_FALSE, S_OK,
        },
        Graphics::{
            Direct3D12::{
                D3D_SHADER_MODEL_6_5, D3D_SHADER_MODEL_6_6, D3D12_RESOURCE_BINDING_TIER_2,
                D3D12_RESOURCE_BINDING_TIER_3, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
                D3D12_RESOURCE_STATE_PRESENT, ID3D12Device,
            },
            Dxgi::{
                Common::DXGI_FORMAT_R8G8B8A8_UNORM_SRGB, DXGI_ERROR_DEVICE_REMOVED,
                DXGI_ERROR_DEVICE_RESET, DXGI_PRESENT, DXGI_PRESENT_ALLOW_TEARING,
                DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING,
                DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT,
            },
        },
        System::Threading::{CreateEventW, SetEvent},
    },
    core::HRESULT,
};

use crate::{
    animation::{MotionTable, NodeMotionSnapshot},
    app::{App, quantize_damage_px},
    chart::{GpuChartGlow, GpuChartVertex, TessellatedChart},
    color::Color,
    error::RenderError,
    headless::{GpuTelemetry, HeadlessApp, HeadlessBackend, RenderStats, RgbaImage},
    math::{Affine2D, LogicalSize, ScaleFactor, Vec2, px},
    platform::windows::window::{WIN32_GUI_TEST_LOCK, Win32Window},
    render::{
        capacity::{
            AUX_TARGET_QUANTUM, BackendMode, BufferDamage, DamageTracker, SURFACE_CAPACITY_QUANTUM,
            clamp_u32_rect, device_init_err, expand_u32_rect_for_f32, quantize_aux_capacity,
            quantize_surface_capacity, readback_err, rect_u32_overlaps_f32_padded,
            rects_overlap_padded, select_adapter_mode, should_trim_capacity, surface_err,
            union_u32_rect, uv_subregion_params,
        },
        d3d12::{
            device::{
                acquire_context_slot, acquire_shared_context, check_sm66_and_tier3,
                create_context_with, enum_adapter_with_flag, find_first_hardware_adapter,
                open_d3d12_device_with,
            },
            memory::{
                DescriptorTable, FrameRing, FrameUploadArena, GpuMemoryTracker, TrackedResource,
                create_committed_texture2d, transition_resource,
            },
            renderer::D3d12Renderer,
            swapchain::{
                D3d12Presenter, PresentAcquire, PresentStatus, SwapFrame, acquire_from_wait_result,
                acquire_waitable_slot, classify_present_hr, close_waitable_handle,
                finish_dcomp_present_hr, finish_present_hr, handle_present_status,
                select_direct_flip_present_flags, select_direct_flip_swapchain_flags,
            },
        },
        types::RendererBackend,
    },
    resources::{DecodedImage, ResourceId},
    runtime::types::{Dispatcher, WindowConfig},
    scene::{
        BackdropBlurItem, ChartDrawItem, DisplayList, EffectQuad, GpuAmbientBackdrop, GpuClipEntry,
        TexQuad, TexSource,
    },
    style::{LayoutStyle, VisualStyle},
    text::atlas::{AtlasKind, GlyphAtlas},
    theme::blend_over,
};

fn atlas_uv(x: u16, y: u16, w: u16, h: u16, sz: u16) -> [f32; 4] {
    let s = sz as f32;
    [
        x as f32 / s,
        y as f32 / s,
        (x + w) as f32 / s,
        (y + h) as f32 / s,
    ]
}

#[test]
fn backend_trait_defaults_capacity_helpers_and_damage_tracker_covered() {
    struct MinimalBackend {
        fence: u64,
    }
    impl RendererBackend for MinimalBackend {
        fn backend_name(&self) -> &'static str {
            "minimal"
        }
        fn completed_fence(&self) -> u64 {
            self.fence
        }
        fn render_frame(
            &mut self,
            _dl: &DisplayList,
            _motion: &MotionTable,
            _atlas: &mut GlyphAtlas,
        ) -> Result<RenderStats, RenderError> {
            self.fence += 1;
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

    let mut mb = MinimalBackend { fence: 0 };
    let dl = DisplayList::default();
    let mot = MotionTable::default();
    let mut atl = GlyphAtlas::default();
    mb.set_frame_damage(Some([0, 0, 8, 8]));
    mb.set_in_modal_loop(true);
    mb.resize_surface(10, 10);
    mb.trim_idle_resources();
    assert!(mb.render_motion_only(&dl, &mot, &mut atl).is_ok());
    assert_eq!(mb.completed_fence(), 1);
    assert_eq!(mb.backend_name(), "minimal");
    assert!(mb.readback().is_ok());

    assert!(matches!(device_init_err("e"), RenderError::DeviceInit(_)));
    assert!(matches!(surface_err("e"), RenderError::Surface(_)));
    assert!(matches!(readback_err("e"), RenderError::Readback(_)));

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
        (512, 512),
        (512, 512),
        AUX_TARGET_QUANTUM
    ));
    assert!(!should_trim_capacity(
        (1024, 1024),
        (1024, 1024),
        SURFACE_CAPACITY_QUANTUM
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
    assert_eq!(quantize_damage_px(None, [100, 100]), None);
    assert_eq!(
        quantize_damage_px(Some([0.0, 0.0, 100.0, 100.0]), [100, 100]),
        None
    );
    assert_eq!(
        quantize_damage_px(Some([100.0, 100.0, 0.0, 0.0]), [100, 100]),
        None
    );
    assert_eq!(
        quantize_damage_px(Some([10.4, 20.2, 30.1, 40.3]), [100, 100]),
        Some([10, 20, 31, 41])
    );

    let mut bd = BufferDamage::Clean;
    bd.union_with(Some([10, 10, 20, 20]));
    assert_eq!(bd.into_render_rect((100, 100)), Some([10, 10, 20, 20]));
    bd.union_with(Some([20, 20, 20, 20]));
    assert_eq!(bd.into_render_rect((100, 100)), Some([10, 10, 30, 30]));
    bd.union_with(Some([0, 0, 95, 95]));
    assert_eq!(bd.into_render_rect((100, 100)), None);
    bd.union_with(None);
    assert_eq!(bd.into_render_rect((100, 100)), None);
    assert_eq!(BufferDamage::Clean.into_render_rect((100, 100)), None);
    assert_eq!(
        BufferDamage::Rect([200, 200, 10, 10]).into_render_rect((100, 100)),
        None
    );

    let mut tracker = DamageTracker::new(3);
    tracker.record_frame_damage(Some([10, 10, 20, 20]));
    assert_eq!(tracker.render_rect_for(0, (200, 200)), None);
    assert_eq!(
        tracker.present_rect_for(Some([10, 10, 20, 20]), (200, 200)),
        None
    );
    tracker.mark_rendered(0);
    tracker.record_frame_damage(Some([30, 10, 20, 20]));
    tracker.mark_rendered(1);
    tracker.record_frame_damage(Some([50, 10, 20, 20]));
    tracker.mark_rendered(2);
    tracker.record_frame_damage(Some([70, 10, 20, 20]));
    assert_eq!(
        tracker.render_rect_for(0, (200, 200)),
        Some([30, 10, 60, 20])
    );
    assert_eq!(
        tracker.present_rect_for(Some([70, 10, 20, 20]), (200, 200)),
        Some([70, 10, 20, 20])
    );
    assert_eq!(
        tracker.present_rect_for(Some([250, 250, 20, 20]), (200, 200)),
        None
    );
    assert_eq!(tracker.present_rect_for(None, (200, 200)), None);
    tracker.invalidate_all();
    assert_eq!(tracker.render_rect_for(0, (200, 200)), None);
}

#[test]
fn d3d12_device_capability_and_present_hr_classification_covered() {
    assert!(check_sm66_and_tier3(
        D3D_SHADER_MODEL_6_6,
        D3D12_RESOURCE_BINDING_TIER_3
    ));
    assert!(!check_sm66_and_tier3(
        D3D_SHADER_MODEL_6_5,
        D3D12_RESOURCE_BINDING_TIER_3
    ));
    assert!(!check_sm66_and_tier3(
        D3D_SHADER_MODEL_6_6,
        D3D12_RESOURCE_BINDING_TIER_2
    ));

    let found = find_first_hardware_adapter(
        &mut |idx| match idx {
            0 => Ok((0u32, true)),
            1 => Ok((1u32, false)),
            2 => Ok((2u32, false)),
            _ => Err(()),
        },
        &mut |&id| (id == 2).then_some(id * 10),
    );
    assert_eq!(found, Some(20));
    let exhausted = find_first_hardware_adapter(
        &mut |idx| match idx {
            0 => Ok((0u32, true)),
            1 => Ok((1u32, false)),
            _ => Err(()),
        },
        &mut |_| None::<u32>,
    );
    assert_eq!(exhausted, None);

    let ctx_ok = acquire_shared_context(BackendMode::Software).expect("warp ctx");
    assert!(enum_adapter_with_flag(&ctx_ok.factory, 999).is_err());
    assert!(
        open_d3d12_device_with(&mut || Err(windows::core::Error::from_hresult(E_FAIL))).is_none()
    );
    assert!(open_d3d12_device_with(&mut || Ok(None)).is_none());
    let mut cache_slot = None;
    assert!(acquire_context_slot(&mut cache_slot, &mut || Err(RenderError::NoAdapter)).is_err());
    assert!(acquire_context_slot(&mut cache_slot, &mut || Ok(Arc::clone(&ctx_ok))).is_ok());
    assert!(acquire_context_slot(&mut cache_slot, &mut || Err(RenderError::NoAdapter)).is_ok());

    let err_ctx = create_context_with(BackendMode::Hardware, &mut |_, _| {
        Err(RenderError::NoAdapter)
    });
    assert!(matches!(err_ctx, Err(RenderError::NoAdapter)));

    assert!(classify_present_hr(S_OK) == PresentStatus::Presented);
    assert!(classify_present_hr(S_FALSE) == PresentStatus::Presented);
    assert!(classify_present_hr(DXGI_STATUS_OCCLUDED) == PresentStatus::Occluded);
    assert!(classify_present_hr(DXGI_ERROR_DEVICE_REMOVED) == PresentStatus::DeviceLost);
    assert!(classify_present_hr(DXGI_ERROR_DEVICE_RESET) == PresentStatus::DeviceLost);
    assert!(classify_present_hr(E_FAIL) == PresentStatus::Error(E_FAIL));
    assert!(handle_present_status(PresentStatus::Presented).unwrap());
    assert!(!handle_present_status(PresentStatus::Occluded).unwrap());
    assert!(handle_present_status(PresentStatus::DeviceLost).is_err());
    assert!(handle_present_status(PresentStatus::Error(HRESULT(-1))).is_err());

    assert_eq!(
        select_direct_flip_swapchain_flags(true),
        DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT | DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING
    );
    assert_eq!(
        select_direct_flip_swapchain_flags(false),
        DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT
    );
    assert_eq!(
        select_direct_flip_present_flags(true),
        DXGI_PRESENT_ALLOW_TEARING
    );
    assert_eq!(select_direct_flip_present_flags(false), DXGI_PRESENT(0));

    let mut wn = false;
    assert!(finish_present_hr(&mut wn, S_OK).unwrap());
    assert!(wn);
    assert!(!finish_present_hr(&mut wn, DXGI_STATUS_OCCLUDED).unwrap());
    assert!(finish_present_hr(&mut wn, DXGI_ERROR_DEVICE_REMOVED).is_err());

    let mut committed = 0u32;
    let mut pending = true;
    assert!(finish_dcomp_present_hr(&mut wn, &mut pending, S_OK, &mut || committed += 1).unwrap());
    assert_eq!(committed, 1);
    assert!(!pending);
    pending = true;
    assert!(
        !finish_dcomp_present_hr(&mut wn, &mut pending, DXGI_STATUS_OCCLUDED, &mut || {
            committed += 1
        })
        .unwrap()
    );
    assert_eq!(committed, 1);
    assert!(pending);
    assert!(
        finish_dcomp_present_hr(
            &mut wn,
            &mut pending,
            DXGI_ERROR_DEVICE_REMOVED,
            &mut || committed += 1
        )
        .is_err()
    );

    close_waitable_handle(INVALID_HANDLE_VALUE);
    let mut wait_flag = true;
    assert!(acquire_waitable_slot(
        &mut wait_flag,
        INVALID_HANDLE_VALUE,
        0
    ));
    let ev = unsafe { CreateEventW(None, true, false, None) }.expect("manual event");
    assert!(!acquire_waitable_slot(&mut wait_flag, ev, 0));
    assert!(wait_flag);
    unsafe {
        let _ = SetEvent(ev);
    }
    assert!(acquire_waitable_slot(&mut wait_flag, ev, 100));
    assert!(!wait_flag);
    assert!(acquire_waitable_slot(&mut wait_flag, ev, 0));
    unsafe {
        let _ = CloseHandle(ev);
    }
    assert!(matches!(
        acquire_from_wait_result(false, &mut || unreachable!()),
        PresentAcquire::Skip
    ));
}

#[test]
fn d3d12_upload_arena_growth_and_descriptor_recycling_covered() {
    let ctx = acquire_shared_context(BackendMode::Software).expect("warp context");
    assert_eq!(ctx.backend_label, "D3D12(WARP)");
    let tracker = Arc::new(GpuMemoryTracker::default());
    let mut arena = FrameUploadArena::new(&ctx.device, &tracker, 256);
    let mut retired: Vec<TrackedResource> = Vec::new();
    let big = vec![42u8; 3 * 1024 * 1024];
    let (_, off0) = arena.write_bytes(&ctx.device, &tracker, &mut retired, 16, &big);
    assert_eq!(off0, 0);
    assert_eq!(retired.len(), 1);
    let (_, off_empty) = arena.write_bytes(&ctx.device, &tracker, &mut retired, 16, &[]);
    assert!(off_empty >= big.len() as u64);
    arena.reset();
    retired.clear();

    let mut desc = DescriptorTable::new(&ctx.device);
    let s0 = desc.alloc_persistent_srv();
    desc.free_persistent_srv(s0);
    assert_eq!(desc.alloc_persistent_srv(), s0);
    let r0 = desc.alloc_rtv();
    desc.free_rtv(r0);
    assert_eq!(desc.alloc_rtv(), r0);
    let t0 = desc.alloc_transient_srv(0);
    desc.reset_transient_srv(0);
    assert_eq!(desc.alloc_transient_srv(0), t0);
}

#[test]
fn d3d12_headless_hardware_and_warp_full_feature_visual_pipeline_and_partial_damage() {
    for mode in [
        BackendMode::Auto,
        BackendMode::Hardware,
        BackendMode::Software,
    ] {
        let mut hr = D3d12Renderer::new_headless(128, 128, mode).expect("headless d3d12");
        assert!(hr.backend_name().starts_with("D3D12("));
        assert_eq!(hr.command_allocator_count(), 2);
        assert_eq!(hr.swapchain_recreate_count(), 0);
        assert_eq!(hr.resize_buffers_count(), 0);
        assert_eq!(hr.dirty_present_count(), 0);
        assert_eq!(hr.current_max_latency(), 1);
        assert!(hr.surface_capacity_dimensions().is_none());
        assert!(hr.committed_gpu_bytes() > 0);
        assert!(hr.gpu_resource_alloc_count() > 0);

        let mut atlas = GlyphAtlas::new(64, 4);
        let g_mask = atlas.alloc_upload_for_test(AtlasKind::Mask, 4, 4).unwrap();
        let g_color = atlas
            .alloc_upload_rgba_for_test(AtlasKind::Color, 4, 4, &[128u8; 64])
            .unwrap();

        let mut dl = DisplayList::default();
        dl.reset([128, 128], Color::hex(0x18181C));
        dl.ambient_backdrop = Some(GpuAmbientBackdrop::default());
        dl.clips.push(GpuClipEntry {
            rect: [0.0, 0.0, 128.0, 128.0],
            radii: [4.0; 4],
            parent: 0,
            motion_id: 0,
            pad: [0; 2],
        });
        let q_solid = EffectQuad {
            rect: [8.0, 8.0, 32.0, 32.0],
            radii: [4.0; 4],
            fills: [Color::hex(0xEF4444).to_premul_linear(), [0.0; 4]],
            border_shadow: [[0.0; 4], [0.0; 4]],
            metrics: [0.0; 6],
            meta: [0, 1, 0, 0, 0, 0],
        };
        let q_fx = EffectQuad {
            rect: [48.0, 8.0, 32.0, 32.0],
            radii: [6.0; 4],
            fills: [
                Color::hex(0x22C55E).to_premul_linear(),
                Color::hex(0x3B82F6).to_premul_linear(),
            ],
            border_shadow: [
                Color::WHITE.to_premul_linear(),
                Color::rgba8(0, 0, 0, 160).to_premul_linear(),
            ],
            metrics: [2.0, 4.0, 1.0, 0.0, 1.0, 2.0],
            meta: [1, 1, 0, 1, 0, 0],
        };
        let q_rad = EffectQuad {
            rect: [88.0, 8.0, 32.0, 32.0],
            radii: [6.0; 4],
            fills: [
                Color::hex(0xF59E0B).to_premul_linear(),
                Color::hex(0x1E293B).to_premul_linear(),
            ],
            border_shadow: [[0.0; 4], [0.0; 4]],
            metrics: [0.0; 6],
            meta: [3, 0, 0, 1, 0, 0],
        };
        dl.emit_quad(q_solid);
        dl.emit_quad(q_fx);
        dl.emit_quad(q_rad);

        let img_ok = Arc::new(DecodedImage::from_srgb_rgba8(
            2,
            2,
            vec![
                255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 128,
            ],
        ));
        let img_bad = Arc::new(DecodedImage {
            width: 0,
            height: 0,
            pixels: Bytes::new(),
        });
        let img0 = dl.images.len() as u32;
        dl.images.push((ResourceId(100), img_ok));
        let img1 = dl.images.len() as u32;
        dl.images.push((ResourceId(101), img_bad));
        dl.emit_tex_quad(
            TexQuad {
                rect: [8.0, 50.0, 12.0, 12.0],
                uv: atlas_uv(g_mask.x, g_mask.y, g_mask.width, g_mask.height, 64),
                color: Color::WHITE.to_premul_linear(),
                radii: [0.0; 4],
                meta: [0, 0, 0, 0],
            },
            TexSource::Atlas(g_mask.page),
        );
        dl.emit_tex_quad(
            TexQuad {
                rect: [24.0, 50.0, 12.0, 12.0],
                uv: atlas_uv(g_color.x, g_color.y, g_color.width, g_color.height, 64),
                color: Color::WHITE.to_premul_linear(),
                radii: [0.0; 4],
                meta: [0, 0, 1, 0],
            },
            TexSource::Atlas(g_color.page),
        );
        dl.emit_tex_quad(
            TexQuad {
                rect: [40.0, 50.0, 16.0, 16.0],
                uv: [0.0, 0.0, 1.0, 1.0],
                color: Color::WHITE.to_premul_linear(),
                radii: [4.0; 4],
                meta: [0, 0, 2, 0],
            },
            TexSource::Image(img0),
        );
        dl.emit_tex_quad(
            TexQuad {
                rect: [60.0, 50.0, 16.0, 16.0],
                uv: [0.0, 0.0, 1.0, 1.0],
                color: Color::WHITE.to_premul_linear(),
                radii: [0.0; 4],
                meta: [0, 0, 2, 0],
            },
            TexSource::Image(img1),
        );
        dl.emit_tex_quad(
            TexQuad {
                rect: [80.0, 50.0, 8.0, 8.0],
                uv: [0.0, 0.0, 1.0, 1.0],
                color: Color::WHITE.to_premul_linear(),
                radii: [0.0; 4],
                meta: [0, 0, 0, 0],
            },
            TexSource::Atlas(99),
        );

        let mut tess = TessellatedChart::default();
        tess.vertices.extend_from_slice(&[
            GpuChartVertex {
                pos: [10.0, 76.0],
                color: Color::hex(0x38BDF8).to_premul_linear(),
                aa_coord: 0.0,
                aa_feather: 0.25,
            },
            GpuChartVertex {
                pos: [40.0, 76.0],
                color: Color::hex(0x38BDF8).to_premul_linear(),
                aa_coord: 0.0,
                aa_feather: 0.25,
            },
            GpuChartVertex {
                pos: [25.0, 100.0],
                color: Color::hex(0x38BDF8).to_premul_linear(),
                aa_coord: 0.0,
                aa_feather: 0.25,
            },
        ]);
        tess.indices.extend_from_slice(&[0, 1, 2]);
        dl.emit_chart(ChartDrawItem {
            tess: Arc::new(tess),
            clip_id: 1,
            motion_id: 0,
        });
        for kind in 0..4u32 {
            dl.emit_chart_glow(GpuChartGlow {
                bounds: [
                    50.0 + kind as f32 * 16.0,
                    76.0,
                    66.0 + kind as f32 * 16.0,
                    96.0,
                ],
                color: Color::hex(0x22C55E).to_premul_linear(),
                geom_a: [
                    54.0 + kind as f32 * 16.0,
                    80.0,
                    62.0 + kind as f32 * 16.0,
                    92.0,
                ],
                geom_b: [58.0 + kind as f32 * 16.0, 77.0, 95.0, 1.5],
                geom_c: [1.0, 1.0, 0.0, 0.0],
                falloff: [2.0, 6.0, 0.45, 0.25],
                kind,
                clip_id: 1,
                motion_id: 0,
                max_r: 8.0,
            });
        }

        let mut motion = MotionTable::default();
        let mut app = App::new();
        let wid = app.create_window(
            "m",
            LogicalSize::new(px(128.0), px(128.0)),
            ScaleFactor::ONE,
        );
        let root = app.window(wid).unwrap().root();
        let n_zero = app
            .window_mut(wid)
            .unwrap()
            .create_box(root, LayoutStyle::default(), VisualStyle::default())
            .unwrap();
        let (zero_slot, _, _) = motion.bind_node_full(
            n_zero,
            0,
            Vec2::ZERO,
            1.0,
            NodeMotionSnapshot {
                opacity: Some(0.0),
                ..NodeMotionSnapshot::IDENTITY
            },
            false,
            [0.0, 0.0, 10.0, 10.0],
            Affine2D::IDENTITY,
            false,
        );

        dl.push_layer([0.0, 0.0, 128.0, 128.0], 0.75, 0);
        dl.push_layer([0.0, 0.0, 128.0, 128.0], 0.5, 0);
        dl.emit_quad(EffectQuad {
            rect: [8.0, 104.0, 16.0, 16.0],
            radii: [0.0; 4],
            fills: [Color::hex(0xA855F7).to_premul_linear(), [0.0; 4]],
            border_shadow: [[0.0; 4], [0.0; 4]],
            metrics: [0.0; 6],
            meta: [0, 0, 0, 0, 0, 0],
        });
        dl.emit_backdrop_blur(BackdropBlurItem {
            rect: [30.0, 104.0, 20.0, 16.0],
            radii: [3.0; 4],
            blur_px: 8.0,
            clip_id: 0,
            motion_id: 0,
            pad: 0,
        });
        dl.pop_layer();
        dl.pop_layer();

        dl.push_layer([0.0, 0.0, 128.0, 128.0], 1.0, zero_slot);
        dl.push_layer([0.0, 0.0, 128.0, 128.0], 1.0, 0);
        dl.emit_quad(q_solid);
        dl.pop_layer();
        dl.pop_layer();

        dl.emit_backdrop_blur(BackdropBlurItem {
            rect: [60.0, 104.0, 20.0, 16.0],
            radii: [4.0; 4],
            blur_px: 4.0,
            clip_id: 0,
            motion_id: 0,
            pad: 0,
        });
        dl.emit_backdrop_blur(BackdropBlurItem {
            rect: [100.0, 104.0, 20.0, 16.0],
            radii: [4.0; 4],
            blur_px: 4.0,
            clip_id: 0,
            motion_id: 0,
            pad: 0,
        });
        dl.emit_backdrop_blur(BackdropBlurItem {
            rect: [100.0, 104.0, 20.0, 16.0],
            radii: [4.0; 4],
            blur_px: 8.0,
            clip_id: 0,
            motion_id: zero_slot,
            pad: 0,
        });

        let st = hr.render_frame(&dl, &motion, &mut atlas).expect("render 1");
        assert!(!st.skipped);
        assert!(st.draw_calls >= 5);
        assert!(st.chart_triangles >= 1);
        assert!(hr.backdrop_copy_count() >= 2);
        assert!(hr.kawase_pass_count() >= 3);
        assert!(hr.backdrop_capacity().is_some());
        assert!(hr.aux_alloc_generation() >= 2);

        let st_mot = hr
            .render_motion_only(&dl, &motion, &mut atlas)
            .expect("motion only");
        assert_eq!(st_mot.atlas_upload_bytes, 0);
        assert_eq!(hr.batch_rebuilds(), 1);

        let _ = atlas.alloc_upload_for_test(AtlasKind::Mask, 4, 4).unwrap();
        dl.generation += 1;
        let st_inc = hr
            .render_frame(&dl, &motion, &mut atlas)
            .expect("inc atlas");
        assert!(st_inc.atlas_upload_bytes > 0);

        let img = hr.readback().expect("readback");
        assert_eq!((img.width, img.height), (128, 128));
        assert!(img.pixel_at(20, 20)[0] > 180);
        assert!(hr.last_gpu_time_us() >= 0.0);
        assert!(hr.max_observed_in_flight() <= 2);
    }
}

#[test]
fn d3d12_partial_damage_scissor_matches_full_frame_bitwise_and_handles_backdrop_guard() {
    let mut partial = D3d12Renderer::new_headless(256, 256, BackendMode::Auto).expect("partial");
    let mut full = D3d12Renderer::new_headless(256, 256, BackendMode::Auto).expect("full");
    let mut atlas_p = GlyphAtlas::new(64, 4);
    let mut atlas_f = GlyphAtlas::new(64, 4);
    let motion = MotionTable::default();

    let build_dl = |gen_id: u64, right_col: Color, with_bd: bool| {
        let mut dl = DisplayList::default();
        dl.reset([256, 256], Color::hex(0x18181C));
        dl.generation = gen_id;
        dl.emit_quad(EffectQuad {
            rect: [16.0, 16.0, 80.0, 80.0],
            radii: [8.0; 4],
            fills: [Color::hex(0x2563EB).to_premul_linear(), [0.0; 4]],
            border_shadow: [[0.0; 4], [0.0; 4]],
            metrics: [0.0; 6],
            meta: [0, 0, 0, 0, 0, 0],
        });
        dl.emit_quad(EffectQuad {
            rect: [160.0, 160.0, 64.0, 48.0],
            radii: [6.0; 4],
            fills: [right_col.to_premul_linear(), [0.0; 4]],
            border_shadow: [[0.0; 4], [0.0; 4]],
            metrics: [0.0; 6],
            meta: [0, 0, 0, 0, 0, 0],
        });
        if with_bd {
            dl.emit_backdrop_blur(BackdropBlurItem {
                rect: [152.0, 152.0, 80.0, 64.0],
                radii: [4.0; 4],
                blur_px: 6.0,
                clip_id: 0,
                motion_id: 0,
                pad: 0,
            });
        }
        dl
    };

    let dl0 = build_dl(1, Color::hex(0x10B981), false);
    partial.render_frame(&dl0, &motion, &mut atlas_p).unwrap();
    full.render_frame(&dl0, &motion, &mut atlas_f).unwrap();
    assert_eq!(partial.full_render_frames(), 1);
    assert_eq!(partial.partial_scissor_frames(), 0);

    let dl1 = build_dl(2, Color::hex(0xF43F5E), false);
    partial.set_frame_damage(Some([158, 158, 68, 52]));
    partial.render_frame(&dl1, &motion, &mut atlas_p).unwrap();
    full.render_frame(&dl1, &motion, &mut atlas_f).unwrap();
    assert_eq!(partial.partial_scissor_frames(), 1);

    let img_p = partial.readback().unwrap();
    let img_f = full.readback().unwrap();
    let diff = img_p.diff(&img_f, 0).unwrap();
    assert_eq!(diff.max_channel_diff, 0);
    assert_eq!(diff.differing_pixels, 0);

    let dl2 = build_dl(3, Color::hex(0xF59E0B), true);
    partial.set_frame_damage(Some([160, 160, 64, 48]));
    partial.render_frame(&dl2, &motion, &mut atlas_p).unwrap();
    full.render_frame(&dl2, &motion, &mut atlas_f).unwrap();
    let img_p2 = partial.readback().unwrap();
    let img_f2 = full.readback().unwrap();
    assert_eq!(img_p2.diff(&img_f2, 1).unwrap().differing_pixels, 0);
}

#[test]
fn d3d12_pooled_margin_clear_image_cache_eviction_unclosed_layer_and_trim() {
    let mut hr = D3d12Renderer::new_headless_with_capacity(120, 80, 256, 256, BackendMode::Auto)
        .expect("pooled headless");
    let mut atlas = GlyphAtlas::new(64, 4);
    let motion = MotionTable::default();
    let bg = Color::hex(0x18181C);

    let mut dl = DisplayList::default();
    dl.reset([120, 80], bg);
    dl.ambient_backdrop = Some(GpuAmbientBackdrop::default());
    hr.render_frame(&dl, &motion, &mut atlas).unwrap();
    let full_img = hr.readback_full_target().unwrap();
    assert_eq!((full_img.width, full_img.height), (256, 256));
    let margin_px = full_img.pixel_at(220, 220);
    assert_eq!(margin_px[3], 255);
    assert!(margin_px[0].abs_diff(0x18) <= 2);
    assert!(margin_px[1].abs_diff(0x18) <= 2);
    assert!(margin_px[2].abs_diff(0x1C) <= 2);

    let mut dl_unclosed = DisplayList::default();
    dl_unclosed.reset([120, 80], bg);
    dl_unclosed.generation = 2;
    dl_unclosed.push_layer([0.0, 0.0, 120.0, 80.0], 0.8, 0);
    dl_unclosed.push_layer([0.0, 0.0, 120.0, 80.0], 0.6, 0);
    dl_unclosed.emit_quad(EffectQuad {
        rect: [10.0, 10.0, 20.0, 20.0],
        radii: [0.0; 4],
        fills: [Color::WHITE.to_premul_linear(), [0.0; 4]],
        border_shadow: [[0.0; 4], [0.0; 4]],
        metrics: [0.0; 6],
        meta: [0, 0, 0, 0, 0, 0],
    });
    hr.render_frame(&dl_unclosed, &motion, &mut atlas).unwrap();

    let mut dl_empty = DisplayList::default();
    dl_empty.reset([120, 80], bg);
    dl_empty.generation = 3;
    hr.render_frame(&dl_empty, &motion, &mut atlas).unwrap();

    let mut dl_big = DisplayList::default();
    dl_big.reset([1200, 900], bg);
    dl_big.generation = 4;
    dl_big.push_layer([0.0, 0.0, 1200.0, 900.0], 0.5, 0);
    dl_big.emit_backdrop_blur(BackdropBlurItem {
        rect: [20.0, 20.0, 100.0, 100.0],
        radii: [4.0; 4],
        blur_px: 8.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    });
    dl_big.pop_layer();
    hr.render_frame(&dl_big, &motion, &mut atlas).unwrap();
    let bytes_peak = hr.committed_gpu_bytes();

    let mut dl_small = DisplayList::default();
    dl_small.reset([120, 80], bg);
    dl_small.generation = 5;
    hr.render_frame(&dl_small, &motion, &mut atlas).unwrap();
    hr.trim_idle_resources();
    assert!(hr.committed_gpu_bytes() < bytes_peak);
    assert!(hr.backdrop_capacity().is_none());

    let mut dl_imgs = DisplayList::default();
    dl_imgs.reset([120, 80], bg);
    dl_imgs.generation = 6;
    let px1 = Arc::new(DecodedImage::from_srgb_rgba8(
        1,
        1,
        vec![255, 255, 255, 255],
    ));
    for i in 0..514u32 {
        dl_imgs
            .images
            .push((ResourceId(10_000 + i), Arc::clone(&px1)));
    }
    hr.render_frame(&dl_imgs, &motion, &mut atlas).unwrap();
    dl_imgs.generation = 7;
    hr.render_frame(&dl_imgs, &motion, &mut atlas).unwrap();
}

#[test]
fn d3d12_presenter_mock_skip_occluded_device_lost_and_live_dcomp_direct_flip() {
    struct MockPresenter {
        tex: TrackedResource,
        rtv_slot: u32,
        active: (u32, u32),
        cap: (u32, u32),
        acquire_actions: VecDeque<u8>,
        present_results: VecDeque<Result<bool, RenderError>>,
        modal_seen: Vec<bool>,
        trimmed: bool,
    }

    impl D3d12Presenter for MockPresenter {
        fn active_dimensions(&self) -> (u32, u32) {
            self.active
        }
        fn capacity_dimensions(&self) -> (u32, u32) {
            self.cap
        }
        fn buffer_count(&self) -> usize {
            1
        }
        fn will_reconfigure_on_resize(&self, width: u32, height: u32) -> bool {
            width > self.cap.0 || height > self.cap.1
        }
        fn set_in_modal_loop(&mut self, in_modal: bool) {
            self.modal_seen.push(in_modal);
        }
        fn resize(
            &mut self,
            _device: &ID3D12Device,
            _descriptors: &DescriptorTable,
            width: u32,
            height: u32,
        ) -> Result<bool, RenderError> {
            self.active = (width.max(1), height.max(1));
            Ok(true)
        }
        fn trim_capacity(
            &mut self,
            _device: &ID3D12Device,
            _descriptors: &DescriptorTable,
        ) -> Result<bool, RenderError> {
            self.trimmed = true;
            Ok(true)
        }
        fn acquire(&mut self, descriptors: &DescriptorTable) -> PresentAcquire {
            match self.acquire_actions.pop_front().unwrap_or(0) {
                0 => PresentAcquire::Ready(SwapFrame {
                    resource: self.tex.resource.clone(),
                    rtv: descriptors.rtv_cpu(self.rtv_slot),
                    back_buffer_index: 0,
                    cap: self.cap,
                }),
                1 => PresentAcquire::Skip,
                _ => PresentAcquire::DeviceLost("mock lost".into()),
            }
        }
        fn present(&mut self, _dirty_rect: Option<[u32; 4]>) -> Result<bool, RenderError> {
            self.present_results.pop_front().unwrap_or(Ok(true))
        }
        fn supports_dirty_rect_present(&self) -> bool {
            true
        }
        fn swapchain_recreate_count(&self) -> u64 {
            0
        }
        fn resize_buffers_count(&self) -> u64 {
            0
        }
        fn dirty_present_count(&self) -> u64 {
            0
        }
        fn current_max_latency(&self) -> u32 {
            1
        }
    }

    let mut r = D3d12Renderer::new_with_presenter(BackendMode::Auto, &mut |ctx, desc| {
        let tracker = Arc::new(GpuMemoryTracker::default());
        let tex = create_committed_texture2d(
            &ctx.device,
            &tracker,
            64,
            64,
            DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
            D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
            D3D12_RESOURCE_STATE_PRESENT,
            None,
        );
        let rtv_slot = desc.alloc_rtv();
        desc.write_rtv(
            &ctx.device,
            rtv_slot,
            &tex.resource,
            DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
        );
        Ok(Box::new(MockPresenter {
            tex,
            rtv_slot,
            active: (64, 64),
            cap: (64, 64),
            acquire_actions: VecDeque::from([1, 0, 0, 0, 2]),
            present_results: VecDeque::from([
                Ok(false),
                Ok(true),
                Err(RenderError::Surface("mock present fail".into())),
            ]),
            modal_seen: Vec::new(),
            trimmed: false,
        }))
    })
    .expect("mock presenter renderer");
    assert!(
        D3d12Renderer::build_with_context(Err(RenderError::NoAdapter), &mut |_, _| {
            Ok((None, None))
        })
        .is_err()
    );
    assert!(
        D3d12Renderer::new_with_presenter(BackendMode::Auto, &mut |_, _| {
            Err(RenderError::Surface("mock init fail".into()))
        })
        .is_err()
    );
    let mut atlas = GlyphAtlas::default();
    let mot = MotionTable::default();
    let mut dl = DisplayList::default();
    dl.reset([64, 64], Color::hex(0x18181C));

    assert!(r.readback().is_err());
    assert!(r.readback_full_target().is_err());
    r.set_in_modal_loop(true);
    r.resize_surface(128, 128);
    r.trim_idle_resources();

    assert!(r.render_frame(&dl, &mot, &mut atlas).unwrap().skipped);
    assert!(r.render_frame(&dl, &mot, &mut atlas).unwrap().skipped);
    assert!(!r.render_frame(&dl, &mot, &mut atlas).unwrap().skipped);
    assert!(r.render_frame(&dl, &mot, &mut atlas).is_err());
    assert!(r.render_frame(&dl, &mot, &mut atlas).is_err());

    let _lock = WIN32_GUI_TEST_LOCK.lock();
    assert!(
        D3d12Renderer::new_for_win32_window(
            HWND::default(),
            LogicalSize::new(px(120.0), px(80.0)),
            ScaleFactor::ONE,
            BackendMode::Auto,
            false,
        )
        .is_err()
    );
    assert!(
        D3d12Renderer::new_for_win32_window(
            HWND::default(),
            LogicalSize::new(px(120.0), px(80.0)),
            ScaleFactor::ONE,
            BackendMode::Auto,
            true,
        )
        .is_err()
    );

    let cfg = WindowConfig {
        title: String::from("D3D12TracksTest"),
        size: LogicalSize::new(px(320.0), px(200.0)),
        min_size: None,
        max_size: None,
        resizable: true,
        borderless_chrome: true,
        dark_mode: true,
    };
    let win_a = Win32Window::create_hidden(&cfg, Dispatcher::new()).expect("hwnd track a");
    let mut df = D3d12Renderer::new_for_win32_window(
        win_a.hwnd(),
        cfg.size,
        ScaleFactor::ONE,
        BackendMode::Auto,
        true,
    )
    .expect("direct flip renderer");
    assert_eq!(df.surface_capacity_dimensions(), Some((320, 200)));
    assert_eq!(df.current_max_latency(), 1);
    assert_eq!(df.swapchain_recreate_count(), 0);
    assert_eq!(df.dirty_present_count(), 0);
    df.set_in_modal_loop(true);
    df.resize_surface(320, 200);
    assert_eq!(df.resize_buffers_count(), 0);
    df.resize_surface(400, 260);
    assert_eq!(df.resize_buffers_count(), 1);
    assert_eq!(df.surface_capacity_dimensions(), Some((400, 260)));
    df.trim_idle_resources();
    let mut dl_a = DisplayList::default();
    dl_a.reset([400, 260], Color::hex(0x18181C));
    let _ = df
        .render_frame(&dl_a, &mot, &mut atlas)
        .expect("render track a");
    drop(df);
    drop(win_a);

    let win_b = Win32Window::create_hidden(&cfg, Dispatcher::new()).expect("hwnd track b");
    let mut dc = D3d12Renderer::new_for_win32_window(
        win_b.hwnd(),
        cfg.size,
        ScaleFactor::ONE,
        BackendMode::Auto,
        false,
    )
    .expect("dcomp renderer");
    assert_eq!(dc.current_max_latency(), 1);
    dc.set_in_modal_loop(true);
    assert_eq!(dc.current_max_latency(), 2);
    dc.set_in_modal_loop(false);
    assert_eq!(dc.current_max_latency(), 1);
    let mut dl_b = DisplayList::default();
    dl_b.reset([320, 200], Color::hex(0x18181C));
    for gen_i in 1..=5u64 {
        dl_b.generation = gen_i;
        if gen_i >= 4 {
            dc.set_frame_damage(Some([10, 10, 40, 20]));
        }
        let _ = dc
            .render_frame(&dl_b, &mot, &mut atlas)
            .expect("render track b");
    }
    assert!(dc.dirty_present_count() >= 1);
    dc.resize_surface(1600, 1100);
    assert!(dc.resize_buffers_count() >= 1);
    dc.resize_surface(320, 200);
    dc.trim_idle_resources();
    assert_eq!(dc.swapchain_recreate_count(), 0);
    drop(dc);
    drop(win_b);
}

#[test]
fn d3d12_blend_over_consistency_with_rendered_alpha_quad() {
    let mut hr = D3d12Renderer::new_headless(64, 64, BackendMode::Auto).expect("blend renderer");
    let mut atlas = GlyphAtlas::new(64, 4);
    let mot = MotionTable::default();
    let bg = Color::hex(0x18181C);
    let fg = Color::rgba8(56, 189, 248, 128);
    let mut dl = DisplayList::default();
    dl.reset([64, 64], bg);
    dl.emit_quad(EffectQuad {
        rect: [8.0, 8.0, 48.0, 48.0],
        radii: [0.0; 4],
        fills: [fg.to_premul_linear(), [0.0; 4]],
        border_shadow: [[0.0; 4], [0.0; 4]],
        metrics: [0.0; 6],
        meta: [0, 0, 0, 0, 0, 0],
    });
    hr.render_frame(&dl, &mot, &mut atlas).unwrap();
    let img = hr.readback().unwrap();
    let pixel = img.pixel_at(32, 32);
    let expected = blend_over(fg, bg).to_srgb_u8();
    for ch in 0..4 {
        assert!(
            pixel[ch].abs_diff(expected[ch]) <= 2,
            "channel {ch}: got {} expected {}",
            pixel[ch],
            expected[ch]
        );
    }

    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = headless
        .create_window(
            "telemetry",
            LogicalSize::new(px(64.0), px(64.0)),
            ScaleFactor::ONE,
        )
        .unwrap();
    let _ = headless.step_window(wid, 16.0).unwrap();
    let tel = headless.gpu_telemetry(wid).expect("telemetry");
    assert_eq!(tel.command_allocators, 2);
    assert!(tel.full_render_frames >= 1);
    assert_eq!(tel, tel.clone());
    assert_ne!(format!("{tel:?}"), format!("{:?}", GpuTelemetry::default()));
    headless.trim_idle_resources(wid);
    assert!(headless.close_window(wid));
    assert!(headless.gpu_telemetry(wid).is_none());
    headless.trim_idle_resources(wid);
}

#[test]
fn d3d12_edge_paths_unpremul_atlas_growth_layers_charts_and_skip_backend() {
    use crate::{
        animation::{Easing, PropertyKind, RepeatMode, TransitionCurve},
        scene::RenderBatch,
    };

    let ctx = acquire_shared_context(BackendMode::Software).expect("warp");
    let tracker = Arc::new(GpuMemoryTracker::default());
    let mut ring = FrameRing::new(&ctx.device, &tracker);
    let tex = create_committed_texture2d(
        &ctx.device,
        &tracker,
        8,
        8,
        DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
        D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        D3D12_RESOURCE_STATE_PRESENT,
        None,
    );
    let _ = ring.begin_frame(0);
    transition_resource(
        &ring.cmd_list,
        &tex.resource,
        D3D12_RESOURCE_STATE_PRESENT,
        D3D12_RESOURCE_STATE_PRESENT,
    );
    let _ = ring.end_and_submit(&ctx.queue);
    ring.drain(0);

    let mut hr = D3d12Renderer::new_headless(64, 64, BackendMode::Auto).expect("headless");
    let backend_ref: &mut dyn RendererBackend = &mut hr;
    backend_ref.set_in_modal_loop(true);
    backend_ref.trim_idle_resources();

    let mut atlas = GlyphAtlas::new(64, 4);
    let mot = MotionTable::default();
    let mut dl = DisplayList::default();
    dl.reset([64, 64], Color::TRANSPARENT);
    dl.emit_quad(EffectQuad::solid(
        [4.0, 4.0, 32.0, 32.0],
        [0.0; 4],
        Color::rgba8(200, 100, 50, 128).to_premul_linear(),
        0,
        0,
    ));
    hr.render_frame(&dl, &mot, &mut atlas).unwrap();
    let img = hr.readback().unwrap();
    let mid = img.pixel_at(16, 16);
    assert!(mid[3] > 0 && mid[3] < 255);

    let mut dl_big = DisplayList::default();
    dl_big.reset([96, 96], Color::hex(0x18181C));
    dl_big.ambient_backdrop = Some(GpuAmbientBackdrop::default());
    dl_big.emit_quad(EffectQuad::solid(
        [4.0, 4.0, 40.0, 40.0],
        [0.0; 4],
        [0.3, 0.5, 0.8, 1.0],
        0,
        0,
    ));
    dl_big.emit_backdrop_blur(BackdropBlurItem {
        rect: [8.0, 8.0, 24.0, 24.0],
        radii: [4.0; 4],
        blur_px: 6.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    });
    dl_big.charts.push(ChartDrawItem {
        tess: Arc::new(TessellatedChart::default()),
        clip_id: 0,
        motion_id: 0,
    });
    dl_big.items.push(RenderBatch::Chart(0));
    dl_big.items.push(RenderBatch::BackdropBlur(999));
    dl_big.items.push(RenderBatch::PopLayer);
    hr.render_frame(&dl_big, &mot, &mut atlas).unwrap();

    hr.set_frame_damage(Some([60, 60, 20, 20]));
    hr.render_frame(&dl_big, &mot, &mut atlas).unwrap();

    let mut mot_bd = MotionTable::new();
    let mut app_tmp = App::new();
    let wid_tmp = app_tmp.create_window(
        "bd-mot",
        LogicalSize::new(px(96.0), px(96.0)),
        ScaleFactor::ONE,
    );
    let root_tmp = app_tmp.window(wid_tmp).unwrap().root();
    let (slot_bd, _) = mot_bd.bind_node_with_parent(
        root_tmp,
        0,
        Vec2::new(20.0, 20.0),
        1.0,
        NodeMotionSnapshot {
            translate: Vec2::new(2.0, 1.0),
            ..NodeMotionSnapshot::IDENTITY
        },
    );
    let mut dl_bd_mot = DisplayList::default();
    dl_bd_mot.reset([96, 96], Color::hex(0x18181C));
    dl_bd_mot.emit_backdrop_blur(BackdropBlurItem {
        rect: [8.0, 8.0, 32.0, 32.0],
        radii: [4.0; 4],
        blur_px: 8.0,
        clip_id: 0,
        motion_id: slot_bd,
        pad: 0,
    });
    hr.render_frame(&dl_bd_mot, &mot_bd, &mut atlas).unwrap();

    let mut atl_a = GlyphAtlas::new(64, 4);
    atl_a.begin_frame(1, 0);
    let px4 = [255u8, 128, 64, 255].repeat(4 * 4);
    let _ = atl_a
        .alloc_upload_rgba_for_test(AtlasKind::Color, 4, 4, &px4)
        .unwrap();
    hr.render_frame(&dl_bd_mot, &mot_bd, &mut atl_a).unwrap();
    let _ = atl_a
        .alloc_upload_rgba_for_test(AtlasKind::Color, 4, 4, &px4)
        .unwrap();
    hr.render_frame(&dl_bd_mot, &mot_bd, &mut atl_a).unwrap();

    let mut atl_b = GlyphAtlas::new(64, 4);
    atl_b.begin_frame(1, 0);
    let _ = atl_b
        .alloc_upload_rgba_for_test(AtlasKind::Mask, 4, 4, &px4)
        .unwrap();
    let _ = atl_b.drain_dirty_uploads();
    hr.render_frame(&dl_bd_mot, &mot_bd, &mut atl_b).unwrap();
    let _ = atl_b
        .alloc_upload_rgba_for_test(AtlasKind::Mask, 4, 4, &px4)
        .unwrap();
    let _ = atl_b.drain_dirty_uploads();
    hr.render_frame(&dl_bd_mot, &mot_bd, &mut atl_b).unwrap();

    struct SkipBackend {
        skips: VecDeque<bool>,
        structural_renders: usize,
        motion_renders: usize,
        fence: u64,
    }
    impl RendererBackend for SkipBackend {
        fn backend_name(&self) -> &'static str {
            "skip-mock"
        }
        fn render_frame(
            &mut self,
            _dl: &DisplayList,
            _motion: &MotionTable,
            _atlas: &mut GlyphAtlas,
        ) -> Result<RenderStats, RenderError> {
            let skipped = self.skips.pop_front().unwrap_or(false);
            if !skipped {
                self.structural_renders += 1;
                self.fence += 1;
            }
            Ok(RenderStats {
                draw_calls: usize::from(!skipped),
                backend_name: "skip-mock",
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
            let skipped = self.skips.pop_front().unwrap_or(false);
            if !skipped {
                self.motion_renders += 1;
                self.fence += 1;
            }
            Ok(RenderStats {
                draw_calls: usize::from(!skipped),
                backend_name: "skip-mock",
                skipped,
                ..Default::default()
            })
        }
        fn completed_fence(&self) -> u64 {
            self.fence
        }
        fn readback(&mut self) -> Result<RgbaImage, RenderError> {
            Err(RenderError::Readback("mock".into()))
        }
    }

    let mut app = App::new();
    let wid = app.create_window(
        "skip-test",
        LogicalSize::new(px(160.0), px(120.0)),
        ScaleFactor::ONE,
    );
    let node = {
        let w = app.window_mut(wid).expect("window");
        let root = w.root();
        w.create_box(
            root,
            LayoutStyle::default().size(px(40.0), px(40.0)),
            VisualStyle::default().with_background(Color::hex(0x224466)),
        )
        .expect("box")
    };
    let mut backend = SkipBackend {
        skips: VecDeque::from([true, false]),
        structural_renders: 0,
        motion_renders: 0,
        fence: 0,
    };

    let f1 = app
        .step_window_with(wid, 0.016, 0.016, &mut backend)
        .expect("f1");
    assert!(f1.render_stats.skipped);
    assert!(!f1.did_render);
    assert!(!f1.idle);
    assert!(app.window_needs_work(wid));
    assert_eq!(backend.structural_renders, 0);

    let f2 = app
        .step_window_with(wid, 0.032, 0.016, &mut backend)
        .expect("f2");
    assert!(!f2.render_stats.skipped);
    assert!(f2.did_render);
    assert_eq!(backend.structural_renders, 1);

    let f3 = app
        .step_window_with(wid, 0.048, 0.016, &mut backend)
        .expect("f3");
    assert!(f3.idle);

    let w = app.window_mut(wid).expect("window");
    let _ = w.animate_scalar(
        Some(node),
        PropertyKind::TranslateX,
        0.0,
        10.0,
        TransitionCurve::Timed {
            duration_s: 0.05,
            easing: Easing::Linear,
            repeat: RepeatMode::Once,
        },
        0.0,
    );
    backend.skips = VecDeque::from([false, true, true, false]);
    let f4 = app
        .step_window_with(wid, 0.064, 0.016, &mut backend)
        .expect("bind motion slot");
    assert!(f4.did_render);

    let f5 = app
        .step_window_with(wid, 0.200, 0.136, &mut backend)
        .expect("final motion skipped");
    assert!(f5.render_stats.skipped);
    assert!(!f5.did_render);
    assert!(!f5.idle);
    assert!(app.window_needs_work(wid));

    let f5b = app
        .step_window_with(wid, 0.208, 0.008, &mut backend)
        .expect("retry motion skipped");
    assert!(f5b.render_stats.skipped);
    assert!(!f5b.did_render);
    assert!(!f5b.idle);

    let f6 = app
        .step_window_with(wid, 0.216, 0.008, &mut backend)
        .expect("final motion retried");
    assert!(!f6.render_stats.skipped);
    assert!(f6.did_render);
    assert!(f6.motion_only_update);
    assert_eq!(backend.motion_renders, 1);
}
