use std::{
    ffi::c_void,
    mem::size_of,
    sync::{Arc, Mutex},
};

use windows::Win32::Graphics::{
    Direct3D::D3D_FEATURE_LEVEL_12_0,
    Direct3D12::{
        D3D_SHADER_MODEL, D3D_SHADER_MODEL_6_6, D3D12_COMMAND_LIST_TYPE_DIRECT,
        D3D12_COMMAND_QUEUE_DESC, D3D12_COMMAND_QUEUE_FLAG_NONE,
        D3D12_COMMAND_QUEUE_PRIORITY_NORMAL, D3D12_FEATURE_D3D12_OPTIONS,
        D3D12_FEATURE_DATA_D3D12_OPTIONS, D3D12_FEATURE_DATA_SHADER_MODEL,
        D3D12_FEATURE_SHADER_MODEL, D3D12_RESOURCE_BINDING_TIER, D3D12_RESOURCE_BINDING_TIER_3,
        D3D12CreateDevice, ID3D12CommandQueue, ID3D12Device, ID3D12RootSignature,
    },
    Dxgi::{
        CreateDXGIFactory2, DXGI_ADAPTER_DESC1, DXGI_ADAPTER_FLAG_SOFTWARE,
        DXGI_CREATE_FACTORY_FLAGS, DXGI_GPU_PREFERENCE_UNSPECIFIED, IDXGIAdapter1, IDXGIFactory6,
    },
};

use crate::{
    error::RenderError,
    render::{
        capacity::{BackendMode, select_adapter_mode},
        d3d12::{
            bootstrap::join_bootstrap_if_running,
            pipeline::{
                PsoBank, create_pso_bank_with_cache, create_universal_root_signature,
                default_pso_cache_path,
            },
        },
    },
};

pub(crate) fn d3d_init_err(e: windows::core::Error) -> RenderError {
    RenderError::DeviceInit(e.to_string().into())
}

pub(crate) struct SharedD3d12Context {
    pub factory: IDXGIFactory6,
    pub device: ID3D12Device,
    pub queue: ID3D12CommandQueue,
    pub root_sig: ID3D12RootSignature,
    pub psos: PsoBank,
    pub backend_label: &'static str,
    pub timestamp_freq: u64,
    #[cfg(test)]
    pub adapter_key: [u32; 4],
}

unsafe impl Send for SharedD3d12Context {}
unsafe impl Sync for SharedD3d12Context {}

static SHARED_CONTEXTS: Mutex<[Option<Arc<SharedD3d12Context>>; 3]> =
    Mutex::new([None, None, None]);

pub(crate) fn check_sm66_and_tier3(
    shader_model: D3D_SHADER_MODEL,
    binding_tier: D3D12_RESOURCE_BINDING_TIER,
) -> bool {
    shader_model.0 >= D3D_SHADER_MODEL_6_6.0 && binding_tier.0 >= D3D12_RESOURCE_BINDING_TIER_3.0
}

pub(crate) fn find_first_hardware_adapter<A, T, E>(
    next_adapter: &mut dyn FnMut(u32) -> Result<(A, bool), E>,
    try_open: &mut dyn FnMut(&A) -> Option<T>,
) -> Option<T> {
    let mut idx = 0u32;
    while let Ok((adapter, is_software)) = next_adapter(idx) {
        idx += 1;
        if is_software {
            continue;
        }
        if let Some(res) = try_open(&adapter) {
            return Some(res);
        }
    }
    None
}

pub(crate) fn verify_device_sm66_tier3(device: &ID3D12Device) -> bool {
    let mut sm = D3D12_FEATURE_DATA_SHADER_MODEL {
        HighestShaderModel: D3D_SHADER_MODEL_6_6,
    };
    let sm_ok = unsafe {
        device.CheckFeatureSupport(
            D3D12_FEATURE_SHADER_MODEL,
            (&raw mut sm).cast::<c_void>(),
            size_of::<D3D12_FEATURE_DATA_SHADER_MODEL>() as u32,
        )
    }
    .is_ok();
    let mut opts = D3D12_FEATURE_DATA_D3D12_OPTIONS::default();
    let opts_ok = unsafe {
        device.CheckFeatureSupport(
            D3D12_FEATURE_D3D12_OPTIONS,
            (&raw mut opts).cast::<c_void>(),
            size_of::<D3D12_FEATURE_DATA_D3D12_OPTIONS>() as u32,
        )
    }
    .is_ok();
    sm_ok && opts_ok && check_sm66_and_tier3(sm.HighestShaderModel, opts.ResourceBindingTier)
}

