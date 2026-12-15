use std::{collections::VecDeque, sync::Arc};

use bytes::Bytes;
use windows::{
    Win32::{
        Foundation::{
            CloseHandle, DXGI_STATUS_OCCLUDED, E_FAIL, HWND, INVALID_HANDLE_VALUE, RECT, S_FALSE,
            S_OK,
        },
        Graphics::{
            Direct3D::ID3DBlob,
            Direct3D12::{
                D3D_SHADER_MODEL_6_5, D3D_SHADER_MODEL_6_6, D3D12_HEAP_TYPE_DEFAULT,
                D3D12_RESOURCE_BINDING_TIER_2, D3D12_RESOURCE_BINDING_TIER_3,
                D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, D3D12_RESOURCE_STATE_COMMON,
                D3D12_RESOURCE_STATE_PRESENT, D3D12SerializeVersionedRootSignature, ID3D12Device,
                ID3D12Resource,
            },
            Dxgi::{
                Common::DXGI_FORMAT_R8G8B8A8_UNORM_SRGB, DXGI_ERROR_DEVICE_REMOVED,
                DXGI_ERROR_DEVICE_RESET,
            },
        },
        System::Threading::{CreateEventW, CreateSemaphoreW, SetEvent},
    },
    core::HRESULT,
};

use crate::{
    animation::{MotionTable, NodeMotionSnapshot},
    app::{App, DamageState, quantize_damage_px},
    chart::{GpuChartGlow, GpuChartVertex, TessellatedChart},
    color::Color,
    error::RenderError,
    headless::{GpuTelemetry, HeadlessApp, HeadlessBackend, RenderStats, RgbaImage},
    math::{Affine2D, LogicalSize, ScaleFactor, Vec2, px},
    platform::windows::window::{WIN32_GUI_TEST_LOCK, Win32Window},
    render::{
        capacity::{
            AUX_TARGET_QUANTUM, BackendMode, DamageTracker, SURFACE_CAPACITY_QUANTUM,
            clamp_u32_rect, device_init_err, expand_u32_rect_for_f32, quantize_aux_capacity,
            quantize_surface_capacity, readback_err, rect_u32_overlaps_f32_padded,
            rects_overlap_padded, select_adapter_mode, should_trim_capacity, surface_err,
            union_u32_rect, uv_subregion_params,
        },
        d3d12::{
            device::{
                acquire_context_slot, acquire_shared_context, check_sm66_and_tier3,
                create_context_with, create_context_with_full_ops, create_context_with_ops,
                d3d_init_err, enum_adapter_with_flag, enum_adapter_with_flag_ops,
                evict_shared_context, find_first_hardware_adapter, open_d3d12_device_with,
                open_system_device_with,
            },
            memory::{
                DescriptorTable, FrameRing, FrameUploadArena, GpuMemoryTracker,
                PERSISTENT_SRV_CAPACITY, RTV_CAPACITY, TRANSIENT_SRV_PER_FRAME, TrackedResource,
                alloc_mapped_upload, begin_frame_reset_with, checked_rgba8_upload_layout,
                create_committed_buffer, create_committed_texture2d, create_direct_cmd_list_with,
                create_query_heap_with, create_query_readback_with, map_write_only_with,
                require_com, submit_cmd_list_with, transition_resource,
            },
            pipeline::{
                create_all_pipelines_with, create_universal_root_signature,
                create_universal_root_signature_with, pipeline_err, serialize_root_sig_with,
            },
            renderer::{
                D3d12Renderer, backdrop_world_rect, d3d_readback_err, evict_on_removed,
                expand_rect_over_backdrops,
            },
            swapchain::{
                D3d12Presenter, DCompSwapChainPresenter, PresentAcquire, PresentStatus,
                SWAPCHAIN_BUFFER_COUNT, SwapFrame, acquire_back_buffers_with,
                acquire_from_wait_result, acquire_waitable_slot, alloc_rtv_slots,
                checked_dirty_rect, classify_present_hr, close_waitable_handle,
                create_dcomp_swapchain_with, drain_waitable_tokens, finish_dcomp_present_hr,
                finish_present_hr, handle_present_status,
            },
        },
        types::{RenderDamage, RendererBackend},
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
    mb.set_frame_damage(RenderDamage::Partial([0, 0, 8, 8]));
    mb.set_in_modal_loop(true);
    mb.resize_surface(10, 10).unwrap();
    mb.trim_idle_resources().unwrap();
    assert_eq!(mb.last_gpu_time_us(), 0.0);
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
        quantize_damage_px(DamageState::Partial([10.4, 20.2, 30.1, 40.3]), [100, 100]),
        RenderDamage::Partial([10, 20, 31, 41])
    );

    let mut tracker = DamageTracker::new(3);
    tracker.record_frame_damage(RenderDamage::Partial([10, 10, 20, 20]));
    assert_eq!(tracker.render_rect_for(0, (200, 200)), RenderDamage::Full);
    assert_eq!(tracker.present_rect_for((200, 200)), RenderDamage::Full);
    tracker.mark_rendered(0);
    tracker.mark_presented();
    tracker.record_frame_damage(RenderDamage::Partial([30, 10, 20, 20]));
    tracker.mark_rendered(1);
    tracker.record_frame_damage(RenderDamage::Partial([50, 10, 20, 20]));
    tracker.mark_rendered(2);
    tracker.record_frame_damage(RenderDamage::Partial([70, 10, 20, 20]));
    assert_eq!(
        tracker.render_rect_for(0, (200, 200)),
        RenderDamage::Partial([30, 10, 60, 20])
    );
    assert_eq!(
        tracker.present_rect_for((200, 200)),
        RenderDamage::Partial([30, 10, 60, 20])
    );
    tracker.mark_rendered(0);
    tracker.mark_presented();
    tracker.record_frame_damage(RenderDamage::Empty);
    assert_eq!(tracker.render_rect_for(0, (200, 200)), RenderDamage::Empty);
    assert_eq!(tracker.present_rect_for((200, 200)), RenderDamage::Empty);
    tracker.invalidate_all();
    assert_eq!(tracker.render_rect_for(0, (200, 200)), RenderDamage::Full);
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
        enum_adapter_with_flag_ops(
            &mut || Err(windows::core::Error::from_hresult(E_FAIL)),
            &mut |_| unreachable!(),
        )
        .is_err()
    );
    assert!(
        enum_adapter_with_flag_ops(
            &mut || unsafe { ctx_ok.factory.EnumWarpAdapter() },
            &mut |_| { Err(windows::core::Error::from_hresult(E_FAIL)) },
        )
        .is_err()
    );
    assert!(
        open_system_device_with(&ctx_ok.factory, true, &mut |_| {
            Err(windows::core::Error::from_hresult(E_FAIL))
        })
        .is_err()
    );
    assert!(
        open_d3d12_device_with(&mut || Err(windows::core::Error::from_hresult(E_FAIL))).is_none()
    );
    assert!(open_d3d12_device_with(&mut || Ok(None)).is_none());

    let mut cache_slot = None;
    assert!(
        acquire_context_slot(&mut cache_slot, &mut |_| true, &mut || {
            Err(RenderError::NoAdapter)
        })
        .is_err()
    );
    assert!(
        acquire_context_slot(&mut cache_slot, &mut |_| true, &mut || {
            Ok(Arc::clone(&ctx_ok))
        })
        .is_ok()
    );
    assert!(
        acquire_context_slot(&mut cache_slot, &mut |_| true, &mut || {
            Err(RenderError::NoAdapter)
        })
        .is_ok()
    );
    assert!(
        acquire_context_slot(&mut cache_slot, &mut |_| false, &mut || {
            Ok(Arc::clone(&ctx_ok))
        })
        .is_ok()
    );
    evict_shared_context(&ctx_ok);
    let ctx_rebuilt = acquire_shared_context(BackendMode::Software).expect("warp ctx rebuilt");
    assert!(!Arc::ptr_eq(&ctx_ok, &ctx_rebuilt));

    let err_ctx = create_context_with(BackendMode::Hardware, &mut |_, _| {
        Err(RenderError::NoAdapter)
    });
    assert!(matches!(err_ctx, Err(RenderError::NoAdapter)));
    assert!(
        create_context_with_ops(
            BackendMode::Software,
            &mut || Err(RenderError::DeviceInit("factory fail".into())),
            &mut |_, _| unreachable!(),
            &mut |_, _| unreachable!(),
        )
        .is_err()
    );
    assert!(
        create_context_with_ops(
            BackendMode::Software,
            &mut || Ok(ctx_rebuilt.factory.clone()),
            &mut |_, _| Ok(ctx_rebuilt.device.clone()),
            &mut |_, _| Err(RenderError::DeviceInit("queue fail".into())),
        )
        .is_err()
    );
    assert!(
        create_universal_root_signature_with(
            &mut |_| Err(RenderError::DeviceInit("ser fail".into())),
            &mut |_| unreachable!(),
        )
        .is_err()
    );
    assert!(
        create_universal_root_signature_with(
            &mut |desc| {
                let mut blob: Option<ID3DBlob> = None;
                unsafe { D3D12SerializeVersionedRootSignature(desc, &mut blob, None) }.unwrap();
                Ok(blob.unwrap())
            },
            &mut |_| Err(RenderError::DeviceInit("create rs fail".into())),
        )
        .is_err()
    );
    let rs = create_universal_root_signature(&ctx_rebuilt.device).expect("root sig");
    assert!(
        create_all_pipelines_with(&rs, &mut |_| {
            Err(RenderError::DeviceInit("pso fail".into()))
        })
        .is_err()
    );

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

    let mut wn = false;
    assert!(finish_present_hr(&mut wn, S_OK).unwrap());
    assert!(wn);
    assert!(!finish_present_hr(&mut wn, DXGI_STATUS_OCCLUDED).unwrap());
    assert!(!wn);
    assert!(finish_present_hr(&mut wn, DXGI_ERROR_DEVICE_REMOVED).is_err());

    let mut committed = 0u32;
    let mut pending = true;
    assert!(finish_dcomp_present_hr(&mut wn, &mut pending, S_OK, &mut || committed += 1).unwrap());
    assert!(wn);
    assert_eq!(committed, 1);
    assert!(!pending);
    pending = true;
    assert!(
        !finish_dcomp_present_hr(&mut wn, &mut pending, DXGI_STATUS_OCCLUDED, &mut || {
            committed += 1
        })
        .unwrap()
    );
    assert!(!wn);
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

    let mut pend_invalid = 2u32;
    assert_eq!(
        drain_waitable_tokens(INVALID_HANDLE_VALUE, &mut pend_invalid),
        0
    );
    assert_eq!(pend_invalid, 0);
    let sem = unsafe { CreateSemaphoreW(None, 2, 2, None) }.expect("sem");
    let mut pend = 3u32;
    assert_eq!(drain_waitable_tokens(sem, &mut pend), 2);
    assert_eq!(pend, 1);
    unsafe {
        let _ = CloseHandle(sem);
    }

    assert_eq!(checked_dirty_rect(None, (100, 100)), None);
    assert_eq!(
        checked_dirty_rect(Some([0, 0, 10, 10]), (u32::MAX, 100)),
        None
    );
    assert_eq!(
        checked_dirty_rect(Some([u32::MAX, 0, 10, 10]), (100, 100)),
        None
    );
    assert_eq!(
        checked_dirty_rect(Some([10, 10, u32::MAX, 10]), (100, 100)),
        None
    );
    assert_eq!(
        checked_dirty_rect(Some([120, 10, 10, 10]), (100, 100)),
        None
    );
    assert_eq!(
        checked_dirty_rect(Some([50, 50, 80, 80]), (100, 100)),
        Some(RECT {
            left: 50,
            top: 50,
            right: 100,
            bottom: 100,
        })
    );

    assert!(matches!(
        acquire_from_wait_result(false, &mut || unreachable!()),
        PresentAcquire::Skip
    ));

    let desc_ok = DescriptorTable::new(&ctx_rebuilt.device).expect("desc");
    let tracker_sw = Arc::new(GpuMemoryTracker::default());
    let slots = [0u32; SWAPCHAIN_BUFFER_COUNT];
    assert!(
        acquire_back_buffers_with(
            &ctx_rebuilt.device,
            &tracker_sw,
            &desc_ok,
            &slots,
            &mut |_| Err(RenderError::Surface("get buffer fail".into())),
        )
        .is_err()
    );
    assert!(
        create_dcomp_swapchain_with(
            &mut || Err(RenderError::Surface("sc fail".into())),
            &mut |_| unreachable!(),
            &mut |_| unreachable!(),
            &mut |_| unreachable!(),
        )
        .is_err()
    );
}

