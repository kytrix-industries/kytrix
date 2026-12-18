use std::{
    cell::Cell,
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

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
                D3D_SHADER_MODEL_6_5, D3D_SHADER_MODEL_6_6, D3D12_COMMAND_LIST_TYPE_DIRECT,
                D3D12_FENCE_FLAG_NONE, D3D12_HEAP_TYPE_DEFAULT, D3D12_HEAP_TYPE_READBACK,
                D3D12_QUERY_HEAP_DESC, D3D12_QUERY_HEAP_TYPE_TIMESTAMP,
                D3D12_RESOURCE_BINDING_TIER_2, D3D12_RESOURCE_BINDING_TIER_3,
                D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, D3D12_RESOURCE_FLAG_NONE,
                D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST,
                D3D12_RESOURCE_STATE_PRESENT, D3D12_RESOURCE_STATE_RENDER_TARGET,
                D3D12SerializeVersionedRootSignature, ID3D12CommandAllocator, ID3D12Device,
                ID3D12Device1, ID3D12PipelineState, ID3D12QueryHeap, ID3D12Resource,
            },
            Dxgi::{
                Common::{
                    DXGI_ALPHA_MODE_IGNORE, DXGI_FORMAT_R8G8B8A8_UNORM,
                    DXGI_FORMAT_R8G8B8A8_UNORM_SRGB, DXGI_SAMPLE_DESC,
                },
                DXGI_ADAPTER_DESC1, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_ERROR_DEVICE_REMOVED,
                DXGI_ERROR_DEVICE_RESET, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE,
                DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1,
                DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT,
                DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIAdapter1,
                IDXGISwapChain3,
            },
        },
        System::Threading::{CreateEventW, CreateSemaphoreW, SetEvent},
    },
    core::{HRESULT, IUnknown, Interface},
};