pub(crate) fn open_d3d12_device_with(
    create_dev: &mut dyn FnMut() -> windows::core::Result<Option<ID3D12Device>>,
) -> Option<ID3D12Device> {
    let device = create_dev().ok()??;
    verify_device_sm66_tier3(&device).then_some(device)
}

fn adapter_key_from_adapter(adapter: &IDXGIAdapter1) -> [u32; 4] {
    unsafe { adapter.GetDesc1() }
        .map(|d| [d.VendorId, d.DeviceId, d.SubSysId, d.Revision])
        .unwrap_or([0; 4])
}

fn try_open_d3d12_device(adapter: &IDXGIAdapter1) -> Option<(ID3D12Device, [u32; 4])> {
    open_d3d12_device_with(&mut || {
        let mut dev: Option<ID3D12Device> = None;
        unsafe { D3D12CreateDevice(adapter, D3D_FEATURE_LEVEL_12_0, &mut dev) }.map(|()| dev)
    })
    .map(|dev| (dev, adapter_key_from_adapter(adapter)))
}

pub(crate) fn create_context_with(
    mode: BackendMode,
    make_device: &mut dyn FnMut(
        &IDXGIFactory6,
        bool,
    ) -> Result<(ID3D12Device, [u32; 4]), RenderError>,
) -> Result<Arc<SharedD3d12Context>, RenderError> {
    create_context_with_ops(
        mode,
        &mut || unsafe { CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)) }.map_err(d3d_init_err),
        make_device,
        &mut |device, desc| unsafe { device.CreateCommandQueue(desc) }.map_err(d3d_init_err),
    )
}

pub(crate) fn create_context_with_ops(
    mode: BackendMode,
    make_factory: &mut dyn FnMut() -> Result<IDXGIFactory6, RenderError>,
    make_device: &mut dyn FnMut(
        &IDXGIFactory6,
        bool,
    ) -> Result<(ID3D12Device, [u32; 4]), RenderError>,
    make_queue: &mut dyn FnMut(
        &ID3D12Device,
        &D3D12_COMMAND_QUEUE_DESC,
    ) -> Result<ID3D12CommandQueue, RenderError>,
) -> Result<Arc<SharedD3d12Context>, RenderError> {
    create_context_with_full_ops(
        mode,
        make_factory,
        make_device,
        make_queue,
        &mut create_universal_root_signature,
        &mut |dev, rs, adapter_key, is_warp| {
            let cache_path = (!is_warp).then(default_pso_cache_path).flatten();
            create_pso_bank_with_cache(dev, rs, adapter_key, cache_path)
        },
    )
}

pub(crate) fn create_context_with_full_ops(
    mode: BackendMode,
    make_factory: &mut dyn FnMut() -> Result<IDXGIFactory6, RenderError>,
    make_device: &mut dyn FnMut(
        &IDXGIFactory6,
        bool,
    ) -> Result<(ID3D12Device, [u32; 4]), RenderError>,
    make_queue: &mut dyn FnMut(
        &ID3D12Device,
        &D3D12_COMMAND_QUEUE_DESC,
    ) -> Result<ID3D12CommandQueue, RenderError>,
    make_root_sig: &mut dyn FnMut(&ID3D12Device) -> Result<ID3D12RootSignature, RenderError>,
    make_psos: &mut dyn FnMut(
        &ID3D12Device,
        &ID3D12RootSignature,
        [u32; 4],
        bool,
    ) -> Result<PsoBank, RenderError>,
) -> Result<Arc<SharedD3d12Context>, RenderError> {
    let factory = make_factory()?;
    let ((device, adapter_key), is_warp) = select_adapter_mode(mode, |use_warp| {
        make_device(&factory, use_warp).map(|d| (d, use_warp))
    })?;
    let queue_desc = D3D12_COMMAND_QUEUE_DESC {
        Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
        Priority: D3D12_COMMAND_QUEUE_PRIORITY_NORMAL.0,
        Flags: D3D12_COMMAND_QUEUE_FLAG_NONE,
        NodeMask: 0,
    };
    let queue = make_queue(&device, &queue_desc)?;
    let timestamp_freq = unsafe { queue.GetTimestampFrequency() }.unwrap_or(0);
    let root_sig = make_root_sig(&device)?;
    let psos = make_psos(&device, &root_sig, adapter_key, is_warp)?;
    let backend_label = if is_warp {
        "D3D12(WARP)"
    } else {
        "D3D12(Hardware)"
    };
    Ok(Arc::new(SharedD3d12Context {
        factory,
        device,
        queue,
        root_sig,
        psos,
        backend_label,
        timestamp_freq,
        #[cfg(test)]
        adapter_key,
    }))
}

