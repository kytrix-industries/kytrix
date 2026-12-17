use std::sync::{Arc, Mutex};

use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_metal::{
    MTLCommandQueue, MTLCopyAllDevices, MTLCreateSystemDefaultDevice, MTLDevice,
    MTLSamplerAddressMode, MTLSamplerDescriptor, MTLSamplerMinMagFilter, MTLSamplerMipFilter,
    MTLSamplerState,
};

use crate::{
    error::RenderError,
    render::{
        capacity::{BackendMode, device_init_err, select_adapter_mode},
        metal::{
            bootstrap::join_bootstrap_if_running,
            pipeline::{PsoBank, create_pso_bank_with_cache, default_pso_cache_path},
        },
    },
};

pub(crate) struct SharedMetalContext {
    pub device: Retained<ProtocolObject<dyn MTLDevice>>,
    pub queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
    pub sampler: Retained<ProtocolObject<dyn MTLSamplerState>>,
    pub psos: PsoBank,
    pub backend_label: &'static str,
    pub has_unified_memory: bool,
}

unsafe impl Send for SharedMetalContext {}
unsafe impl Sync for SharedMetalContext {}

static SHARED_CONTEXTS: Mutex<[Option<Arc<SharedMetalContext>>; 3]> =
    Mutex::new([None, None, None]);

pub(crate) fn select_device_with<T: Clone>(
    devices: &[T],
    use_sw: bool,
    is_low_power: &mut dyn FnMut(&T) -> bool,
    is_headless: &mut dyn FnMut(&T) -> bool,
) -> Option<T> {
    if use_sw {
        devices
            .iter()
            .find(|d| is_low_power(d) || is_headless(d))
            .or_else(|| devices.first())
            .cloned()
    } else {
        devices
            .iter()
            .find(|d| !is_headless(d) && !is_low_power(d))
            .or_else(|| devices.iter().find(|d| !is_headless(d)))
            .or_else(|| devices.first())
            .cloned()
    }
}

pub(crate) fn select_device_from_list(
    devices: &[Retained<ProtocolObject<dyn MTLDevice>>],
    use_sw: bool,
) -> Option<Retained<ProtocolObject<dyn MTLDevice>>> {
    select_device_with(devices, use_sw, &mut |d| d.isLowPower(), &mut |d| {
        d.isHeadless()
    })
}

pub(crate) fn open_system_device_with(
    use_sw: bool,
    copy_all: &mut dyn FnMut() -> Vec<Retained<ProtocolObject<dyn MTLDevice>>>,
    sys_default: &mut dyn FnMut() -> Option<Retained<ProtocolObject<dyn MTLDevice>>>,
) -> Result<Retained<ProtocolObject<dyn MTLDevice>>, RenderError> {
    if !use_sw && let Some(def) = sys_default() {
        return Ok(def);
    }
    let all = copy_all();
    select_device_from_list(&all, use_sw)
        .or_else(sys_default)
        .ok_or(RenderError::NoAdapter)
}

fn open_system_device(
    use_sw: bool,
) -> Result<Retained<ProtocolObject<dyn MTLDevice>>, RenderError> {
    open_system_device_with(use_sw, &mut || MTLCopyAllDevices().to_vec(), &mut || {
        MTLCreateSystemDefaultDevice()
    })
}

pub(crate) fn create_linear_sampler_with(
    device: &ProtocolObject<dyn MTLDevice>,
    make_sampler: &mut dyn FnMut(
        &ProtocolObject<dyn MTLDevice>,
        &MTLSamplerDescriptor,
    ) -> Option<Retained<ProtocolObject<dyn MTLSamplerState>>>,
) -> Result<Retained<ProtocolObject<dyn MTLSamplerState>>, RenderError> {
    let desc = MTLSamplerDescriptor::new();
    desc.setMinFilter(MTLSamplerMinMagFilter::Linear);
    desc.setMagFilter(MTLSamplerMinMagFilter::Linear);
    desc.setMipFilter(MTLSamplerMipFilter::NotMipmapped);
    desc.setSAddressMode(MTLSamplerAddressMode::ClampToEdge);
    desc.setTAddressMode(MTLSamplerAddressMode::ClampToEdge);
    desc.setRAddressMode(MTLSamplerAddressMode::ClampToEdge);
    make_sampler(device, &desc)
        .ok_or_else(|| device_init_err("failed to create metal sampler state"))
}

