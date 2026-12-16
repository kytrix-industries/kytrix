use std::{
    sync::{Arc, Mutex},
    thread::{self, JoinHandle},
};

use windows::Win32::{
    Graphics::Direct3D12::{D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST},
    System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL},
};

use crate::{
    error::RenderError,
    render::{
        capacity::BackendMode,
        d3d12::{
            device::{SharedD3d12Context, acquire_shared_context_direct},
            memory::{
                DescriptorTable, FrameRing, GpuMemoryTracker, SceneGpuBuffers, TrackedResource,
                create_committed_texture2d, fallback_rgba8_format,
            },
        },
    },
};

pub(crate) struct PrewarmedRendererParts {
    pub ctx: Arc<SharedD3d12Context>,
    pub tracker: Arc<GpuMemoryTracker>,
    pub descriptors: DescriptorTable,
    pub ring: FrameRing,
    pub scene_bufs: SceneGpuBuffers,
    pub fallback_tex: (TrackedResource, u32),
}

unsafe impl Send for PrewarmedRendererParts {}

impl PrewarmedRendererParts {
    pub(crate) fn build(ctx: Arc<SharedD3d12Context>) -> Result<Self, RenderError> {
        let tracker = Arc::new(GpuMemoryTracker::default());
        Self::build_with(
            ctx,
            tracker,
            &mut |d| DescriptorTable::new(d),
            &mut |d, tr| FrameRing::new(d, tr),
            &mut |d, tr| {
                create_committed_texture2d(
                    d,
                    tr,
                    1,
                    1,
                    fallback_rgba8_format(),
                    D3D12_RESOURCE_FLAG_NONE,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    None,
                )
            },
            &mut |d, tr, desc| SceneGpuBuffers::new(d, tr, desc),
            &mut |desc| desc.alloc_persistent_srv(0),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn build_with(
        ctx: Arc<SharedD3d12Context>,
        tracker: Arc<GpuMemoryTracker>,
        make_desc: &mut dyn FnMut(
            &windows::Win32::Graphics::Direct3D12::ID3D12Device,
        ) -> Result<DescriptorTable, RenderError>,
        make_ring: &mut dyn FnMut(
            &windows::Win32::Graphics::Direct3D12::ID3D12Device,
            &Arc<GpuMemoryTracker>,
        ) -> Result<FrameRing, RenderError>,
        make_fb: &mut dyn FnMut(
            &windows::Win32::Graphics::Direct3D12::ID3D12Device,
            &Arc<GpuMemoryTracker>,
        ) -> Result<TrackedResource, RenderError>,
        make_scene: &mut dyn FnMut(
            &windows::Win32::Graphics::Direct3D12::ID3D12Device,
            &Arc<GpuMemoryTracker>,
            &mut DescriptorTable,
        ) -> Result<SceneGpuBuffers, RenderError>,
        alloc_fb_srv: &mut dyn FnMut(&mut DescriptorTable) -> Result<u32, RenderError>,
    ) -> Result<Self, RenderError> {
        let mut descriptors = make_desc(&ctx.device)?;
        let ring = make_ring(&ctx.device, &tracker)?;
        let fb_tex = make_fb(&ctx.device, &tracker)?;
        let scene_bufs = make_scene(&ctx.device, &tracker, &mut descriptors)?;
        let fb_srv = alloc_fb_srv(&mut descriptors)?;
        descriptors.write_tex2d_srv(
            &ctx.device,
            fb_srv,
            &fb_tex.resource,
            fallback_rgba8_format(),
        );
        Ok(Self {
            ctx,
            tracker,
            descriptors,
            ring,
            scene_bufs,
            fallback_tex: (fb_tex, fb_srv),
        })
    }
}

struct BootstrapState {
    in_flight: Option<JoinHandle<()>>,
    parts: Option<PrewarmedRendererParts>,
}

static BOOTSTRAP: Mutex<BootstrapState> = Mutex::new(BootstrapState {
    in_flight: None,
    parts: None,
});

pub(crate) fn prewarm_with(
    acquire_ctx: fn() -> Result<Arc<SharedD3d12Context>, RenderError>,
) -> bool {
    let mut guard = BOOTSTRAP
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if guard.in_flight.is_some() || guard.parts.is_some() {
        return false;
    }
    let handle = thread::Builder::new()
        .name(String::from("kytrix-d3d12-bootstrap"))
        .spawn(move || {
            unsafe {
                let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
            }
            if let Ok(ctx) = acquire_ctx()
                && let Ok(parts) = PrewarmedRendererParts::build(ctx)
            {
                let mut g = BOOTSTRAP
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                g.parts = Some(parts);
            }
        })
        .expect("spawn d3d12 bootstrap thread");
    guard.in_flight = Some(handle);
    true
}

pub(crate) fn prewarm_default_d3d12() {
    let _ = prewarm_with(|| acquire_shared_context_direct(BackendMode::Auto));
}

pub(crate) fn join_bootstrap_if_running() {
    let handle = {
        let mut guard = BOOTSTRAP
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.in_flight.take()
    };
    if let Some(h) = handle {
        let _ = h.join();
    }
}

pub(crate) fn take_prewarmed_parts(
    ctx: &Arc<SharedD3d12Context>,
) -> Option<PrewarmedRendererParts> {
    join_bootstrap_if_running();
    let mut guard = BOOTSTRAP
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if guard
        .parts
        .as_ref()
        .is_some_and(|p| Arc::ptr_eq(&p.ctx, ctx))
    {
        guard.parts.take()
    } else {
        None
    }
}