#[test]
fn d3d12_upload_arena_growth_and_descriptor_recycling_covered() {
    let ctx = acquire_shared_context(BackendMode::Software).expect("warp context");
    assert_eq!(ctx.backend_label, "D3D12(WARP)");
    let tracker = Arc::new(GpuMemoryTracker::default());
    assert!(
        create_committed_buffer(
            &ctx.device,
            &tracker,
            u64::MAX,
            D3D12_HEAP_TYPE_DEFAULT,
            D3D12_RESOURCE_STATE_COMMON,
        )
        .is_err()
    );
    assert!(require_com::<ID3D12Resource>(None, "missing").is_err());
    assert!(map_write_only_with(&mut |_| Err(RenderError::Surface("map fail".into()))).is_err());

    assert!(checked_rgba8_upload_layout(0, 4, 0).is_err());
    assert!(checked_rgba8_upload_layout(4, 0, 0).is_err());
    assert!(checked_rgba8_upload_layout(u32::MAX, 1, 0).is_err());
    assert!(checked_rgba8_upload_layout(1_000_000_000, u32::MAX, 0).is_err());
    assert!(checked_rgba8_upload_layout(16385, 1, 16385 * 4).is_err());
    assert!(checked_rgba8_upload_layout(2, 2, 4).is_err());
    assert!(checked_rgba8_upload_layout(2, 2, 16).is_ok());

    let mut arena = FrameUploadArena::new(&ctx.device, &tracker, 256).expect("arena");
    let mut retired: Vec<TrackedResource> = Vec::new();
    let big = vec![42u8; 3 * 1024 * 1024];
    let (_, off0) = arena
        .write_bytes(&ctx.device, &tracker, &mut retired, 16, &big)
        .expect("big write");
    assert_eq!(off0, 0);
    assert_eq!(retired.len(), 1);
    let (_, off_empty) = arena
        .write_bytes(&ctx.device, &tracker, &mut retired, 16, &[])
        .expect("empty write");
    assert!(off_empty >= big.len() as u64);
    assert!(
        arena
            .alloc_rgba8_upload(
                &ctx.device,
                &tracker,
                &mut retired,
                2,
                2,
                DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
                &[0u8; 4],
            )
            .is_err()
    );
    assert!(
        arena
            .write_bytes(&ctx.device, &tracker, &mut retired, 16, &[])
            .is_ok()
    );
    assert!(
        arena
            .alloc_rgba8_upload(
                &ctx.device,
                &tracker,
                &mut retired,
                2,
                2,
                DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
                &[0u8; 16],
            )
            .is_ok()
    );
    arena.reset();
    retired.clear();

    assert!(
        DescriptorTable::new_with(
            &ctx.device,
            &mut |_| Err(RenderError::Surface("srv heap fail".into())),
            &mut |_| unreachable!(),
        )
        .is_err()
    );
    assert!(
        DescriptorTable::new_with(
            &ctx.device,
            &mut |d| unsafe { ctx.device.CreateDescriptorHeap(d) }.map_err(surface_err),
            &mut |_| Err(RenderError::Surface("rtv heap fail".into())),
        )
        .is_err()
    );

    let mut desc = DescriptorTable::new(&ctx.device).expect("desc table");
    let s0 = desc.alloc_persistent_srv(0).unwrap();
    desc.defer_free_persistent_srv(s0, 0);
    desc.recycle_retired_srvs(0);
    assert_eq!(desc.alloc_persistent_srv(0).unwrap(), s0);
    desc.defer_free_persistent_srv(s0, 5);
    assert_ne!(desc.alloc_persistent_srv(4).unwrap(), s0);
    desc.recycle_retired_srvs(4);
    desc.recycle_retired_srvs(5);
    assert_eq!(desc.alloc_persistent_srv(5).unwrap(), s0);
    for _ in 2..PERSISTENT_SRV_CAPACITY {
        let _ = desc.alloc_persistent_srv(5).unwrap();
    }
    assert!(desc.alloc_persistent_srv(5).is_err());
    desc.defer_free_persistent_srv(s0, 10);
    assert!(desc.alloc_persistent_srv(9).is_err());
    assert_eq!(desc.alloc_persistent_srv(10).unwrap(), s0);

    let r0 = desc.alloc_rtv().unwrap();
    desc.free_rtv(r0);
    assert_eq!(desc.alloc_rtv().unwrap(), r0);
    for _ in 1..RTV_CAPACITY {
        let _ = desc.alloc_rtv().unwrap();
    }
    assert!(desc.alloc_rtv().is_err());

    let t0 = desc.alloc_transient_srv(0).unwrap();
    for _ in 1..TRANSIENT_SRV_PER_FRAME {
        let _ = desc.alloc_transient_srv(0).unwrap();
    }
    assert!(desc.alloc_transient_srv(0).is_err());
    desc.reset_transient_srv(0);
    assert_eq!(desc.alloc_transient_srv(0).unwrap(), t0);

    assert!(
        FrameRing::new_with(
            &ctx.device,
            &tracker,
            &mut || Err(RenderError::Surface("alloc fail".into())),
            &mut |_| unreachable!(),
            &mut || unreachable!(),
            &mut || unreachable!(),
            &mut || unreachable!(),
            &mut || unreachable!(),
        )
        .is_err()
    );
    assert!(
        FrameRing::new_with(
            &ctx.device,
            &tracker,
            &mut || unsafe {
                ctx.device.CreateCommandAllocator(
                    windows::Win32::Graphics::Direct3D12::D3D12_COMMAND_LIST_TYPE_DIRECT,
                )
            }
            .map_err(surface_err),
            &mut |_| Err(RenderError::Surface("cmd fail".into())),
            &mut || unreachable!(),
            &mut || unreachable!(),
            &mut || unreachable!(),
            &mut || unreachable!(),
        )
        .is_err()
    );
    assert!(
        FrameRing::new_with(
            &ctx.device,
            &tracker,
            &mut || unsafe {
                ctx.device.CreateCommandAllocator(
                    windows::Win32::Graphics::Direct3D12::D3D12_COMMAND_LIST_TYPE_DIRECT,
                )
            }
            .map_err(surface_err),
            &mut |a| unsafe {
                ctx.device.CreateCommandList(
                    0,
                    windows::Win32::Graphics::Direct3D12::D3D12_COMMAND_LIST_TYPE_DIRECT,
                    a,
                    None,
                )
            }
            .map_err(surface_err),
            &mut || Err(RenderError::Surface("fence fail".into())),
            &mut || unreachable!(),
            &mut || unreachable!(),
            &mut || unreachable!(),
        )
        .is_err()
    );
    assert!(
        FrameRing::new_with(
            &ctx.device,
            &tracker,
            &mut || unsafe {
                ctx.device.CreateCommandAllocator(
                    windows::Win32::Graphics::Direct3D12::D3D12_COMMAND_LIST_TYPE_DIRECT,
                )
            }
            .map_err(surface_err),
            &mut |a| unsafe {
                ctx.device.CreateCommandList(
                    0,
                    windows::Win32::Graphics::Direct3D12::D3D12_COMMAND_LIST_TYPE_DIRECT,
                    a,
                    None,
                )
            }
            .map_err(surface_err),
            &mut || unsafe {
                ctx.device.CreateFence(
                    0,
                    windows::Win32::Graphics::Direct3D12::D3D12_FENCE_FLAG_NONE,
                )
            }
            .map_err(surface_err),
            &mut || Err(RenderError::Surface("event fail".into())),
            &mut || unreachable!(),
            &mut || unreachable!(),
        )
        .is_err()
    );
    assert!(
        FrameRing::new_with(
            &ctx.device,
            &tracker,
            &mut || unsafe {
                ctx.device.CreateCommandAllocator(
                    windows::Win32::Graphics::Direct3D12::D3D12_COMMAND_LIST_TYPE_DIRECT,
                )
            }
            .map_err(surface_err),
            &mut |a| unsafe {
                ctx.device.CreateCommandList(
                    0,
                    windows::Win32::Graphics::Direct3D12::D3D12_COMMAND_LIST_TYPE_DIRECT,
                    a,
                    None,
                )
            }
            .map_err(surface_err),
            &mut || unsafe {
                ctx.device.CreateFence(
                    0,
                    windows::Win32::Graphics::Direct3D12::D3D12_FENCE_FLAG_NONE,
                )
            }
            .map_err(surface_err),
            &mut || unsafe { CreateEventW(None, false, false, None) }.map_err(surface_err),
            &mut || Err(RenderError::Surface("qh fail".into())),
            &mut || unreachable!(),
        )
        .is_err()
    );
    assert!(
        FrameRing::new_with(
            &ctx.device,
            &tracker,
            &mut || unsafe {
                ctx.device.CreateCommandAllocator(
                    windows::Win32::Graphics::Direct3D12::D3D12_COMMAND_LIST_TYPE_DIRECT,
                )
            }
            .map_err(surface_err),
            &mut |a| unsafe {
                ctx.device.CreateCommandList(
                    0,
                    windows::Win32::Graphics::Direct3D12::D3D12_COMMAND_LIST_TYPE_DIRECT,
                    a,
                    None,
                )
            }
            .map_err(surface_err),
            &mut || unsafe {
                ctx.device.CreateFence(
                    0,
                    windows::Win32::Graphics::Direct3D12::D3D12_FENCE_FLAG_NONE,
                )
            }
            .map_err(surface_err),
            &mut || unsafe { CreateEventW(None, false, false, None) }.map_err(surface_err),
            &mut || {
                let qd = windows::Win32::Graphics::Direct3D12::D3D12_QUERY_HEAP_DESC {
                    Type: windows::Win32::Graphics::Direct3D12::D3D12_QUERY_HEAP_TYPE_TIMESTAMP,
                    Count: 4,
                    NodeMask: 0,
                };
                let mut qh: Option<windows::Win32::Graphics::Direct3D12::ID3D12QueryHeap> = None;
                unsafe { ctx.device.CreateQueryHeap(&qd, &mut qh) }.map_err(surface_err)?;
                require_com(qh, "query heap")
            },
            &mut || Err(RenderError::Surface("qrb fail".into())),
        )
        .is_err()
    );
    assert!(
        begin_frame_reset_with(
            &mut || Err(RenderError::Surface("reset alloc fail".into())),
            &mut || Ok(()),
        )
        .is_err()
    );
    assert!(
        begin_frame_reset_with(&mut || Ok(()), &mut || Err(RenderError::Surface(
            "reset cmd fail".into()
        )),)
        .is_err()
    );
    assert!(
        submit_cmd_list_with(
            &mut || Err(RenderError::Surface("close fail".into())),
            &mut || Ok(()),
        )
        .is_err()
    );
    assert!(
        submit_cmd_list_with(&mut || Ok(()), &mut || Err(RenderError::Surface(
            "signal fail".into()
        )),)
        .is_err()
    );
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
    partial.set_frame_damage(RenderDamage::Partial([158, 158, 68, 52]));
    partial.render_frame(&dl1, &motion, &mut atlas_p).unwrap();
    full.render_frame(&dl1, &motion, &mut atlas_f).unwrap();
    assert_eq!(partial.partial_scissor_frames(), 1);

    let img_p = partial.readback().unwrap();
    let img_f = full.readback().unwrap();
    let diff = img_p.diff(&img_f, 0).unwrap();
    assert_eq!(diff.max_channel_diff, 0);
    assert_eq!(diff.differing_pixels, 0);

    let dl2 = build_dl(3, Color::hex(0xF59E0B), true);
    partial.set_frame_damage(RenderDamage::Partial([160, 160, 64, 48]));
    partial.render_frame(&dl2, &motion, &mut atlas_p).unwrap();
    full.render_frame(&dl2, &motion, &mut atlas_f).unwrap();
    let img_p2 = partial.readback().unwrap();
    let img_f2 = full.readback().unwrap();
    assert_eq!(img_p2.diff(&img_f2, 1).unwrap().differing_pixels, 0);

    let dl3 = build_dl(4, Color::hex(0xF59E0B), true);
    partial.set_frame_damage(RenderDamage::Empty);
    let empty_stats = partial.render_frame(&dl3, &motion, &mut atlas_p).unwrap();
    assert!(!empty_stats.skipped);
    assert_eq!(empty_stats.draw_calls, 0);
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
    hr.trim_idle_resources().unwrap();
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
    for i in 0..512u32 {
        dl_imgs
            .images
            .push((ResourceId(10_000 + i), Arc::clone(&px1)));
    }
    hr.render_frame(&dl_imgs, &motion, &mut atlas).unwrap();
    assert_eq!(hr.image_cache_len(), 512);

    let mut dl_touch = DisplayList::default();
    dl_touch.reset([120, 80], bg);
    dl_touch.generation = 7;
    dl_touch.images.push((ResourceId(10_000), Arc::clone(&px1)));
    dl_touch.images.push((ResourceId(10_001), Arc::clone(&px1)));
    hr.render_frame(&dl_touch, &motion, &mut atlas).unwrap();
    assert_eq!(hr.image_cache_len(), 512);

    let mut dl_lru = DisplayList::default();
    dl_lru.reset([120, 80], bg);
    dl_lru.generation = 8;
    dl_lru.images.push((ResourceId(20_000), Arc::clone(&px1)));
    dl_lru.images.push((ResourceId(20_001), Arc::clone(&px1)));
    dl_lru.images.push((ResourceId(20_002), Arc::clone(&px1)));
    dl_lru.emit_tex_quad(
        TexQuad {
            rect: [0.0, 0.0, 8.0, 8.0],
            uv: [0.0, 0.0, 1.0, 1.0],
            color: Color::WHITE.to_premul_linear(),
            radii: [0.0; 4],
            meta: [0, 0, TexQuad::MODE_IMAGE, 0],
        },
        TexSource::Image(0),
    );
    hr.render_frame(&dl_lru, &motion, &mut atlas).unwrap();
    assert_eq!(hr.image_cache_len(), 512);
    assert!(hr.has_cached_image(ResourceId(10_000)));
    assert!(hr.has_cached_image(ResourceId(10_001)));
    assert!(!hr.has_cached_image(ResourceId(10_002)));
    assert!(!hr.has_cached_image(ResourceId(10_003)));
    assert!(!hr.has_cached_image(ResourceId(10_004)));
    assert!(hr.has_cached_image(ResourceId(10_005)));
    assert!(hr.has_cached_image(ResourceId(20_000)));
    assert!(hr.has_cached_image(ResourceId(20_001)));
    assert!(hr.has_cached_image(ResourceId(20_002)));
    assert!(hr.render_motion_only(&dl_lru, &motion, &mut atlas).is_ok());
}