pub(crate) fn create_linear_sampler(
    device: &ProtocolObject<dyn MTLDevice>,
) -> Result<Retained<ProtocolObject<dyn MTLSamplerState>>, RenderError> {
    create_linear_sampler_with(device, &mut |d, desc| d.newSamplerStateWithDescriptor(desc))
}

pub(crate) fn create_command_queue_with(
    device: &ProtocolObject<dyn MTLDevice>,
    make_queue: &mut dyn FnMut(
        &ProtocolObject<dyn MTLDevice>,
    ) -> Option<Retained<ProtocolObject<dyn MTLCommandQueue>>>,
) -> Result<Retained<ProtocolObject<dyn MTLCommandQueue>>, RenderError> {
    make_queue(device).ok_or_else(|| device_init_err("failed to create metal command queue"))
}

pub(crate) fn create_context_with(
    mode: BackendMode,
    make_device: &mut dyn FnMut(
        bool,
    )
        -> Result<Retained<ProtocolObject<dyn MTLDevice>>, RenderError>,
) -> Result<Arc<SharedMetalContext>, RenderError> {
    create_context_with_ops(
        mode,
        make_device,
        &mut |dev| create_command_queue_with(dev, &mut |d| d.newCommandQueue()),
        &mut create_linear_sampler,
        &mut |dev, gpu_name, use_sw| {
            let cache_path = (!use_sw)
                .then(|| default_pso_cache_path(gpu_name))
                .flatten();
            create_pso_bank_with_cache(dev, cache_path)
        },
    )
}

pub(crate) fn create_context_with_ops(
    mode: BackendMode,
    make_device: &mut dyn FnMut(
        bool,
    )
        -> Result<Retained<ProtocolObject<dyn MTLDevice>>, RenderError>,
    make_queue: &mut dyn FnMut(
        &ProtocolObject<dyn MTLDevice>,
    ) -> Result<
        Retained<ProtocolObject<dyn MTLCommandQueue>>,
        RenderError,
    >,
    make_sampler: &mut dyn FnMut(
        &ProtocolObject<dyn MTLDevice>,
    ) -> Result<
        Retained<ProtocolObject<dyn MTLSamplerState>>,
        RenderError,
    >,
    make_psos: &mut dyn FnMut(
        &Retained<ProtocolObject<dyn MTLDevice>>,
        &str,
        bool,
    ) -> Result<PsoBank, RenderError>,
) -> Result<Arc<SharedMetalContext>, RenderError> {
    let (device, use_sw) = select_adapter_mode(mode, |sw| make_device(sw).map(|d| (d, sw)))?;
    let gpu_name = device.name().to_string();
    let has_unified_memory = device.hasUnifiedMemory();
    let queue = make_queue(&device)?;
    let sampler = make_sampler(&device)?;
    let psos = make_psos(&device, &gpu_name, use_sw)?;
    let backend_label = if use_sw {
        "Metal(Software)"
    } else {
        "Metal(Hardware)"
    };
    Ok(Arc::new(SharedMetalContext {
        device,
        queue,
        sampler,
        psos,
        backend_label,
        has_unified_memory,
    }))
}

pub(crate) fn is_context_alive(_ctx: &SharedMetalContext) -> bool {
    true
}

pub(crate) fn acquire_context_slot(
    slot: &mut Option<Arc<SharedMetalContext>>,
    is_alive: &mut dyn FnMut(&SharedMetalContext) -> bool,
    init: &mut dyn FnMut() -> Result<Arc<SharedMetalContext>, RenderError>,
) -> Result<Arc<SharedMetalContext>, RenderError> {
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

#[allow(dead_code)]
pub(crate) fn evict_shared_context(ctx: &Arc<SharedMetalContext>) {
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
) -> Result<Arc<SharedMetalContext>, RenderError> {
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
) -> Result<Arc<SharedMetalContext>, RenderError> {
    if mode == BackendMode::Auto {
        join_bootstrap_if_running();
    }
    acquire_shared_context_direct(mode)
}
