use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_core_foundation::{CFRetained, CGSize};
use objc2_core_graphics::{CGColorSpace, kCGColorSpaceSRGB};
use objc2_metal::{MTLCommandBuffer, MTLDrawable, MTLPixelFormat, MTLTexture};
use objc2_quartz_core::{CAMetalDrawable, CAMetalLayer};
use parking_lot::Mutex;

use crate::{
    error::RenderError,
    render::{
        capacity::surface_err,
        metal::{device::SharedMetalContext, memory::MAX_SURFACE_DIM},
    },
};

pub(crate) struct QueuedMetalDrawable {
    pub drawable: Retained<ProtocolObject<dyn CAMetalDrawable>>,
    pub target_presentation_s: f64,
}

unsafe impl Send for QueuedMetalDrawable {}
unsafe impl Sync for QueuedMetalDrawable {}

pub(crate) struct DisplayLinkDrawableSlot {
    attached: AtomicBool,
    inner: Mutex<Option<QueuedMetalDrawable>>,
}

impl DisplayLinkDrawableSlot {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            attached: AtomicBool::new(false),
            inner: Mutex::new(None),
        })
    }

    pub(crate) fn set_attached(&self, attached: bool) {
        self.attached.store(attached, Ordering::Release);
    }

    pub(crate) fn is_attached(&self) -> bool {
        self.attached.load(Ordering::Acquire)
    }

    pub(crate) fn store(
        &self,
        drawable: Retained<ProtocolObject<dyn CAMetalDrawable>>,
        target_presentation_s: f64,
    ) {
        *self.inner.lock() = Some(QueuedMetalDrawable {
            drawable,
            target_presentation_s,
        });
    }

    pub(crate) fn take(&self) -> Option<QueuedMetalDrawable> {
        self.inner.lock().take()
    }

    pub(crate) fn clear(&self) {
        *self.inner.lock() = None;
    }

    pub(crate) fn has_pending(&self) -> bool {
        self.inner.lock().is_some()
    }

    pub(crate) fn target_presentation_s(&self) -> Option<f64> {
        self.inner.lock().as_ref().map(|d| d.target_presentation_s)
    }
}

pub(crate) struct MetalPresenter {
    layer: Retained<CAMetalLayer>,
    display_link_slot: Option<Arc<DisplayLinkDrawableSlot>>,
    active: (u32, u32),
    in_modal_loop: bool,
    framebuffer_only: bool,
    current_drawable: Option<QueuedMetalDrawable>,
    resize_buffers_count: u64,
}

unsafe impl Send for MetalPresenter {}