#[test]
fn d3d12_presenter_mock_skip_occluded_device_lost_and_live_dcomp() {
    struct MockPresenter {
        tex: TrackedResource,
        rtv_slot: u32,
        active: (u32, u32),
        cap: (u32, u32),
        acquire_actions: VecDeque<u8>,
        present_results: VecDeque<Result<bool, RenderError>>,
        dirty_seen: Arc<std::sync::Mutex<Vec<Option<[u32; 4]>>>>,
        modal_seen: Vec<bool>,
        trimmed: bool,
        supports_dirty: bool,
        fail_resize: bool,
        fail_trim: bool,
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
            if self.fail_resize {
                return Err(RenderError::Surface("mock resize fail".into()));
            }
            self.active = (width.max(1), height.max(1));
            Ok(true)
        }
        fn trim_capacity(
            &mut self,
            _device: &ID3D12Device,
            _descriptors: &DescriptorTable,
        ) -> Result<bool, RenderError> {
            if self.fail_trim {
                return Err(RenderError::Surface("mock trim fail".into()));
            }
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
        fn present(&mut self, dirty_rect: Option<[u32; 4]>) -> Result<bool, RenderError> {
            self.dirty_seen.lock().unwrap().push(dirty_rect);
            self.present_results.pop_front().unwrap_or(Ok(true))
        }
        fn supports_dirty_rect_present(&self) -> bool {
            self.supports_dirty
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

    let mut r = D3d12Renderer::new_with_presenter(BackendMode::Auto, &mut |ctx, tracker, desc| {
        let tex = create_committed_texture2d(
            &ctx.device,
            tracker,
            64,
            64,
            DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
            D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
            D3D12_RESOURCE_STATE_PRESENT,
            None,
        )?;
        let rtv_slot = desc.alloc_rtv()?;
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
            acquire_actions: VecDeque::from([1, 0, 0, 0, 0, 2]),
            present_results: VecDeque::from([
                Ok(false),
                Ok(true),
                Err(RenderError::Surface("mock present fail".into())),
            ]),
            dirty_seen: Arc::new(std::sync::Mutex::new(Vec::new())),
            modal_seen: Vec::new(),
            trimmed: false,
            supports_dirty: true,
            fail_resize: false,
            fail_trim: false,
        }))
    })
    .expect("mock presenter renderer");
    assert!(
        D3d12Renderer::build_with_context(Err(RenderError::NoAdapter), &mut |_, _, _| {
            Ok((None, None))
        })
        .is_err()
    );
    assert!(
        D3d12Renderer::new_with_presenter(BackendMode::Auto, &mut |_, _, _| {
            Err(RenderError::Surface("mock init fail".into()))
        })
        .is_err()
    );
    let ctx_sw = acquire_shared_context(BackendMode::Software).expect("sw ctx");
    let mut missing_off =
        D3d12Renderer::build_with_context(Ok(ctx_sw), &mut |_, _, _| Ok((None, None)))
            .expect("missing offscreen");
    let mut atlas = GlyphAtlas::default();
    let mot = MotionTable::default();
    let mut dl = DisplayList::default();
    dl.reset([64, 64], Color::hex(0x18181C));
    assert!(missing_off.render_frame(&dl, &mot, &mut atlas).is_err());
    assert!(missing_off.readback().is_err());

    assert!(r.readback().is_err());
    assert!(r.readback_full_target().is_err());
    r.set_in_modal_loop(true);
    r.resize_surface(128, 128).unwrap();
    r.trim_idle_resources().unwrap();

    r.set_frame_damage(RenderDamage::Partial([4, 4, 16, 16]));
    assert!(r.render_frame(&dl, &mot, &mut atlas).unwrap().skipped);
    r.set_frame_damage(RenderDamage::Empty);
    assert!(r.render_frame(&dl, &mot, &mut atlas).unwrap().skipped);
    r.set_frame_damage(RenderDamage::Partial([24, 24, 16, 16]));
    assert!(!r.render_frame(&dl, &mot, &mut atlas).unwrap().skipped);
    r.set_frame_damage(RenderDamage::Empty);
    let empty_mock = r.render_frame(&dl, &mot, &mut atlas).unwrap();
    assert!(!empty_mock.skipped);
    assert_eq!(empty_mock.draw_calls, 0);
    assert!(r.render_frame(&dl, &mot, &mut atlas).is_err());
    assert!(r.render_frame(&dl, &mot, &mut atlas).is_err());

    let mut r_discard =
        D3d12Renderer::new_with_presenter(BackendMode::Auto, &mut |ctx, tracker, desc| {
            let tex = create_committed_texture2d(
                &ctx.device,
                tracker,
                64,
                64,
                DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
                D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
                D3D12_RESOURCE_STATE_PRESENT,
                None,
            )?;
            let rtv_slot = desc.alloc_rtv()?;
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
                acquire_actions: VecDeque::new(),
                present_results: VecDeque::new(),
                dirty_seen: Arc::new(std::sync::Mutex::new(Vec::new())),
                modal_seen: Vec::new(),
                trimmed: false,
                supports_dirty: false,
                fail_resize: true,
                fail_trim: true,
            }))
        })
        .expect("discard mock");
    r_discard.render_frame(&dl, &mot, &mut atlas).unwrap();
    r_discard.set_frame_damage(RenderDamage::Partial([8, 8, 12, 12]));
    r_discard.render_frame(&dl, &mot, &mut atlas).unwrap();
    assert_eq!(r_discard.full_render_frames(), 2);
    assert_eq!(r_discard.partial_scissor_frames(), 0);
    assert!(r_discard.resize_surface(128, 128).is_err());
    assert!(r_discard.trim_idle_resources().is_err());

    let mut r_bd_skip =
        D3d12Renderer::new_with_presenter(BackendMode::Auto, &mut |ctx, tracker, desc| {
            let tex = create_committed_texture2d(
                &ctx.device,
                tracker,
                64,
                64,
                DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
                D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
                D3D12_RESOURCE_STATE_PRESENT,
                None,
            )?;
            let rtv_slot = desc.alloc_rtv()?;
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
                acquire_actions: VecDeque::from([0, 1, 0]),
                present_results: VecDeque::from([Ok(true), Ok(true)]),
                dirty_seen: Arc::new(std::sync::Mutex::new(Vec::new())),
                modal_seen: Vec::new(),
                trimmed: false,
                supports_dirty: true,
                fail_resize: false,
                fail_trim: false,
            }))
        })
        .expect("bd skip mock");
    r_bd_skip.render_frame(&dl, &mot, &mut atlas).unwrap();
    r_bd_skip.set_frame_damage(RenderDamage::Partial([10, 10, 10, 10]));
    assert!(
        r_bd_skip
            .render_frame(&dl, &mot, &mut atlas)
            .unwrap()
            .skipped
    );
    let mut dl_bd_mock = DisplayList::default();
    dl_bd_mock.reset([64, 64], Color::hex(0x18181C));
    dl_bd_mock.emit_backdrop_blur(BackdropBlurItem {
        rect: [0.0, 0.0, 64.0, 64.0],
        radii: [0.0; 4],
        blur_px: 8.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    });
    r_bd_skip.set_frame_damage(RenderDamage::Empty);
    assert!(
        !r_bd_skip
            .render_frame(&dl_bd_mock, &mot, &mut atlas)
            .unwrap()
            .skipped
    );
    assert_eq!(r_bd_skip.partial_scissor_frames(), 0);

    let dirty_log = Arc::new(std::sync::Mutex::new(Vec::new()));
    let dirty_log_ref = Arc::clone(&dirty_log);
    let mut r_bd_partial =
        D3d12Renderer::new_with_presenter(BackendMode::Auto, &mut |ctx, tracker, desc| {
            let tex = create_committed_texture2d(
                &ctx.device,
                tracker,
                128,
                128,
                DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
                D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
                D3D12_RESOURCE_STATE_PRESENT,
                None,
            )?;
            let rtv_slot = desc.alloc_rtv()?;
            desc.write_rtv(
                &ctx.device,
                rtv_slot,
                &tex.resource,
                DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
            );
            Ok(Box::new(MockPresenter {
                tex,
                rtv_slot,
                active: (128, 128),
                cap: (128, 128),
                acquire_actions: VecDeque::from([0, 1, 0, 1, 0]),
                present_results: VecDeque::from([Ok(true), Ok(true), Ok(true)]),
                dirty_seen: Arc::clone(&dirty_log_ref),
                modal_seen: Vec::new(),
                trimmed: false,
                supports_dirty: true,
                fail_resize: false,
                fail_trim: false,
            }))
        })
        .expect("bd partial mock");
    let mut dl_128 = DisplayList::default();
    dl_128.reset([128, 128], Color::hex(0x18181C));
    let mut dl_bd_partial = DisplayList::default();
    dl_bd_partial.reset([128, 128], Color::hex(0x18181C));
    dl_bd_partial.emit_backdrop_blur(BackdropBlurItem {
        rect: [16.0, 16.0, 40.0, 40.0],
        radii: [0.0; 4],
        blur_px: 8.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    });
    r_bd_partial
        .render_frame(&dl_bd_partial, &mot, &mut atlas)
        .unwrap();
    r_bd_partial.set_frame_damage(RenderDamage::Partial([20, 20, 8, 8]));
    assert!(
        r_bd_partial
            .render_frame(&dl_bd_partial, &mot, &mut atlas)
            .unwrap()
            .skipped
    );
    r_bd_partial.set_frame_damage(RenderDamage::Empty);
    assert!(
        !r_bd_partial
            .render_frame(&dl_bd_partial, &mot, &mut atlas)
            .unwrap()
            .skipped
    );
    r_bd_partial.set_frame_damage(RenderDamage::Partial([24, 24, 8, 8]));
    assert!(
        r_bd_partial
            .render_frame(&dl_128, &mot, &mut atlas)
            .unwrap()
            .skipped
    );
    r_bd_partial.set_frame_damage(RenderDamage::Empty);
    assert!(
        !r_bd_partial
            .render_frame(&dl_bd_partial, &mot, &mut atlas)
            .unwrap()
            .skipped
    );
    assert_eq!(r_bd_partial.partial_scissor_frames(), 2);
    assert_eq!(
        *dirty_log.lock().unwrap(),
        vec![None, Some([0, 0, 76, 76]), Some([0, 0, 76, 76])]
    );

    let _lock = WIN32_GUI_TEST_LOCK.lock();
    assert!(
        D3d12Renderer::new_for_win32_window(
            HWND::default(),
            LogicalSize::new(px(120.0), px(80.0)),
            ScaleFactor::ONE,
            BackendMode::Auto,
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
    let win_b = Win32Window::create_hidden(&cfg, Dispatcher::new()).expect("hwnd track b");
    let mut dc = D3d12Renderer::new_for_win32_window(
        win_b.hwnd(),
        cfg.size,
        ScaleFactor::ONE,
        BackendMode::Auto,
    )
    .expect("dcomp renderer");
    let initial_bytes = dc.committed_gpu_bytes();
    assert!(dc.surface_capacity_dimensions().is_some());
    assert!(initial_bytes > 0);
    assert_eq!(dc.current_max_latency(), 1);
    dc.set_in_modal_loop(false);
    dc.set_in_modal_loop(true);
    assert_eq!(dc.current_max_latency(), 2);
    dc.set_in_modal_loop(false);
    assert_eq!(dc.current_max_latency(), 1);
    let mut dl_b = DisplayList::default();
    dl_b.reset([320, 200], Color::hex(0x18181C));
    for gen_i in 1..=5u64 {
        dl_b.generation = gen_i;
        if gen_i >= 4 {
            dc.set_frame_damage(RenderDamage::Partial([10, 10, 40, 20]));
        }
        let _ = dc
            .render_frame(&dl_b, &mot, &mut atlas)
            .expect("render track b");
    }
    assert!(dc.dirty_present_count() >= 1);
    dc.resize_surface(1600, 1100).unwrap();
    dc.resize_surface(1600, 1100).unwrap();
    dl_b.reset([1600, 1100], Color::hex(0x18181C));
    dl_b.generation = 6;
    let _ = dc
        .render_frame(&dl_b, &mot, &mut atlas)
        .expect("render after dcomp resize");
    assert!(dc.resize_buffers_count() >= 1);
    assert!(dc.committed_gpu_bytes() > initial_bytes);
    dc.resize_surface(320, 200).unwrap();
    dc.trim_idle_resources().unwrap();
    dc.trim_idle_resources().unwrap();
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
    headless.trim_idle_resources(wid).unwrap();
    assert!(headless.close_window(wid));
    assert!(headless.gpu_telemetry(wid).is_none());
    assert!(headless.trim_idle_resources(wid).is_ok());
}

#[test]
fn d3d12_edge_paths_unpremul_atlas_growth_layers_charts_and_skip_backend() {
    use crate::{
        animation::{Easing, PropertyKind, RepeatMode, TransitionCurve},
        scene::RenderBatch,
    };

    let ctx = acquire_shared_context(BackendMode::Software).expect("warp");
    let tracker = Arc::new(GpuMemoryTracker::default());
    let mut ring = FrameRing::new(&ctx.device, &tracker).expect("ring");
    let mut desc = DescriptorTable::new(&ctx.device).expect("desc");
    let tex = create_committed_texture2d(
        &ctx.device,
        &tracker,
        8,
        8,
        DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
        D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        D3D12_RESOURCE_STATE_PRESENT,
        None,
    )
    .expect("tex");
    let _ = ring.begin_frame(&mut desc, 0).expect("begin");
    transition_resource(
        &ring.cmd_list,
        &tex.resource,
        D3D12_RESOURCE_STATE_PRESENT,
        D3D12_RESOURCE_STATE_PRESENT,
    );
    let _ = ring.end_and_submit(&ctx.queue).expect("submit");
    ring.drain(&mut desc, 0);

    let mut hr = D3d12Renderer::new_headless(64, 64, BackendMode::Auto).expect("headless");
    let backend_ref: &mut dyn RendererBackend = &mut hr;
    backend_ref.set_in_modal_loop(true);
    backend_ref.trim_idle_resources().unwrap();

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

    hr.set_frame_damage(RenderDamage::Partial([60, 60, 20, 20]));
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
            translate: Vec2::new(40.0, 0.0),
            ..NodeMotionSnapshot::IDENTITY
        },
    );
    let bds = [
        BackdropBlurItem {
            rect: [8.0, 8.0, 32.0, 32.0],
            radii: [4.0; 4],
            blur_px: 8.0,
            clip_id: 0,
            motion_id: slot_bd,
            pad: 0,
        },
        BackdropBlurItem {
            rect: [72.0, 8.0, 32.0, 32.0],
            radii: [4.0; 4],
            blur_px: 8.0,
            clip_id: 0,
            motion_id: 0,
            pad: 0,
        },
    ];
    let wr0 = backdrop_world_rect(&bds[0], &mot_bd);
    assert!((wr0[0] - 48.0).abs() < 1e-3);
    assert_eq!(
        expand_rect_over_backdrops([44, 12, 10, 10], &bds, &mot_bd, (256, 256)),
        RenderDamage::Partial([28, 0, 96, 60])
    );
    assert_eq!(
        expand_rect_over_backdrops([0, 0, 230, 230], &bds, &mot_bd, (256, 256)),
        RenderDamage::Full
    );

    let mut dl_layer_bd = DisplayList::default();
    dl_layer_bd.reset([128, 128], Color::hex(0x18181C));
    dl_layer_bd.emit_quad(EffectQuad::solid(
        [0.0, 0.0, 128.0, 128.0],
        [0.0; 4],
        Color::hex(0xEF4444).to_premul_linear(),
        0,
        0,
    ));
    dl_layer_bd.push_layer([0.0, 0.0, 128.0, 128.0], 0.5, 0);
    dl_layer_bd.emit_backdrop_blur(BackdropBlurItem {
        rect: [16.0, 16.0, 48.0, 48.0],
        radii: [0.0; 4],
        blur_px: 6.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    });
    dl_layer_bd.pop_layer();
    let mut hr_layer = D3d12Renderer::new_headless(128, 128, BackendMode::Auto).expect("layer bd");
    hr_layer
        .render_frame(&dl_layer_bd, &mot_bd, &mut atlas)
        .unwrap();
    let l_img = hr_layer.readback().unwrap();
    let l_px = l_img.pixel_at(40, 40);
    assert!(l_px[0] > 100);
    hr_layer.set_frame_damage(RenderDamage::Partial([80, 80, 16, 16]));
    dl_layer_bd.generation += 1;
    hr_layer
        .render_frame(&dl_layer_bd, &mot_bd, &mut atlas)
        .unwrap();
    assert!(hr_layer.partial_scissor_frames() >= 1);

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

    let mut dl_buf_grow = DisplayList::default();
    dl_buf_grow.reset([96, 96], Color::hex(0x18181C));
    for i in 0..300u32 {
        dl_buf_grow.emit_quad(EffectQuad::solid(
            [(i % 10) as f32, (i / 10) as f32, 4.0, 4.0],
            [0.0; 4],
            [0.2, 0.4, 0.6, 1.0],
            0,
            0,
        ));
    }
    hr.render_frame(&dl_buf_grow, &mot_bd, &mut atl_b).unwrap();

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

