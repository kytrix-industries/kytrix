use std::{
    ffi::c_void,
    mem::size_of,
    sync::{Arc, Mutex},
};

use windows::{
    Win32::Graphics::{
        Direct3D::D3D_FEATURE_LEVEL_12_0,
        Direct3D12::{
            D3D_SHADER_MODEL, D3D_SHADER_MODEL_6_6, D3D12_COMMAND_LIST_TYPE_DIRECT,
            D3D12_COMMAND_QUEUE_DESC, D3D12_COMMAND_QUEUE_FLAG_NONE,
            D3D12_COMMAND_QUEUE_PRIORITY_NORMAL, D3D12_FEATURE_D3D12_OPTIONS,
            D3D12_FEATURE_DATA_D3D12_OPTIONS, D3D12_FEATURE_DATA_SHADER_MODEL,
            D3D12_FEATURE_SHADER_MODEL, D3D12_RESOURCE_BINDING_TIER, D3D12_RESOURCE_BINDING_TIER_3,
            D3D12CreateDevice, ID3D12CommandQueue, ID3D12Device, ID3D12PipelineState,
            ID3D12RootSignature,
        },
        Dxgi::{
            CreateDXGIFactory2, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_CREATE_FACTORY_FLAGS,
            DXGI_FEATURE_PRESENT_ALLOW_TEARING, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE,
            IDXGIAdapter1, IDXGIFactory5, IDXGIFactory6,
        },
    },
    core::{BOOL, Interface},
};

use crate::{
    error::RenderError,
    render::{
        capacity::{BackendMode, select_adapter_mode},
        d3d12::pipeline::{create_all_pipelines, create_universal_root_signature},
    },
};

pub(crate) struct SharedD3d12Context {
    pub factory: IDXGIFactory6,
    pub device: ID3D12Device,
    pub queue: ID3D12CommandQueue,
    pub root_sig: ID3D12RootSignature,
    pub psos: [ID3D12PipelineState; 8],
    pub backend_label: &'static str,
    pub allow_tearing: bool,
    pub timestamp_freq: u64,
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

fn try_open_d3d12_device(adapter: &IDXGIAdapter1) -> Option<ID3D12Device> {
    open_d3d12_device_with(&mut || {
        let mut dev: Option<ID3D12Device> = None;
        unsafe { D3D12CreateDevice(adapter, D3D_FEATURE_LEVEL_12_0, &mut dev) }.map(|()| dev)
    })
}

fn probe_allow_tearing(factory: &IDXGIFactory6) -> bool {
    let f5: IDXGIFactory5 = factory.cast().expect("dxgi factory5");
    let mut allow = BOOL(0);
    let ok = unsafe {
        f5.CheckFeatureSupport(
            DXGI_FEATURE_PRESENT_ALLOW_TEARING,
            (&raw mut allow).cast::<c_void>(),
            size_of::<BOOL>() as u32,
        )
    }
    .is_ok();
    ok && allow.as_bool()
}

pub(crate) fn create_context_with(
    mode: BackendMode,
    make_device: &mut dyn FnMut(&IDXGIFactory6, bool) -> Result<ID3D12Device, RenderError>,
) -> Result<Arc<SharedD3d12Context>, RenderError> {
    let factory: IDXGIFactory6 =
        unsafe { CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)) }.expect("create dxgi factory");
    let (device, is_warp) = select_adapter_mode(mode, |use_warp| {
        make_device(&factory, use_warp).map(|d| (d, use_warp))
    })?;
    let queue_desc = D3D12_COMMAND_QUEUE_DESC {
        Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
        Priority: D3D12_COMMAND_QUEUE_PRIORITY_NORMAL.0,
        Flags: D3D12_COMMAND_QUEUE_FLAG_NONE,
        NodeMask: 0,
    };
    let queue: ID3D12CommandQueue =
        unsafe { device.CreateCommandQueue(&queue_desc) }.expect("create direct command queue");
    let timestamp_freq = unsafe { queue.GetTimestampFrequency() }.unwrap_or(0);
    let root_sig = create_universal_root_signature(&device);
    let psos = create_all_pipelines(&device, &root_sig);
    let allow_tearing = probe_allow_tearing(&factory);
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
        allow_tearing,
        timestamp_freq,
    }))
}

pub(crate) fn enum_adapter_with_flag(
    factory: &IDXGIFactory6,
    idx: u32,
) -> windows::core::Result<(IDXGIAdapter1, bool)> {
    let adapter: IDXGIAdapter1 =
        unsafe { factory.EnumAdapterByGpuPreference(idx, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE) }?;
    let desc = unsafe { adapter.GetDesc1() }.expect("dxgi adapter desc");
    let sw = (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0;
    Ok((adapter, sw))
}

fn open_system_device(
    factory: &IDXGIFactory6,
    use_warp: bool,
) -> Result<ID3D12Device, RenderError> {
    if use_warp {
        let adapter: IDXGIAdapter1 = unsafe { factory.EnumWarpAdapter() }.expect("warp adapter");
        try_open_d3d12_device(&adapter).ok_or(RenderError::NoAdapter)
    } else {
        find_first_hardware_adapter(
            &mut |idx| enum_adapter_with_flag(factory, idx),
            &mut try_open_d3d12_device,
        )
        .ok_or(RenderError::NoAdapter)
    }
}

pub(crate) fn acquire_context_slot(
    slot: &mut Option<Arc<SharedD3d12Context>>,
    init: &mut dyn FnMut() -> Result<Arc<SharedD3d12Context>, RenderError>,
) -> Result<Arc<SharedD3d12Context>, RenderError> {
    if let Some(ctx) = slot.as_ref() {
        return Ok(Arc::clone(ctx));
    }
    let ctx = init()?;
    *slot = Some(Arc::clone(&ctx));
    Ok(ctx)
}

pub(crate) fn acquire_shared_context(
    mode: BackendMode,
) -> Result<Arc<SharedD3d12Context>, RenderError> {
    let slot = mode as usize;
    let mut guard = SHARED_CONTEXTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    acquire_context_slot(&mut guard[slot], &mut || {
        create_context_with(mode, &mut open_system_device)
    })
}
