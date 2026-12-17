use std::{
    sync::{Arc, Mutex},
    thread::{self, JoinHandle},
};

use objc2_metal::{MTLDevice, MTLTextureUsage};

use crate::{
    error::RenderError,
    render::{
        capacity::BackendMode,
        metal::{
            device::{SharedMetalContext, acquire_shared_context_direct},
            memory::{
                FrameRing, GpuMemoryTracker, SceneGpuBuffers, TrackedTexture,
                create_private_texture2d, fallback_rgba8_format,
            },
        },
    },
};

pub(crate) struct PrewarmedRendererParts {
    pub ctx: Arc<SharedMetalContext>,
    pub tracker: Arc<GpuMemoryTracker>,
    pub ring: FrameRing,
    pub scene_bufs: SceneGpuBuffers,
    pub fallback_tex: TrackedTexture,
}

unsafe impl Send for PrewarmedRendererParts {}

impl PrewarmedRendererParts {
    pub(crate) fn build(ctx: Arc<SharedMetalContext>) -> Result<Self, RenderError> {
        let tracker = Arc::new(GpuMemoryTracker::default());
        Self::build_with(
            ctx,
            tracker,
            &mut |d, tr| FrameRing::new(d, tr),
            &mut |d, tr| {
                create_private_texture2d(
                    d,
                    tr,
                    1,
                    1,
                    fallback_rgba8_format(),
                    MTLTextureUsage::ShaderRead,
                )
            },
            &mut |d, tr, uma| SceneGpuBuffers::new(d, tr, uma),
        )
    }

    pub(crate) fn build_with(
        ctx: Arc<SharedMetalContext>,
        tracker: Arc<GpuMemoryTracker>,
        make_ring: &mut dyn FnMut(
            &objc2::runtime::ProtocolObject<dyn MTLDevice>,
            &Arc<GpuMemoryTracker>,
        ) -> Result<FrameRing, RenderError>,
        make_fb: &mut dyn FnMut(
            &objc2::runtime::ProtocolObject<dyn MTLDevice>,
            &Arc<GpuMemoryTracker>,
        ) -> Result<TrackedTexture, RenderError>,
        make_scene: &mut dyn FnMut(
            &objc2::runtime::ProtocolObject<dyn MTLDevice>,
            &Arc<GpuMemoryTracker>,
            bool,
        ) -> Result<SceneGpuBuffers, RenderError>,
    ) -> Result<Self, RenderError> {
        let ring = make_ring(&ctx.device, &tracker)?;
        let fallback_tex = make_fb(&ctx.device, &tracker)?;
        let scene_bufs = make_scene(&ctx.device, &tracker, ctx.has_unified_memory)?;
        Ok(Self {
            ctx,
            tracker,
            ring,
            scene_bufs,
            fallback_tex,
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
    acquire_ctx: fn() -> Result<Arc<SharedMetalContext>, RenderError>,
) -> bool {
    let mut guard = BOOTSTRAP
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if guard.in_flight.is_some() || guard.parts.is_some() {
        return false;
    }
    let handle = thread::Builder::new()
        .name(String::from("kytrix-metal-bootstrap"))
        .spawn(move || {
            if let Ok(ctx) = acquire_ctx()
                && let Ok(parts) = PrewarmedRendererParts::build(ctx)
            {
                let mut g = BOOTSTRAP
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                g.parts = Some(parts);
            }
        })
        .expect("spawn metal bootstrap thread");
    guard.in_flight = Some(handle);
    true
}

pub(crate) fn prewarm_default_metal() {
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
    ctx: &Arc<SharedMetalContext>,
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