impl MetalPresenter {
    pub(crate) fn new(
        ctx: &SharedMetalContext,
        layer: Retained<CAMetalLayer>,
        width: u32,
        height: u32,
        scale: f32,
        display_link_slot: Option<Arc<DisplayLinkDrawableSlot>>,
    ) -> Result<Self, RenderError> {
        Self::new_with_colorspace(
            ctx,
            layer,
            width,
            height,
            scale,
            display_link_slot,
            &mut || CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB })),
        )
    }

    pub(crate) fn new_with_colorspace(
        ctx: &SharedMetalContext,
        layer: Retained<CAMetalLayer>,
        width: u32,
        height: u32,
        scale: f32,
        display_link_slot: Option<Arc<DisplayLinkDrawableSlot>>,
        make_cs: &mut dyn FnMut() -> Option<CFRetained<CGColorSpace>>,
    ) -> Result<Self, RenderError> {
        let active = (
            width.clamp(1, MAX_SURFACE_DIM),
            height.clamp(1, MAX_SURFACE_DIM),
        );
        Self::new_with(layer, active, display_link_slot, &mut |l| {
            l.setDevice(Some(&ctx.device));
            l.setPixelFormat(MTLPixelFormat::BGRA8Unorm_sRGB);
            let cs = make_cs().ok_or_else(|| surface_err("failed to create sRGB CGColorSpace"))?;
            l.setColorspace(Some(&cs));
            if l.maximumDrawableCount() != 3 {
                l.setMaximumDrawableCount(3);
            }
            l.setDisplaySyncEnabled(true);
            l.setFramebufferOnly(true);
            l.setPresentsWithTransaction(false);
            l.setContentsScale(f64::from(scale.max(1.0)));
            l.setDrawableSize(CGSize::new(f64::from(active.0), f64::from(active.1)));
            Ok(())
        })
    }

    pub(crate) fn new_with(
        layer: Retained<CAMetalLayer>,
        active: (u32, u32),
        display_link_slot: Option<Arc<DisplayLinkDrawableSlot>>,
        configure: &mut dyn FnMut(&CAMetalLayer) -> Result<(), RenderError>,
    ) -> Result<Self, RenderError> {
        configure(&layer)?;
        Ok(Self {
            layer,
            display_link_slot,
            active,
            in_modal_loop: false,
            framebuffer_only: true,
            current_drawable: None,
            resize_buffers_count: 0,
        })
    }

    pub(crate) fn active_dimensions(&self) -> (u32, u32) {
        self.active
    }

    pub(crate) fn will_reconfigure_on_resize(&self, width: u32, height: u32) -> bool {
        let next = (
            width.clamp(1, MAX_SURFACE_DIM),
            height.clamp(1, MAX_SURFACE_DIM),
        );
        next != self.active
    }

    pub(crate) fn set_in_modal_loop(&mut self, in_modal: bool) {
        if self.in_modal_loop != in_modal {
            self.in_modal_loop = in_modal;
            self.layer.setPresentsWithTransaction(in_modal);
        }
    }

    pub(crate) fn set_needs_backdrop_read(&mut self, needs_read: bool) {
        let fb_only = !needs_read;
        if self.framebuffer_only != fb_only {
            self.framebuffer_only = fb_only;
            self.layer.setFramebufferOnly(fb_only);
        }
    }

    pub(crate) fn resize(&mut self, width: u32, height: u32) -> bool {
        let next = (
            width.clamp(1, MAX_SURFACE_DIM),
            height.clamp(1, MAX_SURFACE_DIM),
        );
        if next != self.active {
            self.active = next;
            self.layer
                .setDrawableSize(CGSize::new(f64::from(next.0), f64::from(next.1)));
            if let Some(slot) = &self.display_link_slot {
                slot.clear();
            }
            self.resize_buffers_count += 1;
            true
        } else {
            false
        }
    }

    pub(crate) fn acquire_with(
        &mut self,
        next_drawable: &mut dyn FnMut(
            &CAMetalLayer,
        )
            -> Option<Retained<ProtocolObject<dyn CAMetalDrawable>>>,
    ) -> Option<Retained<ProtocolObject<dyn MTLTexture>>> {
        if let Some(slot) = &self.display_link_slot {
            if let Some(queued) = slot.take() {
                let tex = queued.drawable.texture();
                let size_ok =
                    tex.width() == self.active.0 as usize && tex.height() == self.active.1 as usize;
                let usage_ok = self.framebuffer_only || !tex.isFramebufferOnly();
                if size_ok && usage_ok {
                    self.current_drawable = Some(queued);
                    return Some(tex);
                }
            }
            if slot.is_attached() {
                return None;
            }
        }
        let drawable = next_drawable(&self.layer)?;
        let tex = drawable.texture();
        self.current_drawable = Some(QueuedMetalDrawable {
            drawable,
            target_presentation_s: 0.0,
        });
        Some(tex)
    }

    pub(crate) fn acquire(&mut self) -> Option<Retained<ProtocolObject<dyn MTLTexture>>> {
        self.acquire_with(&mut |l| l.nextDrawable())
    }

    pub(crate) fn commit_and_present(&mut self, cmd_buf: &ProtocolObject<dyn MTLCommandBuffer>) {
        let queued = self.current_drawable.take();
        commit_and_present_with(
            self.in_modal_loop,
            queued,
            &mut || cmd_buf.commit(),
            &mut || cmd_buf.waitUntilScheduled(),
            &mut |drawable| {
                let mtl_drawable: &ProtocolObject<dyn MTLDrawable> =
                    ProtocolObject::from_ref(drawable);
                cmd_buf.presentDrawable(mtl_drawable);
            },
            &mut |drawable| {
                let mtl_drawable: &ProtocolObject<dyn MTLDrawable> =
                    ProtocolObject::from_ref(drawable);
                mtl_drawable.present();
            },
        );
    }

    pub(crate) fn resize_buffers_count(&self) -> u64 {
        self.resize_buffers_count
    }

    pub(crate) fn current_max_latency(&self) -> u32 {
        if self.in_modal_loop { 2 } else { 1 }
    }
}

pub(crate) fn commit_and_present_with(
    in_modal_loop: bool,
    queued: Option<QueuedMetalDrawable>,
    commit: &mut dyn FnMut(),
    wait_scheduled: &mut dyn FnMut(),
    schedule_present: &mut dyn FnMut(&ProtocolObject<dyn CAMetalDrawable>),
    present_now: &mut dyn FnMut(&ProtocolObject<dyn CAMetalDrawable>),
) {
    match queued {
        Some(q) if in_modal_loop => {
            commit();
            wait_scheduled();
            present_now(&q.drawable);
        }
        Some(q) => {
            schedule_present(&q.drawable);
            commit();
        }
        None => {
            commit();
        }
    }
}