use crate::{
    animation::{
        Easing, MotionTable, NodeMotionSnapshot, PropertyKind, RepeatMode, TransitionCurve,
    },
    app::App,
    chart::{GpuChartGlow, GpuChartVertex, TessellatedChart},
    color::Color,
    error::RenderError,
    headless::{
        GpuTelemetry, HeadlessApp, HeadlessBackend, HostIsolationGuard, RenderStats, RgbaImage,
    },
    math::{Affine2D, LogicalSize, ScaleFactor, Vec2, px},
    platform::windows::{dcomp::Win32DCompPresenter, window::Win32Window},
    render::{
        capacity::{BackendMode, surface_err},
        d3d12::{
            bootstrap::{
                PrewarmedRendererParts, join_bootstrap_if_running, prewarm_with,
                take_prewarmed_parts,
            },
            device::{
                SharedD3d12Context, acquire_context_slot, acquire_shared_context,
                acquire_shared_context_direct, check_sm66_and_tier3, create_context_with,
                create_context_with_full_ops, create_context_with_ops, d3d_init_err,
                enum_adapter_with_flag, enum_adapter_with_flag_ops, evict_shared_context,
                find_first_hardware_adapter, open_d3d12_device_with, open_system_device_with,
            },
            memory::{
                DefaultBuffer, DescriptorTable, FrameRing, FrameUploadArena, GpuMemoryTracker,
                PERSISTENT_SRV_CAPACITY, RTV_CAPACITY, SceneGpuBuffers, TRANSIENT_SRV_PER_FRAME,
                TrackedResource, alloc_mapped_upload, begin_frame_reset_with,
                checked_rgba8_upload_layout, create_committed_buffer, create_committed_texture2d,
                create_direct_cmd_list_with, create_query_heap_with, create_query_readback_with,
                fallback_rgba8_format, map_write_only_with, require_com, submit_cmd_list_with,
                transition_resource,
            },
            pipeline::{
                P_AMBIENT, P_CHART, PSO_COUNT, PsoBank, PsoSlotCell, compile_indices_parallel_with,
                compute_pso_cache_digest, create_all_pipelines_with, create_pso_bank_with_cache,
                create_pso_bank_with_ops, create_universal_root_signature,
                create_universal_root_signature_with, decode_pso_cache_file,
                default_pso_cache_path, device_supports_pipeline_library, encode_pso_cache_file,
                pipeline_err, pso_cache_path_from_base, serialize_psos_to_library,
                serialize_psos_to_library_with, serialize_root_sig_with,
                try_load_psos_from_library, try_load_psos_from_library_with,
                write_pso_cache_atomic, write_pso_cache_atomic_with,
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
                compute_present_sync_interval, create_dcomp_swapchain_with, drain_waitable_tokens,
                finish_dcomp_present_and_clear_first, finish_dcomp_present_hr, finish_present_hr,
                handle_present_status,
            },
        },
        types::{RenderDamage, RendererBackend},
    },
    resources::{DecodedImage, ResourceId},
    runtime::types::{Dispatcher, WindowConfig},
    scene::{
        BackdropBlurItem, ChartDrawItem, DisplayList, EffectQuad, GpuAmbientBackdrop,
        GpuBrandLoader, GpuClipEntry, RenderBatch, TexQuad, TexSource,
    },
    style::{LayoutStyle, VisualStyle},
    text::atlas::{AtlasKind, GlyphAtlas},
    theme::{Theme, blend_over},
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

struct MockPresenter {
    tex: TrackedResource,
    rtv_slot: u32,
    active: (u32, u32),
    cap: (u32, u32),
    acquire_actions: VecDeque<u8>,
    present_results: VecDeque<Result<bool, RenderError>>,
    dirty_seen: Arc<Mutex<Vec<Option<[u32; 4]>>>>,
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
        (width, height) != self.cap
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

fn make_mock_presenter(
    ctx: &Arc<SharedD3d12Context>,
    tracker: &Arc<GpuMemoryTracker>,
    desc: &mut DescriptorTable,
    dim: u32,
    acquire_actions: VecDeque<u8>,
    present_results: VecDeque<Result<bool, RenderError>>,
    dirty_seen: Arc<Mutex<Vec<Option<[u32; 4]>>>>,
    supports_dirty: bool,
    fail_resize: bool,
    fail_trim: bool,
) -> Result<Box<dyn D3d12Presenter>, RenderError> {
    let tex = create_committed_texture2d(
        &ctx.device,
        tracker,
        dim,
        dim,
        DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
        D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        D3D12_RESOURCE_STATE_PRESENT,
        None,
    )
    .expect("mock tex");
    let rtv_slot = desc.alloc_rtv().expect("mock rtv");
    desc.write_rtv(
        &ctx.device,
        rtv_slot,
        &tex.resource,
        DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
    );
    Ok(Box::new(MockPresenter {
        tex,
        rtv_slot,
        active: (dim, dim),
        cap: (dim, dim),
        acquire_actions,
        present_results,
        dirty_seen,
        modal_seen: Vec::new(),
        trimmed: false,
        supports_dirty,
        fail_resize,
        fail_trim,
    }))
}

#[test]
fn d3d12_device_adapter_selection_and_shared_context_eviction() {
    let _isolation = HostIsolationGuard::enter();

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

    let mut enum_fn = |idx| match idx {
        0 => Ok((0u32, true)),
        1 => Ok((1u32, false)),
        2 => Ok((2u32, false)),
        _ => Err(()),
    };
    let found = find_first_hardware_adapter(&mut enum_fn, &mut |&id| (id == 2).then_some(id * 10));
    assert_eq!(found, Some(20));
    assert_eq!(
        find_first_hardware_adapter(&mut enum_fn, &mut |_| None::<u32>),
        None
    );

    let ctx_ok = acquire_shared_context(BackendMode::Software).expect("warp ctx");
    assert!(enum_adapter_with_flag(&ctx_ok.factory, 999).is_err());
    for fail_at in 0..2u8 {
        assert!(
            enum_adapter_with_flag_ops(
                &mut || {
                    if fail_at == 0 {
                        Err(windows::core::Error::from_hresult(E_FAIL))
                    } else {
                        unsafe { ctx_ok.factory.EnumWarpAdapter() }
                    }
                },
                &mut |_| Err(windows::core::Error::from_hresult(E_FAIL)),
            )
            .is_err()
        );
    }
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
    let mut mk_no_adapter = || Err(RenderError::NoAdapter);
    assert!(acquire_context_slot(&mut cache_slot, &mut |_| true, &mut mk_no_adapter).is_err());
    assert!(
        acquire_context_slot(&mut cache_slot, &mut |_| true, &mut || {
            Ok(Arc::clone(&ctx_ok))
        })
        .is_ok()
    );
    assert!(acquire_context_slot(&mut cache_slot, &mut |_| true, &mut mk_no_adapter).is_ok());
    assert!(
        acquire_context_slot(&mut cache_slot, &mut |_| false, &mut || {
            Ok(Arc::clone(&ctx_ok))
        })
        .is_ok()
    );
    evict_shared_context(&ctx_ok);
    let ctx_rebuilt = acquire_shared_context(BackendMode::Software).expect("warp ctx rebuilt");
    assert!(!Arc::ptr_eq(&ctx_ok, &ctx_rebuilt));

    assert!(
        create_context_with(BackendMode::Hardware, &mut |_, _| Err(
            RenderError::NoAdapter
        ))
        .is_err()
    );
    for fail_at in 0..2u8 {
        assert!(
            create_context_with_ops(
                BackendMode::Software,
                &mut || {
                    if fail_at == 0 {
                        Err(RenderError::DeviceInit("factory fail".into()))
                    } else {
                        Ok(ctx_rebuilt.factory.clone())
                    }
                },
                &mut |_, _| Ok((ctx_rebuilt.device.clone(), ctx_rebuilt.adapter_key)),
                &mut |_, _| Err(RenderError::DeviceInit("queue fail".into())),
            )
            .is_err()
        );
    }
    for fail_at in 0..2u8 {
        assert!(
            create_universal_root_signature_with(
                &mut |desc| {
                    if fail_at == 0 {
                        Err(RenderError::DeviceInit("ser fail".into()))
                    } else {
                        let mut blob: Option<ID3DBlob> = None;
                        unsafe { D3D12SerializeVersionedRootSignature(desc, &mut blob, None) }
                            .unwrap();
                        Ok(blob.unwrap())
                    }
                },
                &mut |_| Err(RenderError::DeviceInit("create rs fail".into())),
            )
            .is_err()
        );
    }
    let rs = create_universal_root_signature(&ctx_rebuilt.device).expect("root sig");
    assert!(
        create_all_pipelines_with(&rs, &mut |_| Err(RenderError::DeviceInit(
            "pso fail".into()
        )))
        .is_err()
    );
}

#[test]
fn d3d12_present_status_waitable_tokens_and_dirty_rect_validation() {
    let _isolation = HostIsolationGuard::enter();

    assert_eq!(compute_present_sync_interval(true, 1), 0);
    assert_eq!(compute_present_sync_interval(true, 2), 0);
    assert_eq!(compute_present_sync_interval(false, 1), 1);
    assert_eq!(compute_present_sync_interval(false, 2), 0);

    assert!(matches!(
        classify_present_hr(S_OK),
        PresentStatus::Presented
    ));
    assert!(matches!(
        classify_present_hr(S_FALSE),
        PresentStatus::Presented
    ));
    assert!(matches!(
        classify_present_hr(DXGI_STATUS_OCCLUDED),
        PresentStatus::Occluded
    ));
    assert!(matches!(
        classify_present_hr(DXGI_ERROR_DEVICE_REMOVED),
        PresentStatus::DeviceLost
    ));
    assert!(matches!(
        classify_present_hr(DXGI_ERROR_DEVICE_RESET),
        PresentStatus::DeviceLost
    ));
    assert!(matches!(
        classify_present_hr(E_FAIL),
        PresentStatus::Error(hr) if hr == E_FAIL
    ));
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

    let committed = Cell::new(0u32);
    let mut pending = true;
    let mut bump_commit = || committed.set(committed.get() + 1);
    assert!(finish_dcomp_present_hr(&mut wn, &mut pending, S_OK, &mut bump_commit).unwrap());
    assert!(wn && committed.get() == 1 && !pending);
    pending = true;
    assert!(
        !finish_dcomp_present_hr(
            &mut wn,
            &mut pending,
            DXGI_STATUS_OCCLUDED,
            &mut bump_commit
        )
        .unwrap()
    );
    assert!(!wn && committed.get() == 1 && pending);
    assert!(
        finish_dcomp_present_hr(
            &mut wn,
            &mut pending,
            DXGI_ERROR_DEVICE_REMOVED,
            &mut bump_commit
        )
        .is_err()
    );
    assert_eq!(committed.get(), 1);

    let mut wait_needed = false;
    let mut commit_pending = true;
    let mut first_present = true;
    let committed_first = Cell::new(0u32);
    let mut on_commit = || committed_first.set(committed_first.get() + 1);
    assert!(
        finish_dcomp_present_and_clear_first(
            &mut wait_needed,
            &mut commit_pending,
            &mut first_present,
            S_OK,
            &mut on_commit,
        )
        .expect("ok present")
    );
    assert!(!first_present && committed_first.get() == 1);
    first_present = true;
    assert!(
        !finish_dcomp_present_and_clear_first(
            &mut wait_needed,
            &mut commit_pending,
            &mut first_present,
            DXGI_STATUS_OCCLUDED,
            &mut on_commit,
        )
        .expect("occluded")
    );
    assert!(first_present);
    assert!(
        finish_dcomp_present_and_clear_first(
            &mut wait_needed,
            &mut commit_pending,
            &mut first_present,
            DXGI_ERROR_DEVICE_REMOVED,
            &mut on_commit,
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
        checked_dirty_rect(Some([0, 0, 10, 10]), (100, u32::MAX)),
        None
    );
    assert_eq!(
        checked_dirty_rect(Some([0, u32::MAX, 10, 10]), (100, 100)),
        None
    );
    assert_eq!(
        checked_dirty_rect(Some([0, 10, u32::MAX, 10]), (100, 100)),
        None
    );
    assert_eq!(
        checked_dirty_rect(Some([0, 10, 10, u32::MAX]), (100, 100)),
        None
    );
    assert_eq!(
        checked_dirty_rect(Some([0, 10, 10, i32::MAX as u32]), (100, 100)),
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
    assert_eq!(
        checked_dirty_rect(Some([0, 10, 10, (i32::MAX as u32) - 10]), (100, 100)),
        Some(RECT {
            left: 0,
            top: 10,
            right: 10,
            bottom: 100,
        })
    );

    let ctx_sw = acquire_shared_context(BackendMode::Software).expect("warp ctx");
    let mut desc_ok = DescriptorTable::new(&ctx_sw.device).expect("desc");
    let tracker_sw = Arc::new(GpuMemoryTracker::default());
    let slots = [0u32; SWAPCHAIN_BUFFER_COUNT];
    assert!(
        acquire_back_buffers_with(&ctx_sw.device, &tracker_sw, &desc_ok, &slots, &mut |_| Err(
            RenderError::Surface("get buffer fail".into())
        ),)
        .is_err()
    );
    let sf_tex = create_committed_texture2d(
        &ctx_sw.device,
        &tracker_sw,
        4,
        4,
        DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
        D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        D3D12_RESOURCE_STATE_PRESENT,
        None,
    )
    .expect("sf tex");
    let sf_slot = desc_ok.alloc_rtv().expect("sf rtv");
    let mut mk_sf = || SwapFrame {
        resource: sf_tex.resource.clone(),
        rtv: desc_ok.rtv_cpu(sf_slot),
        back_buffer_index: 0,
        cap: (4, 4),
    };
    assert_eq!(
        std::mem::discriminant(&acquire_from_wait_result(false, &mut mk_sf)),
        std::mem::discriminant(&PresentAcquire::Skip)
    );
    assert_ne!(
        std::mem::discriminant(&acquire_from_wait_result(true, &mut mk_sf)),
        std::mem::discriminant(&PresentAcquire::Skip)
    );
}

#[test]
fn d3d12_mock_presenter_skip_discard_and_backdrop_partial_scissor() {
    let _isolation = HostIsolationGuard::enter();

    let mut r = D3d12Renderer::new_with_presenter(BackendMode::Auto, &mut |ctx, tracker, desc| {
        make_mock_presenter(
            ctx,
            tracker,
            desc,
            64,
            VecDeque::from([1, 0, 0, 0, 0, 2]),
            VecDeque::from([
                Ok(false),
                Ok(true),
                Err(RenderError::Surface("mock present fail".into())),
            ]),
            Arc::new(Mutex::new(Vec::new())),
            true,
            false,
            false,
        )
    })
    .expect("mock presenter renderer");
    let _ = (
        r.surface_capacity_dimensions(),
        r.swapchain_recreate_count(),
        r.resize_buffers_count(),
        r.dirty_present_count(),
        r.current_max_latency(),
    );

    let mut mk_none = |_: &Arc<SharedD3d12Context>,
                       _: &Arc<GpuMemoryTracker>,
                       _: &mut DescriptorTable| { Ok((None, None)) };
    assert!(D3d12Renderer::build_with_context(Err(RenderError::NoAdapter), &mut mk_none).is_err());
    assert!(
        D3d12Renderer::new_with_presenter(BackendMode::Auto, &mut |_, _, _| {
            Err(RenderError::Surface("mock init fail".into()))
        })
        .is_err()
    );
    let ctx_sw = acquire_shared_context(BackendMode::Software).expect("sw ctx");
    let mut missing_off =
        D3d12Renderer::build_with_context(Ok(ctx_sw), &mut mk_none).expect("missing offscreen");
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
            make_mock_presenter(
                ctx,
                tracker,
                desc,
                64,
                VecDeque::new(),
                VecDeque::new(),
                Arc::new(Mutex::new(Vec::new())),
                false,
                true,
                true,
            )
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
            make_mock_presenter(
                ctx,
                tracker,
                desc,
                64,
                VecDeque::from([0, 1, 0]),
                VecDeque::from([Ok(true), Ok(true)]),
                Arc::new(Mutex::new(Vec::new())),
                true,
                false,
                false,
            )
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

    let dirty_log = Arc::new(Mutex::new(Vec::new()));
    let dirty_log_ref = Arc::clone(&dirty_log);
    let mut r_bd_partial =
        D3d12Renderer::new_with_presenter(BackendMode::Auto, &mut |ctx, tracker, desc| {
            make_mock_presenter(
                ctx,
                tracker,
                desc,
                128,
                VecDeque::from([0, 1, 0, 1, 0]),
                VecDeque::from([Ok(true), Ok(true), Ok(true)]),
                Arc::clone(&dirty_log_ref),
                true,
                false,
                false,
            )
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
}

#[test]
fn d3d12_dcomp_presenter_lifecycle_resize_and_trim() {
    let _isolation = HostIsolationGuard::enter();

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

    let mut atlas = GlyphAtlas::default();
    let mot = MotionTable::default();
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
}

#[test]
fn d3d12_upload_arena_descriptor_table_and_frame_ring_seams() {
    let _isolation = HostIsolationGuard::enter();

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
    assert!(checked_rgba8_upload_layout(u32::MAX, 4, 0).is_err());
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

    for fail_at in 0..2u8 {
        assert!(
            DescriptorTable::new_with(
                &ctx.device,
                &mut |d| {
                    if fail_at == 0 {
                        Err(RenderError::Surface("srv heap fail".into()))
                    } else {
                        unsafe { ctx.device.CreateDescriptorHeap(d) }.map_err(surface_err)
                    }
                },
                &mut |_| Err(RenderError::Surface("rtv heap fail".into())),
            )
            .is_err()
        );
    }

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

    for fail_at in 0..6u8 {
        assert!(
            FrameRing::new_with(
                &ctx.device,
                &tracker,
                &mut || {
                    if fail_at == 0 {
                        Err(RenderError::Surface("alloc fail".into()))
                    } else {
                        unsafe {
                            ctx.device
                                .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
                        }
                        .map_err(surface_err)
                    }
                },
                &mut |a| {
                    if fail_at == 1 {
                        Err(RenderError::Surface("cmd fail".into()))
                    } else {
                        unsafe {
                            ctx.device
                                .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, a, None)
                        }
                        .map_err(surface_err)
                    }
                },
                &mut || {
                    if fail_at == 2 {
                        Err(RenderError::Surface("fence fail".into()))
                    } else {
                        unsafe { ctx.device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }
                            .map_err(surface_err)
                    }
                },
                &mut || {
                    if fail_at == 3 {
                        Err(RenderError::Surface("event fail".into()))
                    } else {
                        unsafe { CreateEventW(None, false, false, None) }.map_err(surface_err)
                    }
                },
                &mut || {
                    if fail_at == 4 {
                        Err(RenderError::Surface("qh fail".into()))
                    } else {
                        let qd = D3D12_QUERY_HEAP_DESC {
                            Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP,
                            Count: 4,
                            NodeMask: 0,
                        };
                        let mut qh: Option<ID3D12QueryHeap> = None;
                        unsafe { ctx.device.CreateQueryHeap(&qd, &mut qh) }.expect("qh");
                        require_com(qh, "query heap")
                    }
                },
                &mut || Err(RenderError::Surface("qrb fail".into())),
            )
            .is_err()
        );
    }

    for fail_at in 0..2u8 {
        assert!(
            begin_frame_reset_with(
                &mut || {
                    if fail_at == 0 {
                        Err(RenderError::Surface("reset alloc fail".into()))
                    } else {
                        Ok(())
                    }
                },
                &mut || Err(RenderError::Surface("reset cmd fail".into())),
            )
            .is_err()
        );
        assert!(
            submit_cmd_list_with(
                &mut || {
                    if fail_at == 0 {
                        Err(RenderError::Surface("close fail".into()))
                    } else {
                        Ok(())
                    }
                },
                &mut || Err(RenderError::Surface("signal fail".into())),
            )
            .is_err()
        );
    }
}

#[test]
fn d3d12_visual_rendering_partial_damage_lru_and_blending() {
    let _isolation = HostIsolationGuard::enter();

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
        let g_mask = atlas
            .alloc_upload(AtlasKind::Mask, 4, 4, 0, 0, &[255u8; 64])
            .unwrap();
        let g_color = atlas
            .alloc_upload(AtlasKind::Color, 4, 4, 0, 0, &[128u8; 64])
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
        assert!(!st.skipped && st.draw_calls >= 5 && st.chart_triangles >= 1);
        assert!(hr.backdrop_copy_count() >= 2 && hr.kawase_pass_count() >= 3);
        assert!(hr.backdrop_capacity().is_some() && hr.aux_alloc_generation() >= 2);

        let st_mot = hr
            .render_motion_only(&dl, &motion, &mut atlas)
            .expect("motion only");
        assert_eq!(st_mot.atlas_upload_bytes, 0);
        assert_eq!(hr.batch_rebuilds(), 1);

        let _ = atlas
            .alloc_upload(AtlasKind::Mask, 4, 4, 0, 0, &[255u8; 64])
            .unwrap();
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
    let diff = partial
        .readback()
        .unwrap()
        .diff(&full.readback().unwrap(), 0)
        .unwrap();
    assert_eq!(diff.max_channel_diff, 0);
    assert_eq!(diff.differing_pixels, 0);

    let dl2 = build_dl(3, Color::hex(0xF59E0B), true);
    partial.set_frame_damage(RenderDamage::Partial([160, 160, 64, 48]));
    partial.render_frame(&dl2, &motion, &mut atlas_p).unwrap();
    full.render_frame(&dl2, &motion, &mut atlas_f).unwrap();
    assert_eq!(
        partial
            .readback()
            .unwrap()
            .diff(&full.readback().unwrap(), 1)
            .unwrap()
            .differing_pixels,
        0
    );

    let dl3 = build_dl(4, Color::hex(0xF59E0B), true);
    partial.set_frame_damage(RenderDamage::Empty);
    let empty_stats = partial.render_frame(&dl3, &motion, &mut atlas_p).unwrap();
    assert!(!empty_stats.skipped && empty_stats.draw_calls == 0);

    let mut hr_pool =
        D3d12Renderer::new_headless_with_capacity(120, 80, 256, 256, BackendMode::Auto)
            .expect("pooled headless");
    let mut atlas = GlyphAtlas::new(64, 4);
    let bg = Color::hex(0x18181C);
    let mut dl = DisplayList::default();
    dl.reset([120, 80], bg);
    dl.ambient_backdrop = Some(GpuAmbientBackdrop::default());
    hr_pool.render_frame(&dl, &motion, &mut atlas).unwrap();
    let full_img = hr_pool.readback_full_target().unwrap();
    assert_eq!((full_img.width, full_img.height), (256, 256));
    let margin_px = full_img.pixel_at(220, 220);
    assert_eq!(margin_px[3], 255);
    assert!(
        margin_px[0].abs_diff(0x18) <= 2
            && margin_px[1].abs_diff(0x18) <= 2
            && margin_px[2].abs_diff(0x1C) <= 2
    );

    let mut dl_unclosed = DisplayList::default();
    dl_unclosed.reset([120, 80], bg);
    dl_unclosed.generation = 2;
    dl_unclosed.push_layer([0.0, 0.0, 120.0, 80.0], 0.8, 0);
    dl_unclosed.push_layer([0.0, 0.0, 120.0, 80.0], 0.6, 0);
    dl_unclosed.emit_quad(EffectQuad::solid(
        [10.0, 10.0, 20.0, 20.0],
        [0.0; 4],
        Color::WHITE.to_premul_linear(),
        0,
        0,
    ));
    hr_pool
        .render_frame(&dl_unclosed, &motion, &mut atlas)
        .unwrap();

    let mut dl_empty = DisplayList::default();
    dl_empty.reset([120, 80], bg);
    dl_empty.generation = 3;
    hr_pool
        .render_frame(&dl_empty, &motion, &mut atlas)
        .unwrap();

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
    hr_pool.render_frame(&dl_big, &motion, &mut atlas).unwrap();
    let bytes_peak = hr_pool.committed_gpu_bytes();

    let mut dl_small = DisplayList::default();
    dl_small.reset([120, 80], bg);
    dl_small.generation = 5;
    hr_pool
        .render_frame(&dl_small, &motion, &mut atlas)
        .unwrap();
    hr_pool.trim_idle_resources().unwrap();
    assert!(hr_pool.committed_gpu_bytes() < bytes_peak);
    assert!(hr_pool.backdrop_capacity().is_none());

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
    hr_pool.render_frame(&dl_imgs, &motion, &mut atlas).unwrap();
    assert_eq!(hr_pool.image_cache_len(), 512);

    let mut dl_touch = DisplayList::default();
    dl_touch.reset([120, 80], bg);
    dl_touch.generation = 7;
    dl_touch.images.push((ResourceId(10_000), Arc::clone(&px1)));
    dl_touch.images.push((ResourceId(10_001), Arc::clone(&px1)));
    hr_pool
        .render_frame(&dl_touch, &motion, &mut atlas)
        .unwrap();
    assert_eq!(hr_pool.image_cache_len(), 512);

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
    hr_pool.render_frame(&dl_lru, &motion, &mut atlas).unwrap();
    assert_eq!(hr_pool.image_cache_len(), 512);
    assert!(hr_pool.has_cached_image(ResourceId(10_000)));
    assert!(hr_pool.has_cached_image(ResourceId(10_001)));
    assert!(!hr_pool.has_cached_image(ResourceId(10_002)));
    assert!(!hr_pool.has_cached_image(ResourceId(10_003)));
    assert!(!hr_pool.has_cached_image(ResourceId(10_004)));
    assert!(hr_pool.has_cached_image(ResourceId(10_005)));
    assert!(hr_pool.has_cached_image(ResourceId(20_000)));
    assert!(hr_pool.has_cached_image(ResourceId(20_001)));
    assert!(hr_pool.has_cached_image(ResourceId(20_002)));
    assert!(
        hr_pool
            .render_motion_only(&dl_lru, &motion, &mut atlas)
            .is_ok()
    );

    let mut hr_blend = D3d12Renderer::new_headless(64, 64, BackendMode::Auto).expect("blend");
    let fg = Color::rgba8(56, 189, 248, 128);
    let mut dl_blend = DisplayList::default();
    dl_blend.reset([64, 64], bg);
    dl_blend.emit_quad(EffectQuad {
        rect: [8.0, 8.0, 48.0, 48.0],
        radii: [0.0; 4],
        fills: [fg.to_premul_linear(), [0.0; 4]],
        border_shadow: [[0.0; 4], [0.0; 4]],
        metrics: [0.0; 6],
        meta: [0, 0, 0, 0, 0, 0],
    });
    hr_blend
        .render_frame(&dl_blend, &motion, &mut atlas)
        .unwrap();
    let img_b = hr_blend.readback().unwrap();
    let pixel = img_b.pixel_at(32, 32);
    let expected = blend_over(fg, bg).to_srgb_u8();
    for ch in 0..4 {
        assert!(pixel[ch].abs_diff(expected[ch]) <= 2);
    }
}

#[test]
fn d3d12_headless_telemetry_motion_backdrops_and_skip_recovery() {
    let _isolation = HostIsolationGuard::enter();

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
    assert_ne!(tel, GpuTelemetry::default());
    headless.trim_idle_resources(wid).unwrap();
    assert!(headless.close_window(wid));
    assert!(headless.gpu_telemetry(wid).is_none());
    assert!(headless.trim_idle_resources(wid).is_ok());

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
    let motion = MotionTable::default();
    let bg = Color::hex(0x18181C);
    let mut dl_unpremul = DisplayList::default();
    dl_unpremul.reset([64, 64], Color::TRANSPARENT);
    dl_unpremul.emit_quad(EffectQuad::solid(
        [4.0, 4.0, 32.0, 32.0],
        [0.0; 4],
        Color::rgba8(200, 100, 50, 128).to_premul_linear(),
        0,
        0,
    ));
    hr.render_frame(&dl_unpremul, &motion, &mut atlas).unwrap();
    let mid = hr.readback().unwrap().pixel_at(16, 16);
    assert!(mid[3] > 0 && mid[3] < 255);

    let mut dl_edge = DisplayList::default();
    dl_edge.reset([96, 96], bg);
    dl_edge.ambient_backdrop = Some(GpuAmbientBackdrop::default());
    dl_edge.emit_quad(EffectQuad::solid(
        [4.0, 4.0, 40.0, 40.0],
        [0.0; 4],
        [0.3, 0.5, 0.8, 1.0],
        0,
        0,
    ));
    dl_edge.emit_backdrop_blur(BackdropBlurItem {
        rect: [8.0, 8.0, 24.0, 24.0],
        radii: [4.0; 4],
        blur_px: 6.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    });
    dl_edge.charts.push(ChartDrawItem {
        tess: Arc::new(TessellatedChart::default()),
        clip_id: 0,
        motion_id: 0,
    });
    dl_edge.items.push(RenderBatch::Chart(0));
    dl_edge.items.push(RenderBatch::BackdropBlur(999));
    dl_edge.items.push(RenderBatch::PopLayer);
    hr.render_frame(&dl_edge, &motion, &mut atlas).unwrap();
    hr.set_frame_damage(RenderDamage::Partial([60, 60, 20, 20]));
    hr.render_frame(&dl_edge, &motion, &mut atlas).unwrap();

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
    dl_layer_bd.reset([128, 128], bg);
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
    assert!(hr_layer.readback().unwrap().pixel_at(40, 40)[0] > 100);
    hr_layer.set_frame_damage(RenderDamage::Partial([80, 80, 16, 16]));
    dl_layer_bd.generation += 1;
    hr_layer
        .render_frame(&dl_layer_bd, &mot_bd, &mut atlas)
        .unwrap();
    assert!(hr_layer.partial_scissor_frames() >= 1);

    let mut dl_bd_mot = DisplayList::default();
    dl_bd_mot.reset([96, 96], bg);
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
        .alloc_upload(AtlasKind::Color, 4, 4, 0, 0, &px4)
        .unwrap();
    hr.render_frame(&dl_bd_mot, &mot_bd, &mut atl_a).unwrap();
    let _ = atl_a
        .alloc_upload(AtlasKind::Color, 4, 4, 0, 0, &px4)
        .unwrap();
    hr.render_frame(&dl_bd_mot, &mot_bd, &mut atl_a).unwrap();

    let mut atl_b = GlyphAtlas::new(64, 4);
    atl_b.begin_frame(1, 0);
    let _ = atl_b
        .alloc_upload(AtlasKind::Mask, 4, 4, 0, 0, &px4)
        .unwrap();
    let _ = atl_b.drain_dirty_uploads();
    hr.render_frame(&dl_bd_mot, &mot_bd, &mut atl_b).unwrap();
    let _ = atl_b
        .alloc_upload(AtlasKind::Mask, 4, 4, 0, 0, &px4)
        .unwrap();
    let _ = atl_b.drain_dirty_uploads();
    hr.render_frame(&dl_bd_mot, &mot_bd, &mut atl_b).unwrap();

    let mut dl_buf_grow = DisplayList::default();
    dl_buf_grow.reset([96, 96], bg);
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

    let mut app_s = App::new();
    let wid_s = app_s.create_window(
        "skip-test",
        LogicalSize::new(px(160.0), px(120.0)),
        ScaleFactor::ONE,
    );
    let node = {
        let w = app_s.window_mut(wid_s).expect("window");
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

    let f1 = app_s
        .step_window_with(wid_s, 0.016, 0.016, &mut backend)
        .expect("f1");
    assert!(
        f1.render_stats.skipped && !f1.did_render && !f1.idle && app_s.window_needs_work(wid_s)
    );
    assert_eq!(backend.structural_renders, 0);

    let f2 = app_s
        .step_window_with(wid_s, 0.032, 0.016, &mut backend)
        .expect("f2");
    assert!(!f2.render_stats.skipped && f2.did_render && backend.structural_renders == 1);

    let f3 = app_s
        .step_window_with(wid_s, 0.048, 0.016, &mut backend)
        .expect("f3");
    assert!(f3.idle);

    let w = app_s.window_mut(wid_s).expect("window");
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
    let f4 = app_s
        .step_window_with(wid_s, 0.064, 0.016, &mut backend)
        .expect("bind motion slot");
    assert!(f4.did_render);
    let f5 = app_s
        .step_window_with(wid_s, 0.200, 0.136, &mut backend)
        .expect("final motion skipped");
    assert!(
        f5.render_stats.skipped && !f5.did_render && !f5.idle && app_s.window_needs_work(wid_s)
    );
    let f5b = app_s
        .step_window_with(wid_s, 0.208, 0.008, &mut backend)
        .expect("retry motion skipped");
    assert!(f5b.render_stats.skipped && !f5b.did_render && !f5b.idle);
    let f6 = app_s
        .step_window_with(wid_s, 0.216, 0.008, &mut backend)
        .expect("final motion retried");
    assert!(!f6.render_stats.skipped && f6.did_render && f6.motion_only_update);
    assert_eq!(backend.motion_renders, 1);
    assert_eq!(backend.backend_name(), "skip-mock");
    assert!(backend.completed_fence() > 0 && backend.readback().is_err());
}

#[test]
fn d3d12_swapchain_error_seams_cmd_list_and_buffer_faults() {
    let _isolation = HostIsolationGuard::enter();

    let _ = d3d_init_err(E_FAIL.into());
    let _ = pipeline_err(E_FAIL.into());
    let _ = d3d_readback_err(E_FAIL.into());
    assert!(serialize_root_sig_with(&mut |_| Err(E_FAIL.into())).is_err());
    assert!(serialize_root_sig_with(&mut |_| Ok(())).is_err());

    let ctx = acquire_shared_context(BackendMode::Software).expect("warp ctx");
    evict_on_removed(&ctx, false);
    evict_on_removed(&ctx, true);
    let ctx = acquire_shared_context(BackendMode::Software).expect("warp ctx 2");

    for sw_flag in [true, false] {
        assert!(
            find_first_hardware_adapter::<IDXGIAdapter1, ID3D12Device, windows::core::Error>(
                &mut |i| {
                    if i == 0 {
                        enum_adapter_with_flag_ops(
                            &mut || unsafe {
                                ctx.factory.EnumAdapterByGpuPreference(
                                    0,
                                    DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE,
                                )
                            },
                            &mut |_| {
                                Ok(DXGI_ADAPTER_DESC1 {
                                    Flags: if sw_flag {
                                        DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32
                                    } else {
                                        0
                                    },
                                    ..Default::default()
                                })
                            },
                        )
                    } else {
                        Err(E_FAIL.into())
                    }
                },
                &mut |_| None,
            )
            .is_none()
        );
    }

    for fail_at in 0..2u8 {
        assert!(
            create_context_with_full_ops(
                BackendMode::Software,
                &mut || Ok(ctx.factory.clone()),
                &mut |_, _| Ok((ctx.device.clone(), ctx.adapter_key)),
                &mut |_, _| Ok(ctx.queue.clone()),
                &mut |_| {
                    if fail_at == 0 {
                        Err(RenderError::DeviceInit("rs fail".into()))
                    } else {
                        Ok(ctx.root_sig.clone())
                    }
                },
                &mut |_, _, _, _| Err(RenderError::DeviceInit("pso fail".into())),
            )
            .is_err()
        );
    }

    let mut desc_rtv_full = DescriptorTable::new(&ctx.device).expect("desc");
    for _ in 0..RTV_CAPACITY {
        desc_rtv_full.alloc_rtv().unwrap();
    }
    assert!(alloc_rtv_slots(&mut desc_rtv_full).is_err());

    let make_sc1 = || {
        let sc_desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: 64,
            Height: 64,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            Stereo: false.into(),
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: SWAPCHAIN_BUFFER_COUNT as u32,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: DXGI_ALPHA_MODE_IGNORE,
            Flags: DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT.0 as u32,
        };
        unsafe {
            ctx.factory
                .CreateSwapChainForComposition(&ctx.queue, &sc_desc, None)
        }
        .map_err(surface_err)
    };
    for fail_at in 0..4u8 {
        assert!(
            create_dcomp_swapchain_with(
                &mut || if fail_at == 0 {
                    Err(RenderError::Surface("sc fail".into()))
                } else {
                    make_sc1()
                },
                &mut |sc1| if fail_at == 1 {
                    Err(RenderError::Surface("sc3 fail".into()))
                } else {
                    Interface::cast(sc1).map_err(surface_err)
                },
                &mut |sc3| if fail_at == 2 {
                    Err(RenderError::Surface("unk fail".into()))
                } else {
                    Interface::cast(sc3).map_err(surface_err)
                },
                &mut |_| Err(RenderError::Surface("content fail".into())),
            )
            .is_err()
        );
    }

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

    for fail_at in 0..2u8 {
        assert!(
            create_direct_cmd_list_with(
                &mut || {
                    if fail_at == 0 {
                        Err(surface_err("cl fail"))
                    } else {
                        let alloc: ID3D12CommandAllocator = unsafe {
                            ctx.device
                                .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
                        }
                        .expect("alloc");
                        unsafe {
                            ctx.device.CreateCommandList(
                                0,
                                D3D12_COMMAND_LIST_TYPE_DIRECT,
                                &alloc,
                                None,
                            )
                        }
                        .map_err(surface_err)
                    }
                },
                &mut |_| Err(surface_err("close fail")),
            )
            .is_err()
        );
    }
    assert!(create_query_heap_with(&mut |_| Err(surface_err("qh fail"))).is_err());
    assert!(create_query_heap_with(&mut |_| Ok(())).is_err());
    for fail_at in 0..2u8 {
        assert!(
            create_query_readback_with(
                &mut || {
                    if fail_at == 0 {
                        Err(surface_err("rb fail"))
                    } else {
                        create_committed_buffer(
                            &ctx.device,
                            &tracker,
                            256,
                            D3D12_HEAP_TYPE_READBACK,
                            D3D12_RESOURCE_STATE_COPY_DEST,
                        )
                    }
                },
                &mut |_| Err(surface_err("map rb fail")),
            )
            .is_err()
        );
    }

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
        D3D12_RESOURCE_STATE_COMMON,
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
        D3D12_RESOURCE_STATE_COMMON,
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

    for fail_at in 0..6u8 {
        assert!(
            D3d12Renderer::build_with_ops(
                Ok(Arc::clone(&ctx)),
                &mut |c| {
                    if fail_at == 0 {
                        return Err(surface_err("desc fail"));
                    }
                    let mut d = DescriptorTable::new(&c.device).expect("desc");
                    if fail_at == 3 {
                        for _ in 0..(PERSISTENT_SRV_CAPACITY - 2) {
                            d.alloc_persistent_srv(0).expect("srv");
                        }
                    } else if fail_at == 4 {
                        for _ in 0..(PERSISTENT_SRV_CAPACITY - 6) {
                            d.alloc_persistent_srv(0).expect("srv");
                        }
                    } else if fail_at == 5 {
                        for _ in 0..RTV_CAPACITY {
                            d.alloc_rtv().expect("rtv");
                        }
                    }
                    Ok(d)
                },
                &mut |c, t| {
                    if fail_at == 1 {
                        Err(surface_err("ring fail"))
                    } else {
                        FrameRing::new(&c.device, t)
                    }
                },
                &mut |c, t| {
                    if fail_at == 2 {
                        Err(surface_err("fb fail"))
                    } else {
                        create_committed_texture2d(
                            &c.device,
                            t,
                            1,
                            1,
                            DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
                            D3D12_RESOURCE_FLAG_NONE,
                            D3D12_RESOURCE_STATE_COPY_DEST,
                            None,
                        )
                    }
                },
                &mut |_, _, _| {
                    if fail_at == 5 {
                        Ok((None, Some((64, 64, 64, 64))))
                    } else {
                        Ok((None, None))
                    }
                },
            )
            .is_err()
        );
    }

    {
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
        let make_sc = |dc: &Win32DCompPresenter| {
            let sc_desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: 128,
                Height: 128,
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                Stereo: false.into(),
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: SWAPCHAIN_BUFFER_COUNT as u32,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                Flags: DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT.0 as u32,
            };
            let sc1 = unsafe {
                ctx.factory
                    .CreateSwapChainForComposition(&ctx.queue, &sc_desc, None)
            }
            .expect("sc1");
            let sc3: IDXGISwapChain3 = Interface::cast(&sc1).expect("sc3");
            let unk: IUnknown = Interface::cast(&sc3).expect("unk");
            dc.set_content(&unk).expect("set_content");
            Ok(sc3)
        };
        let mut d_sc_ok = DescriptorTable::new(&ctx.device).unwrap();
        let mut pres_opt = None;
        for fail_at in 0..=3u8 {
            let mut d_tmp = DescriptorTable::new(&ctx.device).unwrap();
            if fail_at == 1 {
                for _ in 0..RTV_CAPACITY {
                    d_tmp.alloc_rtv().unwrap();
                }
            }
            let d_ref = if fail_at == 3 {
                &mut d_sc_ok
            } else {
                &mut d_tmp
            };
            let dcomp = Win32DCompPresenter::new(win_c.hwnd()).unwrap();
            let res = DCompSwapChainPresenter::new_with(
                &ctx,
                &tracker,
                d_ref,
                dcomp,
                (120, 80),
                (128, 128),
                &mut |dc| {
                    if fail_at == 0 {
                        Err(surface_err("create_sc fail"))
                    } else {
                        make_sc(dc)
                    }
                },
                &mut |sc, i| {
                    if fail_at == 2 {
                        Err(surface_err("get_buf fail"))
                    } else {
                        unsafe { sc.GetBuffer(i) }.map_err(surface_err)
                    }
                },
            );
            if fail_at == 3 {
                pres_opt = Some(res.unwrap());
            } else {
                assert!(res.is_err());
            }
        }
        let mut pres = pres_opt.unwrap();
        for fail_at in 0..2u8 {
            assert!(
                pres.resize_buffers_in_place_with(
                    &ctx.device,
                    &d_sc_ok,
                    if fail_at == 0 {
                        (256, 256)
                    } else {
                        (1024, 1024)
                    },
                    &mut |sc, (w, h)| {
                        if fail_at == 0 {
                            Err(surface_err("do_resize fail"))
                        } else {
                            unsafe {
                                sc.ResizeBuffers(
                                    SWAPCHAIN_BUFFER_COUNT as u32,
                                    w,
                                    h,
                                    DXGI_FORMAT_R8G8B8A8_UNORM,
                                    DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT,
                                )
                            }
                            .map_err(surface_err)
                        }
                    },
                    &mut |_, _| Err(surface_err("resize get_buf fail")),
                )
                .is_err()
            );
        }
        let mut resize_fail =
            |_: &mut DCompSwapChainPresenter, _: (u32, u32)| Err(surface_err("resize_with fail"));
        assert!(pres.resize_with(2048, 2048, &mut resize_fail).is_err());
        let _ = pres.resize_with(64, 64, &mut resize_fail).unwrap();
        assert!(
            pres.trim_capacity_with(&mut |_, _| Err(surface_err("trim_with fail")))
                .is_err()
        );
    }
}

#[test]
fn d3d12_renderer_oom_descriptor_exhaustion_and_readback_faults() {
    let _isolation = HostIsolationGuard::enter();

    let ctx = acquire_shared_context(BackendMode::Software).expect("warp ctx");
    let mut hr = D3d12Renderer::new_headless(64, 64, BackendMode::Software).unwrap();
    let backend_dyn: &dyn RendererBackend = &hr;
    assert!(backend_dyn.last_gpu_time_us() >= 0.0);

    let dummy_tex = create_committed_texture2d(
        &ctx.device,
        hr.tracker_ref(),
        4,
        4,
        DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
        D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        D3D12_RESOURCE_STATE_RENDER_TARGET,
        None,
    )
    .unwrap();
    for fail_at in 0..4u8 {
        assert!(
            hr.readback_texture_region_with(
                &dummy_tex.resource,
                4,
                4,
                &mut |d, t, b| {
                    if fail_at == 0 {
                        Err(surface_err("rb fail"))
                    } else {
                        create_committed_buffer(
                            d,
                            t,
                            b,
                            D3D12_HEAP_TYPE_READBACK,
                            D3D12_RESOURCE_STATE_COPY_DEST,
                        )
                    }
                },
                &mut |r, d, f| {
                    if fail_at == 1 {
                        Err(surface_err("rb begin fail"))
                    } else {
                        r.begin_frame(d, f)
                    }
                },
                &mut |r, q| {
                    if fail_at == 2 {
                        Err(surface_err("rb submit fail"))
                    } else {
                        r.end_and_submit(q)
                    }
                },
                &mut |_| Err(surface_err("rb map fail")),
            )
            .is_err()
        );
        if fail_at == 2 {
            unsafe {
                let _ = hr.ring_mut().cmd_list.Close();
            }
        }
    }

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
    let _ = atlas2
        .alloc_upload(AtlasKind::Mask, 4, 4, 0, 0, &[255u8; 64])
        .unwrap();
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
    let _ = atlas2
        .alloc_upload(AtlasKind::Mask, 4, 4, 0, 0, &[255u8; 64])
        .unwrap();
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
    dl_full.emit_brand_loader(GpuBrandLoader {
        rect: [8.0, 8.0, 32.0, 32.0],
        opacity: 1.0,
        clip_id: 0,
        motion_id: 0,
        variant: 0,
    });
    dl_full.pop_layer();

    for op in 1..=26u64 {
        let mut h_step = D3d12Renderer::new_headless(64, 64, BackendMode::Auto).unwrap();
        let mut a_step = GlyphAtlas::new(64, 4);
        let _ = a_step
            .alloc_upload(AtlasKind::Mask, 4, 4, 0, 0, &[255u8; 64])
            .unwrap();
        let _ = h_step.render_frame(&dl_empty, &mot, &mut a_step).unwrap();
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
        let _ = a_srv
            .alloc_upload(AtlasKind::Mask, 4, 4, 0, 0, &[255u8; 64])
            .unwrap();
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

#[test]
fn d3d12_startup_pso_library_cache_bootstrap_and_image_atlas_eviction() {
    let _isolation = HostIsolationGuard::enter();

    let ctx_hw = acquire_shared_context(BackendMode::Auto).expect("auto ctx");
    let digest = compute_pso_cache_digest(ctx_hw.adapter_key);
    let enc = encode_pso_cache_file(&digest, b"payload");
    assert_eq!(decode_pso_cache_file(&enc, &digest), Some(&b"payload"[..]));
    assert_eq!(decode_pso_cache_file(b"short", &digest), None);
    let mut bad_magic = enc.clone();
    bad_magic[0] = b'X';
    assert_eq!(decode_pso_cache_file(&bad_magic, &digest), None);
    let mut bad_digest = digest;
    bad_digest[0] ^= 0xFF;
    assert_eq!(decode_pso_cache_file(&enc, &bad_digest), None);
    assert!(default_pso_cache_path().is_some());
    assert!(pso_cache_path_from_base(None).is_none());
    assert!(pso_cache_path_from_base(Some(PathBuf::from("C:\\Tmp"))).is_some());

    let tmp_dir = std::env::temp_dir().join(format!("kytrix_pso_test_{}", std::process::id()));
    let cache_file = tmp_dir.join("cache").join("pso.bin");
    let _ = std::fs::remove_dir_all(&tmp_dir);
    let cold_bank = create_pso_bank_with_cache(
        &ctx_hw.device,
        &ctx_hw.root_sig,
        ctx_hw.adapter_key,
        Some(cache_file.clone()),
    )
    .expect("cold bank");
    assert!(!cold_bank.cache_hit());
    assert!(cold_bank.is_ready(P_AMBIENT));
    assert!(cold_bank.try_get(P_CHART).is_ok());
    cold_bank.wait_all_ready().expect("bg wait");
    assert!(device_supports_pipeline_library(&ctx_hw.device));
    assert!(cache_file.is_file());
    let warm_bank = create_pso_bank_with_cache(
        &ctx_hw.device,
        &ctx_hw.root_sig,
        ctx_hw.adapter_key,
        Some(cache_file.clone()),
    )
    .expect("warm bank");
    assert!(warm_bank.cache_hit());
    assert!(warm_bank.is_ready(P_CHART));

    let pso_refs: [&ID3D12PipelineState; PSO_COUNT] =
        std::array::from_fn(|i| warm_bank.try_get(i).expect("pso"));
    let serialized = serialize_psos_to_library(&ctx_hw.device, &pso_refs).expect("serialize");
    assert!(try_load_psos_from_library(&ctx_hw.device, &ctx_hw.root_sig, &serialized).is_some());
    assert!(try_load_psos_from_library(&ctx_hw.device, &ctx_hw.root_sig, &[]).is_none());
    assert!(try_load_psos_from_library(&ctx_hw.device, &ctx_hw.root_sig, &[1, 2, 3, 4]).is_none());
    let dev1: ID3D12Device1 = ctx_hw.device.cast().expect("dev1");
    let mut load_none = |_lib: &_, _i: usize, _n: _| None;
    assert!(try_load_psos_from_library_with(false, b"x", &mut |_| None, &mut load_none).is_none());
    assert!(
        try_load_psos_from_library_with(
            true,
            &serialized,
            &mut |b| unsafe { dev1.CreatePipelineLibrary(b) }.ok(),
            &mut load_none,
        )
        .is_none()
    );
    assert!(
        serialize_psos_to_library_with(false, &mut || None, &mut |_, _, _| false, &mut |_, _| {
            false
        })
        .is_none()
    );
    assert!(
        serialize_psos_to_library_with(true, &mut || None, &mut |_, _, _| false, &mut |_, _| false)
            .is_none()
    );
    assert!(
        serialize_psos_to_library_with(
            true,
            &mut || unsafe { dev1.CreatePipelineLibrary(&[]) }.ok(),
            &mut |_, _, _| false,
            &mut |_, _| false,
        )
        .is_none()
    );
    assert!(
        serialize_psos_to_library_with(
            true,
            &mut || unsafe { dev1.CreatePipelineLibrary(&[]) }.ok(),
            &mut |_, _, _| true,
            &mut |_, _| false,
        )
        .is_none()
    );

    fn empty_compile(_: &[usize]) -> Result<Vec<(usize, ID3D12PipelineState)>, RenderError> {
        Ok(Vec::new())
    }
    assert!(
        compile_indices_parallel_with(&[0], &|_| Err(RenderError::DeviceInit(
            "injected compile fail".into()
        )))
        .is_err()
    );
    assert!(
        create_pso_bank_with_ops(
            &ctx_hw.device,
            &ctx_hw.root_sig,
            ctx_hw.adapter_key,
            None,
            &mut |_| Err(RenderError::DeviceInit("tier a fail".into())),
            Box::new(empty_compile),
        )
        .is_err()
    );
    let bg_fail_bank = create_pso_bank_with_ops(
        &ctx_hw.device,
        &ctx_hw.root_sig,
        ctx_hw.adapter_key,
        None,
        &mut empty_compile,
        Box::new(|_| Err(RenderError::DeviceInit("tier b fail".into()))),
    )
    .expect("bank created before bg fails");
    assert!(bg_fail_bank.wait_all_ready().is_err());

    for fail_step in 0..=4u8 {
        let p = if fail_step == 4 {
            Path::new("")
        } else {
            Path::new("C:\\Tmp\\cache.bin")
        };
        let res = write_pso_cache_atomic_with(
            p,
            b"ok",
            &mut |_| {
                if fail_step == 0 {
                    Err(std::io::Error::other("mkdir"))
                } else {
                    Ok(())
                }
            },
            &mut |_, _| {
                if fail_step == 1 {
                    Err(std::io::Error::other("write"))
                } else {
                    Ok(())
                }
            },
            &mut |_, _| {
                if fail_step == 2 {
                    Err(std::io::Error::other("rename"))
                } else {
                    Ok(())
                }
            },
        );
        assert_eq!(res.is_ok(), fail_step >= 3);
    }

    let all_psos = create_all_pipelines_with(&ctx_hw.root_sig, &mut |desc| {
        unsafe { ctx_hw.device.CreateGraphicsPipelineState(desc) }.map_err(pipeline_err)
    })
    .expect("all 9");
    let ready_bank = PsoBank::from_ready(all_psos, false);
    assert!(!ready_bank.cache_hit());
    let err_slots = Arc::new(std::array::from_fn(|_| PsoSlotCell::new()));
    let err_bank = PsoBank::from_split(
        err_slots,
        std::thread::spawn(|| Err(RenderError::DeviceInit("injected bg fail".into()))),
    );
    assert!(err_bank.try_get(P_CHART).is_err());
    assert!(err_bank.wait_all_ready().is_err());
    let empty_slots = Arc::new(std::array::from_fn(|_| PsoSlotCell::new()));
    let empty_bank = PsoBank::from_split(empty_slots, std::thread::spawn(|| Ok(())));
    assert!(empty_bank.try_get(P_CHART).is_err());
    assert!(write_pso_cache_atomic(&cache_file, b"ok").is_ok());
    let _ = std::fs::remove_dir_all(&tmp_dir);

    fn acquire_auto_direct() -> Result<Arc<SharedD3d12Context>, RenderError> {
        acquire_shared_context_direct(BackendMode::Auto)
    }
    join_bootstrap_if_running();
    let _ = take_prewarmed_parts(&ctx_hw);
    let _ = prewarm_with(|| Err(RenderError::NoAdapter));
    join_bootstrap_if_running();
    assert!(prewarm_with(acquire_auto_direct));
    assert!(!prewarm_with(acquire_auto_direct));
    let ctx_sw = acquire_shared_context(BackendMode::Software).expect("sw ctx");
    assert!(take_prewarmed_parts(&ctx_sw).is_none());
    let _ = PrewarmedRendererParts::build(Arc::clone(&ctx_sw)).expect("parts build");
    for fail_at in 0..=5u8 {
        let tr = Arc::new(GpuMemoryTracker::default());
        let res = PrewarmedRendererParts::build_with(
            Arc::clone(&ctx_sw),
            tr,
            &mut |d| {
                if fail_at == 0 {
                    Err(RenderError::DeviceInit("desc".into()))
                } else {
                    DescriptorTable::new(d)
                }
            },
            &mut |d, t| {
                if fail_at == 1 {
                    Err(RenderError::DeviceInit("ring".into()))
                } else {
                    FrameRing::new(d, t)
                }
            },
            &mut |d, t| {
                if fail_at == 2 {
                    Err(RenderError::DeviceInit("fb".into()))
                } else {
                    create_committed_texture2d(
                        d,
                        t,
                        1,
                        1,
                        fallback_rgba8_format(),
                        D3D12_RESOURCE_FLAG_NONE,
                        D3D12_RESOURCE_STATE_COPY_DEST,
                        None,
                    )
                }
            },
            &mut |d, t, desc| {
                if fail_at == 3 {
                    Err(RenderError::DeviceInit("scene".into()))
                } else {
                    SceneGpuBuffers::new(d, t, desc)
                }
            },
            &mut |desc| {
                if fail_at == 4 {
                    Err(RenderError::DeviceInit("srv".into()))
                } else {
                    desc.alloc_persistent_srv(0)
                }
            },
        );
        assert_eq!(res.is_ok(), fail_at == 5);
    }

    let cfg = WindowConfig {
        title: String::from("D3D12StartupTest"),
        size: LogicalSize::new(px(400.0), px(300.0)),
        min_size: None,
        max_size: None,
        resizable: true,
        borderless_chrome: true,
        dark_mode: true,
    };
    assert!(
        D3d12Renderer::new_for_win32_window_with_ctx(
            Err(RenderError::NoAdapter),
            HWND::default(),
            cfg.size,
            ScaleFactor::ONE,
        )
        .is_err()
    );
    let win_pre = Win32Window::create_hidden(&cfg, Dispatcher::new()).expect("pre win");
    let mut r_pre = D3d12Renderer::new_for_win32_window(
        win_pre.hwnd(),
        cfg.size,
        ScaleFactor::ONE,
        BackendMode::Auto,
    )
    .expect("prewarmed win32 renderer");
    assert!(!r_pre.will_reconfigure_on_resize(200, 200));
    assert!(r_pre.will_reconfigure_on_resize(4096, 4096));
    let mut dl_first = DisplayList::default();
    dl_first.reset([400, 300], Theme::dark().palette.canvas);
    let mut atlas_first = GlyphAtlas::default();
    let first_stats = r_pre
        .render_first_frame(&dl_first, &MotionTable::default(), &mut atlas_first)
        .expect("first frame");
    assert!(!first_stats.skipped);
    assert_eq!(r_pre.upload_arena_realloc_count(), 0);
    drop(r_pre);
    drop(win_pre);

    assert!(prewarm_with(acquire_auto_direct));
    assert!(
        D3d12Renderer::new_for_win32_window(
            HWND::default(),
            cfg.size,
            ScaleFactor::ONE,
            BackendMode::Auto,
        )
        .is_err()
    );

    let bad_pso_ctx = Arc::new(SharedD3d12Context {
        factory: ctx_hw.factory.clone(),
        device: ctx_hw.device.clone(),
        queue: ctx_hw.queue.clone(),
        root_sig: ctx_hw.root_sig.clone(),
        psos: PsoBank::from_split(
            Arc::new(std::array::from_fn(|_| PsoSlotCell::new())),
            std::thread::spawn(|| Err(RenderError::DeviceInit("bad pso ctx".into()))),
        ),
        backend_label: "D3D12-BadPso",
        timestamp_freq: ctx_hw.timestamp_freq,
        adapter_key: ctx_hw.adapter_key,
    });
    let mut r_bad_pso = D3d12Renderer::build_with_context(Ok(bad_pso_ctx), &mut |_, _, _| {
        Ok((None, Some((64, 64, 64, 64))))
    })
    .expect("bad pso renderer");
    assert!(
        r_bad_pso
            .render_frame(&dl_first, &MotionTable::default(), &mut atlas_first)
            .is_err()
    );
    assert!(
        r_bad_pso
            .render_first_frame(&dl_first, &MotionTable::default(), &mut atlas_first)
            .is_err()
    );

    let mut r_ded_fault =
        D3d12Renderer::new_headless(64, 64, BackendMode::Auto).expect("ded fault r");
    let _ = r_ded_fault
        .render_frame(&dl_first, &MotionTable::default(), &mut atlas_first)
        .expect("warm fallback");
    let mut dl_big_img = DisplayList::default();
    dl_big_img.reset([64, 64], Theme::dark().palette.canvas);
    dl_big_img.generation = 77;
    dl_big_img.images.push((
        ResourceId(99_001),
        Arc::new(DecodedImage::from_srgb_rgba8(
            1024,
            1024,
            vec![128u8; 1024 * 1024 * 4],
        )),
    ));
    for fail_op in 1..=3u64 {
        r_ded_fault.tracker_ref().set_fail_on_op(fail_op);
        assert!(
            r_ded_fault
                .render_frame(&dl_big_img, &MotionTable::default(), &mut atlas_first)
                .is_err()
        );
        unsafe {
            let _ = r_ded_fault.ring_mut().cmd_list.Close();
        }
    }
    r_ded_fault.tracker_ref().set_fail_on_op(0);
    while r_ded_fault
        .descriptors_mut()
        .alloc_persistent_srv(0)
        .is_ok()
    {}
    assert!(
        r_ded_fault
            .render_frame(&dl_big_img, &MotionTable::default(), &mut atlas_first)
            .is_err()
    );
    unsafe {
        let _ = r_ded_fault.ring_mut().cmd_list.Close();
    }

    let mut r_img = D3d12Renderer::new_headless(256, 256, BackendMode::Auto).expect("img r");
    let mut dl_atlas = DisplayList::default();
    dl_atlas.reset([256, 256], Theme::dark().palette.canvas);
    dl_atlas.generation = 1;
    let red_tile = Arc::new(DecodedImage::from_srgb_rgba8(
        128,
        128,
        [255u8, 0, 0, 255].repeat(128 * 128),
    ));
    for i in 0..12u32 {
        dl_atlas
            .images
            .push((ResourceId(30_000 + i), Arc::clone(&red_tile)));
        dl_atlas.emit_tex_quad(
            TexQuad {
                rect: [(i * 16) as f32, 0.0, 16.0, 16.0],
                uv: [0.0, 0.0, 1.0, 1.0],
                color: Color::WHITE.to_premul_linear(),
                radii: [0.0; 4],
                meta: [0, 0, TexQuad::MODE_IMAGE, 0],
            },
            TexSource::Image(i),
        );
    }
    let big_tile = Arc::new(DecodedImage::from_srgb_rgba8(
        160,
        160,
        [0u8, 255, 0, 255].repeat(160 * 160),
    ));
    dl_atlas
        .images
        .push((ResourceId(40_000), Arc::clone(&big_tile)));
    dl_atlas.emit_tex_quad(
        TexQuad {
            rect: [0.0, 32.0, 32.0, 32.0],
            uv: [0.0, 0.0, 1.0, 1.0],
            color: Color::WHITE.to_premul_linear(),
            radii: [0.0; 4],
            meta: [0, 0, TexQuad::MODE_IMAGE, 0],
        },
        TexSource::Image(12),
    );
    let _ = r_img
        .render_frame(&dl_atlas, &MotionTable::default(), &mut atlas_first)
        .expect("multi-page atlas + dedicated");
    assert!(r_img.image_atlas_page_count() >= 2);
    let rb_img = r_img.readback().expect("readback");
    let p_red = rb_img.pixel_at(8, 8);
    let p_green = rb_img.pixel_at(16, 48);
    assert!(p_red[0] > 200 && p_red[1] < 20);
    assert!(p_green[1] > 200 && p_green[0] < 20);

    let mut dl_evict = DisplayList::default();
    dl_evict.reset([256, 256], Theme::dark().palette.canvas);
    dl_evict.generation = 2;
    let px1 = Arc::new(DecodedImage::from_srgb_rgba8(
        1,
        1,
        vec![255, 255, 255, 255],
    ));
    for i in 0..515u32 {
        dl_evict
            .images
            .push((ResourceId(50_000 + i), Arc::clone(&px1)));
    }
    let _ = r_img
        .render_frame(&dl_evict, &MotionTable::default(), &mut atlas_first)
        .expect("evict both dedicated and atlas");
    let _ = r_img
        .render_frame(&dl_evict, &MotionTable::default(), &mut atlas_first)
        .expect("recycle retired image allocs");
}