pub(crate) fn enum_adapter_with_flag_ops(
    enum_adapter: &mut dyn FnMut() -> windows::core::Result<IDXGIAdapter1>,
    get_desc: &mut dyn FnMut(&IDXGIAdapter1) -> windows::core::Result<DXGI_ADAPTER_DESC1>,
) -> windows::core::Result<(IDXGIAdapter1, bool)> {
    let adapter = enum_adapter()?;
    let desc = get_desc(&adapter)?;
    let sw = (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0;
    Ok((adapter, sw))
}

pub(crate) fn enum_adapter_with_flag(
    factory: &IDXGIFactory6,
    idx: u32,
) -> windows::core::Result<(IDXGIAdapter1, bool)> {
    enum_adapter_with_flag_ops(
        &mut || unsafe { factory.EnumAdapterByGpuPreference(idx, DXGI_GPU_PREFERENCE_UNSPECIFIED) },
        &mut |adapter| unsafe { adapter.GetDesc1() },
    )
}

pub(crate) fn open_system_device_with(
    factory: &IDXGIFactory6,
    use_warp: bool,
    enum_warp: &mut dyn FnMut(&IDXGIFactory6) -> windows::core::Result<IDXGIAdapter1>,
) -> Result<(ID3D12Device, [u32; 4]), RenderError> {
    if use_warp {
        let adapter = enum_warp(factory).map_err(|_| RenderError::NoAdapter)?;
        try_open_d3d12_device(&adapter).ok_or(RenderError::NoAdapter)
    } else {
        find_first_hardware_adapter(
            &mut |idx| enum_adapter_with_flag(factory, idx),
            &mut try_open_d3d12_device,
        )
        .ok_or(RenderError::NoAdapter)
    }
}

fn open_system_device(
    factory: &IDXGIFactory6,
    use_warp: bool,
) -> Result<(ID3D12Device, [u32; 4]), RenderError> {
    open_system_device_with(factory, use_warp, &mut |f| unsafe { f.EnumWarpAdapter() })
}

pub(crate) fn is_context_alive(ctx: &SharedD3d12Context) -> bool {
    unsafe { ctx.device.GetDeviceRemovedReason() }.is_ok()
}

pub(crate) fn acquire_context_slot(
    slot: &mut Option<Arc<SharedD3d12Context>>,
    is_alive: &mut dyn FnMut(&SharedD3d12Context) -> bool,
    init: &mut dyn FnMut() -> Result<Arc<SharedD3d12Context>, RenderError>,
) -> Result<Arc<SharedD3d12Context>, RenderError> {
    if let Some(ctx) = slot.as_ref() {
        if is_alive(ctx) {
            return Ok(Arc::clone(ctx));
        }
        *slot = None;
    }
    let ctx = init()?;
    *slot = Some(Arc::clone(&ctx));
    Ok(ctx)
}

pub(crate) fn evict_shared_context(ctx: &Arc<SharedD3d12Context>) {
    let mut guard = SHARED_CONTEXTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for slot in guard.iter_mut() {
        if let Some(cached) = slot.as_ref()
            && Arc::ptr_eq(cached, ctx)
        {
            *slot = None;
        }
    }
}

pub(crate) fn acquire_shared_context_direct(
    mode: BackendMode,
) -> Result<Arc<SharedD3d12Context>, RenderError> {
    let slot = mode as usize;
    let mut guard = SHARED_CONTEXTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    acquire_context_slot(&mut guard[slot], &mut is_context_alive, &mut || {
        create_context_with(mode, &mut open_system_device)
    })
}

pub(crate) fn acquire_shared_context(
    mode: BackendMode,
) -> Result<Arc<SharedD3d12Context>, RenderError> {
    if mode == BackendMode::Auto {
        join_bootstrap_if_running();
    }
    acquire_shared_context_direct(mode)
}