#[test]
fn d3d12_m1_error_seams_and_exhaustion_paths_covered() {
    use crate::render::d3d12::memory::{DefaultBuffer, SceneGpuBuffers};

    let _ = d3d_init_err(E_FAIL.into());
    let _ = pipeline_err(E_FAIL.into());
    let _ = d3d_readback_err(E_FAIL.into());

    assert!(serialize_root_sig_with(&mut |_| Err(E_FAIL.into())).is_err());
    assert!(serialize_root_sig_with(&mut |_| Ok(())).is_err());

    let ctx = acquire_shared_context(BackendMode::Software).expect("warp ctx");
    evict_on_removed(&ctx, false);
    evict_on_removed(&ctx, true);
    let ctx = acquire_shared_context(BackendMode::Software).expect("warp ctx 2");

    assert!(
        enum_adapter_with_flag_ops(&mut || Err(windows::core::Error::from(E_FAIL)), &mut |_| {
            unreachable!()
        })
        .is_err()
    );
    assert!(
        find_first_hardware_adapter::<
            windows::Win32::Graphics::Dxgi::IDXGIAdapter1,
            ID3D12Device,
            windows::core::Error,
        >(
            &mut |i| {
                if i == 0 {
                    enum_adapter_with_flag_ops(
                        &mut || {
                            unsafe {
                                ctx.factory.EnumAdapterByGpuPreference(
                                    0,
                                    windows::Win32::Graphics::Dxgi::DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE,
                                )
                            }
                        },
                        &mut |_| {
                            Ok(windows::Win32::Graphics::Dxgi::DXGI_ADAPTER_DESC1 {
                                Flags: windows::Win32::Graphics::Dxgi::DXGI_ADAPTER_FLAG_SOFTWARE.0
                                    as u32,
                                ..Default::default()
                            })
                        },
                    )
                } else {
                    Err(E_FAIL.into())
                }
            },
            &mut |_| unreachable!(),
        )
        .is_none()
    );
    assert!(
        find_first_hardware_adapter::<
            windows::Win32::Graphics::Dxgi::IDXGIAdapter1,
            ID3D12Device,
            windows::core::Error,
        >(
            &mut |i| {
                if i == 0 {
                    enum_adapter_with_flag_ops(
                        &mut || {
                            unsafe {
                                ctx.factory.EnumAdapterByGpuPreference(
                                    0,
                                    windows::Win32::Graphics::Dxgi::DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE,
                                )
                            }
                        },
                        &mut |_| Ok(windows::Win32::Graphics::Dxgi::DXGI_ADAPTER_DESC1::default()),
                    )
                } else {
                    Err(E_FAIL.into())
                }
            },
            &mut |_| None,
        )
        .is_none()
    );

    assert!(
        create_context_with_full_ops(
            BackendMode::Software,
            &mut || Ok(ctx.factory.clone()),
            &mut |_, _| Ok(ctx.device.clone()),
            &mut |_, _| Ok(ctx.queue.clone()),
            &mut |_| Err(RenderError::DeviceInit("rs fail".into())),
            &mut |_, _| unreachable!(),
        )
        .is_err()
    );
    assert!(
        create_context_with_full_ops(
            BackendMode::Software,
            &mut || Ok(ctx.factory.clone()),
            &mut |_, _| Ok(ctx.device.clone()),
            &mut |_, _| Ok(ctx.queue.clone()),
            &mut |_| Ok(ctx.root_sig.clone()),
            &mut |_, _| Err(RenderError::DeviceInit("pso fail".into())),
        )
        .is_err()
    );

    assert!(checked_dirty_rect(Some([0, 0, 10, 10]), (100, u32::MAX)).is_none());
    assert!(checked_dirty_rect(Some([0, u32::MAX, 10, 10]), (100, 100)).is_none());
    assert!(checked_dirty_rect(Some([0, 10, u32::MAX, 10]), (100, 100)).is_none());
    assert!(checked_dirty_rect(Some([0, 10, 10, u32::MAX]), (100, 100)).is_none());
    assert!(checked_dirty_rect(Some([0, 10, 10, i32::MAX as u32]), (100, 100)).is_none());
    assert_eq!(
        checked_dirty_rect(Some([0, 10, 10, (i32::MAX as u32) - 10]), (100, 100)),
        Some(RECT {
            left: 0,
            top: 10,
            right: 10,
            bottom: 100,
        })
    );

    let mut desc_rtv_full = DescriptorTable::new(&ctx.device).expect("desc");
    for _ in 0..RTV_CAPACITY {
        desc_rtv_full.alloc_rtv().unwrap();
    }
    assert!(alloc_rtv_slots(&mut desc_rtv_full).is_err());

    let make_sc1 = || {
        let sc_desc = windows::Win32::Graphics::Dxgi::DXGI_SWAP_CHAIN_DESC1 {
            Width: 64,
            Height: 64,
            Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R8G8B8A8_UNORM,
            Stereo: false.into(),
            SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: windows::Win32::Graphics::Dxgi::DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: SWAPCHAIN_BUFFER_COUNT as u32,
            Scaling: windows::Win32::Graphics::Dxgi::DXGI_SCALING_STRETCH,
            SwapEffect: windows::Win32::Graphics::Dxgi::DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: windows::Win32::Graphics::Dxgi::Common::DXGI_ALPHA_MODE_IGNORE,
            Flags:
                windows::Win32::Graphics::Dxgi::DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT.0
                    as u32,
        };
        unsafe {
            ctx.factory
                .CreateSwapChainForComposition(&ctx.queue, &sc_desc, None)
        }
        .map_err(surface_err)
    };
    assert!(
        create_dcomp_swapchain_with(
            &mut || make_sc1(),
            &mut |_| Err(RenderError::Surface("sc3 fail".into())),
            &mut |_| unreachable!(),
            &mut |_| unreachable!(),
        )
        .is_err()
    );
    assert!(
        create_dcomp_swapchain_with(
            &mut || make_sc1(),
            &mut |sc1| windows::core::Interface::cast(sc1).map_err(surface_err),
            &mut |_| Err(RenderError::Surface("unk fail".into())),
            &mut |_| unreachable!(),
        )
        .is_err()
    );
    assert!(
        create_dcomp_swapchain_with(
            &mut || make_sc1(),
            &mut |sc1| windows::core::Interface::cast(sc1).map_err(surface_err),
            &mut |sc3| windows::core::Interface::cast(sc3).map_err(surface_err),
            &mut |_| Err(RenderError::Surface("content fail".into())),
        )
        .is_err()
    );

    let tracker = Arc::new(GpuMemoryTracker::default());
    assert!(require_com::<ID3D12Resource>(None, "missing").is_err());
    assert!(
        alloc_mapped_upload(&ctx.device, &tracker, 256, &mut |_| Err(surface_err(
            "map fail"
        )))
        .is_err()
    );
    assert!(FrameUploadArena::new(&ctx.device, &tracker, 1u64 << 48).is_err());
    let mut arena = FrameUploadArena::new(&ctx.device, &tracker, 256).unwrap();
    let mut retired = Vec::new();
    assert!(
        arena
            .reserve_structured::<u8>(&ctx.device, &tracker, &mut retired, 1usize << 48)
            .is_err()
    );
    let _ = arena
        .reserve_structured::<u8>(&ctx.device, &tracker, &mut retired, 1)
        .unwrap();

    assert!(
        create_direct_cmd_list_with(&mut || Err(surface_err("cl fail")), &mut |_| unreachable!())
            .is_err()
    );
    assert!(
        create_direct_cmd_list_with(
            &mut || {
                let alloc: windows::Win32::Graphics::Direct3D12::ID3D12CommandAllocator = unsafe {
                    ctx.device.CreateCommandAllocator(
                        windows::Win32::Graphics::Direct3D12::D3D12_COMMAND_LIST_TYPE_DIRECT,
                    )
                }
                .map_err(surface_err)?;
                unsafe {
                    ctx.device.CreateCommandList(
                        0,
                        windows::Win32::Graphics::Direct3D12::D3D12_COMMAND_LIST_TYPE_DIRECT,
                        &alloc,
                        None,
                    )
                }
                .map_err(surface_err)
            },
            &mut |_| Err(surface_err("close fail")),
        )
        .is_err()
    );
    assert!(create_query_heap_with(&mut |_| Err(surface_err("qh fail"))).is_err());
    assert!(create_query_heap_with(&mut |_| Ok(())).is_err());
    assert!(
        create_query_readback_with(&mut || Err(surface_err("rb fail")), &mut |_| unreachable!())
            .is_err()
    );
    assert!(
        create_query_readback_with(
            &mut || {
                create_committed_buffer(
                    &ctx.device,
                    &tracker,
                    256,
                    windows::Win32::Graphics::Direct3D12::D3D12_HEAP_TYPE_READBACK,
                    windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_STATE_COPY_DEST,
                )
            },
            &mut |_| Err(surface_err("map rb fail")),
        )
        .is_err()
    );

    tracker.set_fail_on_op(1);
    assert!(FrameRing::new(&ctx.device, &tracker).is_err());
    tracker.set_fail_on_op(0);

    let mut ring = FrameRing::new(&ctx.device, &tracker).unwrap();
    let mut desc = DescriptorTable::new(&ctx.device).unwrap();
    ring.set_test_faults(true, false);
    assert!(ring.begin_frame(&mut desc, ctx.timestamp_freq).is_err());
    ring.set_test_faults(false, true);
    let _ = ring.begin_frame(&mut desc, ctx.timestamp_freq).unwrap();
    assert!(ring.end_and_submit(&ctx.queue).is_err());
    unsafe {
        let _ = ring.cmd_list.Close();
    }
    ring.set_test_faults(false, false);

    let mut db = DefaultBuffer::new(
        &ctx.device,
        &tracker,
        &mut desc,
        16,
        16,
        true,
        windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_STATE_COMMON,
    )
    .unwrap();
    let _ = ring.begin_frame(&mut desc, ctx.timestamp_freq).unwrap();
    let big_bytes = vec![0u8; 512];
    let mut db_no_srv = DefaultBuffer::new(
        &ctx.device,
        &tracker,
        &mut desc,
        16,
        16,
        false,
        windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_STATE_COMMON,
    )
    .unwrap();
    db_no_srv
        .upload_bytes(
            &ctx.device,
            &tracker,
            &mut desc,
            &ring.cmd_list,
            &mut arena,
            &mut retired,
            2,
            1,
            &big_bytes,
        )
        .unwrap();
    db.upload_bytes(
        &ctx.device,
        &tracker,
        &mut desc,
        &ring.cmd_list,
        &mut arena,
        &mut retired,
        2,
        1,
        &big_bytes,
    )
    .unwrap();
    tracker.set_fail_on_op(1);
    assert!(
        db.upload_bytes(
            &ctx.device,
            &tracker,
            &mut desc,
            &ring.cmd_list,
            &mut arena,
            &mut retired,
            3,
            1,
            &[0u8; 1024],
        )
        .is_err()
    );
    for _ in 0..PERSISTENT_SRV_CAPACITY {
        if desc.alloc_persistent_srv(0).is_err() {
            break;
        }
    }
    assert!(
        db.upload_bytes(
            &ctx.device,
            &tracker,
            &mut desc,
            &ring.cmd_list,
            &mut arena,
            &mut retired,
            4,
            1,
            &[0u8; 1024],
        )
        .is_err()
    );
    tracker.set_fail_on_op(1);
    assert!(
        db.upload_bytes(
            &ctx.device,
            &tracker,
            &mut desc,
            &ring.cmd_list,
            &mut arena,
            &mut retired,
            5,
            1,
            &[0u8; 16],
        )
        .is_err()
    );
    let _ = ring.end_and_submit(&ctx.queue).unwrap();
    ring.drain(&mut desc, ctx.timestamp_freq);

    {
        let mut d_few = DescriptorTable::new(&ctx.device).unwrap();
        for _ in 0..(PERSISTENT_SRV_CAPACITY - 2) {
            d_few.alloc_persistent_srv(0).unwrap();
        }
        assert!(SceneGpuBuffers::new(&ctx.device, &tracker, &mut d_few).is_err());
        let mut d_ok = DescriptorTable::new(&ctx.device).unwrap();
        tracker.set_fail_on_op(4);
        assert!(SceneGpuBuffers::new(&ctx.device, &tracker, &mut d_ok).is_err());
        tracker.set_fail_on_op(0);
    }

    assert!(
        D3d12Renderer::build_with_ops(
            Ok(Arc::clone(&ctx)),
            &mut |_| Err(surface_err("desc fail")),
            &mut |_, _| unreachable!(),
            &mut |_, _| unreachable!(),
            &mut |_, _, _| unreachable!(),
        )
        .is_err()
    );
    assert!(
        D3d12Renderer::build_with_ops(
            Ok(Arc::clone(&ctx)),
            &mut |c| DescriptorTable::new(&c.device),
            &mut |_, _| Err(surface_err("ring fail")),
            &mut |_, _| unreachable!(),
            &mut |_, _, _| unreachable!(),
        )
        .is_err()
    );
    assert!(
        D3d12Renderer::build_with_ops(
            Ok(Arc::clone(&ctx)),
            &mut |c| DescriptorTable::new(&c.device),
            &mut |c, t| FrameRing::new(&c.device, t),
            &mut |_, _| Err(surface_err("fb fail")),
            &mut |_, _, _| unreachable!(),
        )
        .is_err()
    );
    assert!(
        D3d12Renderer::build_with_ops(
            Ok(Arc::clone(&ctx)),
            &mut |c| {
                let mut d = DescriptorTable::new(&c.device)?;
                for _ in 0..(PERSISTENT_SRV_CAPACITY - 2) {
                    d.alloc_persistent_srv(0)?;
                }
                Ok(d)
            },
            &mut |c, t| FrameRing::new(&c.device, t),
            &mut |c, t| {
                create_committed_texture2d(
                    &c.device,
                    t,
                    1,
                    1,
                    DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
                    windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_FLAG_NONE,
                    windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_STATE_COPY_DEST,
                    None,
                )
            },
            &mut |_, _, _| Ok((None, None)),
        )
        .is_err()
    );
    assert!(
        D3d12Renderer::build_with_ops(
            Ok(Arc::clone(&ctx)),
            &mut |c| {
                let mut d = DescriptorTable::new(&c.device)?;
                for _ in 0..(PERSISTENT_SRV_CAPACITY - 5) {
                    d.alloc_persistent_srv(0)?;
                }
                Ok(d)
            },
            &mut |c, t| FrameRing::new(&c.device, t),
            &mut |c, t| {
                create_committed_texture2d(
                    &c.device,
                    t,
                    1,
                    1,
                    DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
                    windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_FLAG_NONE,
                    windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_STATE_COPY_DEST,
                    None,
                )
            },
            &mut |_, _, _| Ok((None, None)),
        )
        .is_err()
    );
    assert!(
        D3d12Renderer::build_with_ops(
            Ok(Arc::clone(&ctx)),
            &mut |c| {
                let mut d = DescriptorTable::new(&c.device)?;
                for _ in 0..RTV_CAPACITY {
                    d.alloc_rtv()?;
                }
                Ok(d)
            },
            &mut |c, t| FrameRing::new(&c.device, t),
            &mut |c, t| {
                create_committed_texture2d(
                    &c.device,
                    t,
                    1,
                    1,
                    DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
                    windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_FLAG_NONE,
                    windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_STATE_COPY_DEST,
                    None,
                )
            },
            &mut |_, _, _| Ok((None, Some((64, 64, 64, 64)))),
        )
        .is_err()
    );

    {
        let _lock = WIN32_GUI_TEST_LOCK.lock();
        let cfg = WindowConfig {
            title: String::from("DCompSeamTest"),
            size: LogicalSize::new(px(120.0), px(80.0)),
            min_size: None,
            max_size: None,
            resizable: true,
            borderless_chrome: true,
            dark_mode: true,
        };
        let win_c = Win32Window::create_hidden(&cfg, Dispatcher::new()).expect("win c");
        let mut dcomp =
            crate::platform::windows::dcomp::Win32DCompPresenter::new(win_c.hwnd()).unwrap();
        let mut d_sc = DescriptorTable::new(&ctx.device).unwrap();
        assert!(
            DCompSwapChainPresenter::new_with(
                &ctx,
                &tracker,
                &mut d_sc,
                dcomp,
                (120, 80),
                (128, 128),
                &mut |_| Err(surface_err("create_sc fail")),
                &mut |_, _| unreachable!(),
            )
            .is_err()
        );
        dcomp = crate::platform::windows::dcomp::Win32DCompPresenter::new(win_c.hwnd()).unwrap();
        for _ in 0..RTV_CAPACITY {
            d_sc.alloc_rtv().unwrap();
        }
        let make_sc = |dc: &crate::platform::windows::dcomp::Win32DCompPresenter| {
            let sc_desc = windows::Win32::Graphics::Dxgi::DXGI_SWAP_CHAIN_DESC1 {
                Width: 128,
                Height: 128,
                Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R8G8B8A8_UNORM,
                Stereo: false.into(),
                SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: windows::Win32::Graphics::Dxgi::DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: SWAPCHAIN_BUFFER_COUNT as u32,
                Scaling: windows::Win32::Graphics::Dxgi::DXGI_SCALING_STRETCH,
                SwapEffect: windows::Win32::Graphics::Dxgi::DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: windows::Win32::Graphics::Dxgi::Common::DXGI_ALPHA_MODE_IGNORE,
                Flags: windows::Win32::Graphics::Dxgi::DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT.0 as u32,
            };
            let sc1 = unsafe {
                ctx.factory
                    .CreateSwapChainForComposition(&ctx.queue, &sc_desc, None)
            }
            .map_err(surface_err)?;
            let sc3: windows::Win32::Graphics::Dxgi::IDXGISwapChain3 =
                windows::core::Interface::cast(&sc1).map_err(surface_err)?;
            let unk: windows::core::IUnknown =
                windows::core::Interface::cast(&sc3).map_err(surface_err)?;
            dc.set_content(&unk)?;
            Ok(sc3)
        };
        assert!(
            DCompSwapChainPresenter::new_with(
                &ctx,
                &tracker,
                &mut d_sc,
                dcomp,
                (120, 80),
                (128, 128),
                &mut |dc| make_sc(dc),
                &mut |_, _| unreachable!(),
            )
            .is_err()
        );
        let mut d_sc2 = DescriptorTable::new(&ctx.device).unwrap();
        let dcomp2 =
            crate::platform::windows::dcomp::Win32DCompPresenter::new(win_c.hwnd()).unwrap();
        assert!(
            DCompSwapChainPresenter::new_with(
                &ctx,
                &tracker,
                &mut d_sc2,
                dcomp2,
                (120, 80),
                (128, 128),
                &mut |dc| make_sc(dc),
                &mut |_, _| Err(surface_err("get_buf fail")),
            )
            .is_err()
        );
        let dcomp3 =
            crate::platform::windows::dcomp::Win32DCompPresenter::new(win_c.hwnd()).unwrap();
        let mut pres = DCompSwapChainPresenter::new_with(
            &ctx,
            &tracker,
            &mut d_sc2,
            dcomp3,
            (120, 80),
            (128, 128),
            &mut |dc| make_sc(dc),
            &mut |sc, i| unsafe { sc.GetBuffer(i) }.map_err(surface_err),
        )
        .unwrap();
        assert!(
            pres.resize_buffers_in_place_with(
                &ctx.device,
                &d_sc2,
                (256, 256),
                &mut |_, _| Err(surface_err("do_resize fail")),
                &mut |_, _| unreachable!(),
            )
            .is_err()
        );
        assert!(
            pres.resize_buffers_in_place_with(
                &ctx.device,
                &d_sc2,
                (1024, 1024),
                &mut |sc, (w, h)| unsafe {
                    sc.ResizeBuffers(
                        SWAPCHAIN_BUFFER_COUNT as u32,
                        w,
                        h,
                        windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R8G8B8A8_UNORM,
                        windows::Win32::Graphics::Dxgi::DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT,
                    )
                }
                .map_err(surface_err),
                &mut |_, _| Err(surface_err("resize get_buf fail")),
            )
            .is_err()
        );
        assert!(
            pres.resize_with(2048, 2048, &mut |_, _| Err(surface_err("resize_with fail")))
                .is_err()
        );
        let _ = pres
            .resize_with(64, 64, &mut |_, _| unreachable!())
            .unwrap();
        assert!(
            pres.trim_capacity_with(&mut |_, _| Err(surface_err("trim_with fail")))
                .is_err()
        );
        drop(pres);
        drop(win_c);
    }

    let mut hr = D3d12Renderer::new_headless(64, 64, BackendMode::Software).unwrap();
    let backend_dyn: &dyn RendererBackend = &hr;
    let _ = backend_dyn.last_gpu_time_us();

    let dummy_tex = create_committed_texture2d(
        &ctx.device,
        hr.tracker_ref(),
        4,
        4,
        DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
        D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_STATE_RENDER_TARGET,
        None,
    )
    .unwrap();
    assert!(
        hr.readback_texture_region_with(
            &dummy_tex.resource,
            4,
            4,
            &mut |_, _, _| Err(surface_err("rb fail")),
            &mut |_, _, _| unreachable!(),
            &mut |_, _| unreachable!(),
            &mut |_| unreachable!(),
        )
        .is_err()
    );
    assert!(
        hr.readback_texture_region_with(
            &dummy_tex.resource,
            4,
            4,
            &mut |d, t, b| {
                create_committed_buffer(
                    d,
                    t,
                    b,
                    windows::Win32::Graphics::Direct3D12::D3D12_HEAP_TYPE_READBACK,
                    windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_STATE_COPY_DEST,
                )
            },
            &mut |_, _, _| Err(surface_err("rb begin fail")),
            &mut |_, _| unreachable!(),
            &mut |_| unreachable!(),
        )
        .is_err()
    );
    assert!(
        hr.readback_texture_region_with(
            &dummy_tex.resource,
            4,
            4,
            &mut |d, t, b| {
                create_committed_buffer(
                    d,
                    t,
                    b,
                    windows::Win32::Graphics::Direct3D12::D3D12_HEAP_TYPE_READBACK,
                    windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_STATE_COPY_DEST,
                )
            },
            &mut |r, d, f| r.begin_frame(d, f),
            &mut |_, _| Err(surface_err("rb submit fail")),
            &mut |_| unreachable!(),
        )
        .is_err()
    );
    unsafe {
        let _ = hr.ring_mut().cmd_list.Close();
    }
    assert!(
        hr.readback_texture_region_with(
            &dummy_tex.resource,
            4,
            4,
            &mut |d, t, b| {
                create_committed_buffer(
                    d,
                    t,
                    b,
                    windows::Win32::Graphics::Direct3D12::D3D12_HEAP_TYPE_READBACK,
                    windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_STATE_COPY_DEST,
                )
            },
            &mut |r, d, f| r.begin_frame(d, f),
            &mut |r, q| r.end_and_submit(q),
            &mut |_| Err(surface_err("rb map fail")),
        )
        .is_err()
    );

    let mut atlas = GlyphAtlas::new(64, 4);
    let mot = MotionTable::default();
    let dl_empty = DisplayList::default();
    hr.render_frame(&dl_empty, &mot, &mut atlas).unwrap();
    hr.touch_cached_image((ResourceId(999_999), 1, 1));

    let mut dl_bd = DisplayList::default();
    dl_bd.reset([64, 64], Color::hex(0x18181C));
    dl_bd.emit_backdrop_blur(BackdropBlurItem {
        rect: [0.0, 0.0, 64.0, 64.0],
        radii: [0.0; 4],
        blur_px: 8.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    });
    hr.resize_surface(64, 64).unwrap();
    hr.render_frame(&dl_bd, &mot, &mut atlas).unwrap();
    hr.render_frame(&dl_bd, &mot, &mut atlas).unwrap();
    hr.set_frame_damage(RenderDamage::Partial([9999, 9999, 10, 10]));
    hr.render_frame(&dl_bd, &mot, &mut atlas).unwrap();
    hr.render_frame(&dl_bd, &mot, &mut atlas).unwrap();
    hr.set_frame_damage(RenderDamage::Partial([8, 8, 16, 16]));
    hr.render_frame(&dl_bd, &mot, &mut atlas).unwrap();
    dl_bd.reset([700, 700], Color::hex(0x18181C));
    dl_bd.emit_backdrop_blur(BackdropBlurItem {
        rect: [0.0, 0.0, 700.0, 700.0],
        radii: [0.0; 4],
        blur_px: 8.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    });
    hr.render_frame(&dl_bd, &mot, &mut atlas).unwrap();

    let mut dl_bad_img = DisplayList::default();
    dl_bad_img.reset([64, 64], Color::hex(0x18181C));
    dl_bad_img.images.push((
        ResourceId(777),
        Arc::new(DecodedImage {
            width: 2,
            height: 2,
            pixels: Bytes::from_static(&[1, 2, 3, 4]),
        }),
    ));
    dl_bad_img.emit_tex_quad(
        TexQuad {
            rect: [0.0, 0.0, 4.0, 4.0],
            uv: [0.0, 0.0, 1.0, 1.0],
            color: Color::WHITE.to_premul_linear(),
            radii: [0.0; 4],
            meta: [0, 0, 2, 0],
        },
        TexSource::Image(0),
    );
    hr.render_frame(&dl_bad_img, &mot, &mut atlas).unwrap();

    let mut hr_fault = D3d12Renderer::new_headless(64, 64, BackendMode::Auto).unwrap();
    hr_fault.ring_mut().set_test_faults(true, false);
    assert!(hr_fault.render_frame(&dl_empty, &mot, &mut atlas).is_err());
    hr_fault.ring_mut().set_test_faults(false, false);

    hr_fault.tracker_ref().set_fail_on_op(1);
    assert!(hr_fault.render_frame(&dl_empty, &mot, &mut atlas).is_err());
    unsafe {
        let _ = hr_fault.ring_mut().cmd_list.Close();
    }
    hr_fault.tracker_ref().set_fail_on_op(0);
    hr_fault.render_frame(&dl_empty, &mot, &mut atlas).unwrap();

    hr_fault.ring_mut().set_test_faults(false, true);
    assert!(hr_fault.render_frame(&dl_empty, &mot, &mut atlas).is_err());
    hr_fault.ring_mut().set_test_faults(false, false);

    let mut atlas2 = GlyphAtlas::new(64, 4);
    let _ = atlas2.alloc_upload_for_test(AtlasKind::Mask, 4, 4).unwrap();
    hr_fault.tracker_ref().set_fail_on_op(1);
    assert!(hr_fault.render_frame(&dl_empty, &mot, &mut atlas2).is_err());
    unsafe {
        let _ = hr_fault.ring_mut().cmd_list.Close();
    }
    hr_fault.tracker_ref().set_fail_on_op(2);
    assert!(hr_fault.render_frame(&dl_empty, &mot, &mut atlas2).is_err());
    unsafe {
        let _ = hr_fault.ring_mut().cmd_list.Close();
    }
    hr_fault.tracker_ref().set_fail_on_op(0);
    hr_fault.render_frame(&dl_empty, &mot, &mut atlas2).unwrap();
    let _ = atlas2.alloc_upload_for_test(AtlasKind::Mask, 4, 4).unwrap();
    hr_fault.tracker_ref().set_fail_on_op(1);
    assert!(hr_fault.render_frame(&dl_empty, &mot, &mut atlas2).is_err());
    unsafe {
        let _ = hr_fault.ring_mut().cmd_list.Close();
    }
    hr_fault.tracker_ref().set_fail_on_op(0);
    hr_fault.render_frame(&dl_empty, &mot, &mut atlas2).unwrap();

    hr_fault.tracker_ref().set_fail_on_op(1);
    assert!(hr_fault.render_frame(&dl_empty, &mot, &mut atlas2).is_err());
    hr_fault.tracker_ref().set_fail_on_op(0);

    let mut dl_full = DisplayList::default();
    dl_full.reset([64, 64], Color::hex(0x18181C));
    dl_full.ambient_backdrop = Some(GpuAmbientBackdrop::default());
    let mut big_tess = TessellatedChart::default();
    big_tess.vertices.resize(
        3,
        GpuChartVertex {
            pos: [0.0, 0.0],
            color: [1.0; 4],
            aa_coord: 0.0,
            aa_feather: 1.0,
        },
    );
    big_tess.indices.extend_from_slice(&[0, 1, 2]);
    dl_full.emit_chart(ChartDrawItem {
        tess: Arc::new(big_tess),
        clip_id: 0,
        motion_id: 0,
    });
    dl_full.images.push((
        ResourceId(888),
        Arc::new(DecodedImage {
            width: 2,
            height: 2,
            pixels: Bytes::from_static(&[255; 16]),
        }),
    ));
    dl_full.emit_tex_quad(
        TexQuad {
            rect: [0.0, 0.0, 4.0, 4.0],
            uv: [0.0, 0.0, 1.0, 1.0],
            color: Color::WHITE.to_premul_linear(),
            radii: [0.0; 4],
            meta: [0, 0, 2, 0],
        },
        TexSource::Image(0),
    );
    dl_full.push_layer([0.0, 0.0, 64.0, 64.0], 0.5, 0);
    dl_full.emit_backdrop_blur(BackdropBlurItem {
        rect: [0.0, 0.0, 32.0, 32.0],
        radii: [0.0; 4],
        blur_px: 4.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    });
    dl_full.pop_layer();

    for op in 1..=22u64 {
        let mut h_step = D3d12Renderer::new_headless(64, 64, BackendMode::Auto).unwrap();
        let mut a_step = GlyphAtlas::new(64, 4);
        let _ = a_step.alloc_upload_for_test(AtlasKind::Mask, 4, 4).unwrap();
        let _ = h_step.render_frame(&dl_empty, &mot, &mut a_step).unwrap();
        let _ = dl_full.generation;
        let mut dl_run = dl_full.clone();
        dl_run.generation = 100 + op;
        h_step.tracker_ref().set_fail_on_op(op);
        let _ = h_step.render_frame(&dl_run, &mot, &mut a_step);
        h_step.tracker_ref().set_fail_on_op(0);
    }

    let mut h_off = D3d12Renderer::new_headless(64, 64, BackendMode::Auto).unwrap();
    let mut dl_big_vp = DisplayList::default();
    dl_big_vp.reset([300, 300], Color::hex(0x18181C));
    h_off.tracker_ref().set_fail_on_op(1);
    assert!(h_off.render_frame(&dl_big_vp, &mot, &mut atlas).is_err());
    h_off.tracker_ref().set_fail_on_op(0);

    {
        let mut h_rtv2 = D3d12Renderer::new_headless(64, 64, BackendMode::Auto).unwrap();
        while h_rtv2.descriptors_mut().alloc_rtv().is_ok() {}
        assert!(h_rtv2.render_frame(&dl_full, &mot, &mut atlas).is_err());
    }
    {
        let mut h_rtv3 = D3d12Renderer::new_headless(64, 64, BackendMode::Auto).unwrap();
        while h_rtv3.descriptors_mut().alloc_rtv().is_ok() {}
        let mut dl_layer_only = DisplayList::default();
        dl_layer_only.reset([64, 64], Color::hex(0x18181C));
        dl_layer_only.push_layer([0.0, 0.0, 64.0, 64.0], 0.5, 0);
        dl_layer_only.pop_layer();
        assert!(
            h_rtv3
                .render_frame(&dl_layer_only, &mot, &mut atlas)
                .is_err()
        );
    }
    {
        let mut h_srv1 = D3d12Renderer::new_headless(64, 64, BackendMode::Auto).unwrap();
        let mut a_srv = GlyphAtlas::new(64, 4);
        let _ = a_srv.alloc_upload_for_test(AtlasKind::Mask, 4, 4).unwrap();
        while h_srv1.descriptors_mut().alloc_persistent_srv(0).is_ok() {}
        assert!(h_srv1.render_frame(&dl_empty, &mot, &mut a_srv).is_err());
    }
    {
        let mut h_srv2 = D3d12Renderer::new_headless(64, 64, BackendMode::Auto).unwrap();
        while h_srv2.descriptors_mut().alloc_persistent_srv(0).is_ok() {}
        assert!(h_srv2.render_frame(&dl_full, &mot, &mut atlas).is_err());
    }
    {
        let mut h_srv3 = D3d12Renderer::new_headless(64, 64, BackendMode::Auto).unwrap();
        let _ = h_srv3.render_frame(&dl_empty, &mot, &mut atlas).unwrap();
        while h_srv3.descriptors_mut().alloc_persistent_srv(0).is_ok() {}
        assert!(h_srv3.render_frame(&dl_bd, &mot, &mut atlas).is_err());
    }
    {
        let mut h_srv4 = D3d12Renderer::new_headless(64, 64, BackendMode::Auto).unwrap();
        while h_srv4.descriptors_mut().alloc_persistent_srv(0).is_ok() {}
        let mut dl_layer_only = DisplayList::default();
        dl_layer_only.reset([64, 64], Color::hex(0x18181C));
        dl_layer_only.push_layer([0.0, 0.0, 64.0, 64.0], 0.5, 0);
        dl_layer_only.pop_layer();
        assert!(
            h_srv4
                .render_frame(&dl_layer_only, &mot, &mut atlas)
                .is_err()
        );
    }
    {
        let mut h_tsrv = D3d12Renderer::new_headless(64, 64, BackendMode::Auto).unwrap();
        h_tsrv.descriptors_mut().set_lock_transient(true);
        for s in 0..2 {
            while h_tsrv.descriptors_mut().alloc_transient_srv(s).is_ok() {}
        }
        assert!(h_tsrv.render_frame(&dl_full, &mot, &mut atlas).is_err());
    }
    {
        let mut h_tsrv2 = D3d12Renderer::new_headless(64, 64, BackendMode::Auto).unwrap();
        h_tsrv2.descriptors_mut().set_lock_transient(true);
        for s in 0..2 {
            for _ in 0..(TRANSIENT_SRV_PER_FRAME - 2) {
                h_tsrv2.descriptors_mut().alloc_transient_srv(s).unwrap();
            }
        }
        assert!(h_tsrv2.render_frame(&dl_full, &mot, &mut atlas).is_err());
    }

    let mut mot_id = MotionTable::new();
    let mut app_id = App::new();
    let wid_id = app_id.create_window(
        "id-mot",
        LogicalSize::new(px(64.0), px(64.0)),
        ScaleFactor::ONE,
    );
    let root_id = app_id.window(wid_id).unwrap().root();
    let (id_slot, _) =
        mot_id.bind_node_with_parent(root_id, 0, Vec2::ZERO, 1.0, NodeMotionSnapshot::IDENTITY);
    let bd_id = BackdropBlurItem {
        rect: [4.0, 4.0, 12.0, 12.0],
        radii: [0.0; 4],
        blur_px: 4.0,
        clip_id: 0,
        motion_id: id_slot,
        pad: 0,
    };
    assert_eq!(backdrop_world_rect(&bd_id, &mot_id), bd_id.rect);
}
