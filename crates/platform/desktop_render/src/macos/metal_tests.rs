use std::{
    ffi::c_void,
    path::PathBuf,
    ptr::NonNull,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use bytes::Bytes;
use etagere::{AtlasAllocator, size2};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_core_foundation::CGSize;
use objc2_metal::{
    MTLBuffer, MTLCommandBuffer, MTLCommandQueue, MTLDevice, MTLPixelFormat, MTLResourceOptions,
    MTLTextureUsage,
};
use objc2_quartz_core::{CAMetalDrawable, CAMetalLayer};

use crate::{
    capacity::{AUX_TARGET_QUANTUM, BackendMode, surface_err},
    color::srgb_u8_to_linear,
    error::RenderError,
    macos::{
        bootstrap::{
            PrewarmedRendererParts, join_bootstrap_if_running, prewarm_default_metal, prewarm_with,
            take_prewarmed_parts,
        },
        device::{
            SharedMetalContext, acquire_context_slot, acquire_shared_context,
            acquire_shared_context_direct, create_command_queue_with, create_context_with,
            create_context_with_ops, create_linear_sampler, create_linear_sampler_with,
            evict_shared_context, is_context_alive, open_system_device_with,
            select_device_from_list, select_device_with,
        },
        memory::{
            FrameRing, FrameUploadArena, GpuMemoryTracker, MAX_SURFACE_DIM, SceneBuffer,
            SceneGpuBuffers, TrackedBuffer, TrackedTexture, begin_frame_cmd_with,
            checked_tex_upload_layout, create_buffer, create_buffer_with, create_private_texture2d,
            create_shared_event_with, create_texture2d_with, fallback_rgba8_format,
            submit_cmd_buf_with,
        },
        perf::{
            EmptyAtlas, bench_metal_first_frame_with_readback_us,
            bench_metal_warm_binary_archive_init_us,
        },
        pipeline::{
            P_CHART, P_QUAD, PSO_COUNT, PsoBank, PsoSlotCell, SendObj, build_pipeline_descriptor,
            compile_indices_parallel_with, compile_library, compile_pso_from_descriptor,
            compile_tier_psos_with, compute_pso_cache_digest, create_all_pipelines_with,
            create_pso_bank_with_cache, create_pso_bank_with_ops, default_pso_cache_path,
            hex_digest, macos_build_version, open_or_create_binary_archive_with, pipeline_err,
            populate_and_serialize_binary_archive_with, pso_cache_path_from_home,
            serialize_binary_archive_atomic, serialize_binary_archive_atomic_with, tier_a_source,
            tier_b_source,
        },
        presenter::{
            MetalPresenter, QueuedMetalDrawable, RawDrawableTakeFn, commit_and_present_with,
        },
        renderer::{MetalRenderer, backdrop_world_rect, expand_rect_over_backdrops},
    },
    packet::{
        AtlasDirtyRectRef, AtlasKind, AtlasPageRef, AtlasSource, BackdropBlurItem, ChartDrawItem,
        DecodedImage, EffectQuad, FramePacket, GpuAmbientBackdrop, GpuBrandLoader, GpuChartGlow,
        GpuChartVertex, GpuClipEntry, GpuMotionSlot, RenderBatch, RenderDamage, ResourceId,
        TessellatedChart, TexQuad, TexSource,
    },
};

const DARK_CANVAS_HEX: u32 = 0x111114;

fn hex_linear(hex: u32) -> [f32; 4] {
    [
        srgb_u8_to_linear(((hex >> 16) & 0xFF) as u8),
        srgb_u8_to_linear(((hex >> 8) & 0xFF) as u8),
        srgb_u8_to_linear((hex & 0xFF) as u8),
        1.0,
    ]
}

fn rgba8_premul_linear(r: u8, g: u8, b: u8, a: u8) -> [f32; 4] {
    let af = a as f32 / 255.0;
    [
        srgb_u8_to_linear(r) * af,
        srgb_u8_to_linear(g) * af,
        srgb_u8_to_linear(b) * af,
        af,
    ]
}

struct TestDrawableSlot {
    attached: Arc<AtomicBool>,
    inner: Mutex<Option<(usize, f64)>>,
}

impl Drop for TestDrawableSlot {
    fn drop(&mut self) {
        if let Some((ptr, _)) = self.inner.get_mut().unwrap().take() {
            drop(unsafe { Retained::from_raw(ptr as *mut ProtocolObject<dyn CAMetalDrawable>) });
        }
    }
}

impl TestDrawableSlot {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            attached: Arc::new(AtomicBool::new(false)),
            inner: Mutex::new(None),
        })
    }

    fn set_attached(&self, attached: bool) {
        self.attached.store(attached, Ordering::Release);
    }

    fn is_attached(&self) -> bool {
        self.attached.load(Ordering::Acquire)
    }

    fn store(&self, drawable: Retained<ProtocolObject<dyn CAMetalDrawable>>, target_s: f64) {
        let ptr = Retained::into_raw(drawable) as usize;
        if let Some((old_ptr, _)) = self.inner.lock().unwrap().replace((ptr, target_s)) {
            drop(unsafe {
                Retained::from_raw(old_ptr as *mut ProtocolObject<dyn CAMetalDrawable>)
            });
        }
    }

    fn has_pending(&self) -> bool {
        self.inner.lock().unwrap().is_some()
    }

    fn take_raw(&self) -> Option<(NonNull<c_void>, f64)> {
        let (ptr, t) = self.inner.lock().unwrap().take()?;
        NonNull::new(ptr as *mut c_void).map(|p| (p, t))
    }

    fn take_fn(self: &Arc<Self>) -> RawDrawableTakeFn {
        let s = Arc::clone(self);
        Arc::new(move || s.take_raw())
    }
}

struct TestAtlasPage {
    kind: AtlasKind,
    size: u16,
    used_height: u16,
    allocator: AtlasAllocator,
    epoch: u64,
    revision: u64,
    pixels: Vec<u8>,
}

struct TestDirtyRect {
    page: u16,
    epoch: u64,
    seq: u64,
    x: u16,
    y: u16,
    width: u16,
    height: u16,
    pixels: Vec<u8>,
}

struct TestAtlas {
    page_size: u16,
    max_pages: usize,
    pages: Vec<TestAtlasPage>,
    pending: Vec<TestDirtyRect>,
    next_seq: u64,
    min_seq: u64,
    next_epoch: u64,
}

impl TestAtlas {
    fn new(page_size: u16, max_pages: usize) -> Self {
        Self {
            page_size: page_size.max(4),
            max_pages: max_pages.max(1),
            pages: Vec::new(),
            pending: Vec::new(),
            next_seq: 0,
            min_seq: 0,
            next_epoch: 1,
        }
    }

    fn alloc_upload(
        &mut self,
        kind: AtlasKind,
        w: u16,
        h: u16,
        pixels: &[u8],
    ) -> Option<(u16, u16, u16, u16, u16)> {
        let bpp = kind.bytes_per_pixel();
        let (pw, ph) = (w.saturating_add(2), h.saturating_add(2));
        let sz = size2(pw as i32, ph as i32);
        let mut hit = None;
        for (i, p) in self.pages.iter_mut().enumerate() {
            if p.kind == kind
                && let Some(al) = p.allocator.allocate(sz)
            {
                hit = Some((i as u16, al.rectangle));
                break;
            }
        }
        let (page_idx, rect) = if let Some(h) = hit {
            h
        } else {
            let epoch = self.next_epoch;
            self.next_epoch += 1;
            let idx = if self.pages.len() < self.max_pages {
                let s = self.page_size;
                self.pages.push(TestAtlasPage {
                    kind,
                    size: s,
                    used_height: 0,
                    allocator: AtlasAllocator::new(size2(s as i32, s as i32)),
                    epoch,
                    revision: 0,
                    pixels: vec![0u8; s as usize * s as usize * bpp],
                });
                (self.pages.len() - 1) as u16
            } else {
                let p = &mut self.pages[0];
                p.kind = kind;
                p.used_height = 0;
                p.allocator.clear();
                p.pixels.resize(p.size as usize * p.size as usize * bpp, 0);
                p.pixels.fill(0);
                p.epoch = epoch;
                self.pending.retain(|u| u.page != 0);
                0
            };
            let al = self.pages[idx as usize].allocator.allocate(sz)?;
            (idx, al.rectangle)
        };
        let (x, y, sr, dr) = (
            rect.min.x as u16 + 1,
            rect.min.y as u16 + 1,
            w as usize * bpp,
            pw as usize * bpp,
        );
        let mut padded = vec![0u8; pw as usize * ph as usize * bpp];
        for row in 0..h as usize {
            let (so, doff) = (row * sr, (row + 1) * dr + bpp);
            padded[doff..doff + sr].copy_from_slice(&pixels[so..so + sr]);
        }
        let page = &mut self.pages[page_idx as usize];
        let stride = page.size as usize * bpp;
        for row in 0..ph as usize {
            let doff = ((y - 1) as usize + row) * stride + (x - 1) as usize * bpp;
            page.pixels[doff..doff + dr].copy_from_slice(&padded[row * dr..(row + 1) * dr]);
        }
        page.used_height = page.used_height.max((y - 1).saturating_add(ph));
        page.revision += 1;
        self.next_seq += 1;
        let epoch = page.epoch;
        self.pending.push(TestDirtyRect {
            page: page_idx,
            epoch,
            seq: self.next_seq,
            x: x - 1,
            y: y - 1,
            width: pw,
            height: ph,
            pixels: padded,
        });
        Some((page_idx, x, y, w, h))
    }

    fn drain_dirty_uploads(&mut self) {
        self.pending.clear();
        self.min_seq = self.next_seq;
    }
}

impl AtlasSource for TestAtlas {
    fn current_seq(&self) -> u64 {
        self.next_seq
    }

    fn page_size(&self) -> u16 {
        self.page_size
    }

    fn page_count(&self) -> usize {
        self.pages.len()
    }

    fn page_ref(&self, page: u16) -> Option<AtlasPageRef<'_>> {
        let p = self.pages.get(page as usize)?;
        Some(AtlasPageRef {
            kind: p.kind,
            size: p.size,
            epoch: p.epoch,
            revision: p.revision,
            pixels: &p.pixels,
        })
    }

    fn page_used_height(&self, page: u16) -> Option<u16> {
        self.pages.get(page as usize).map(|p| p.used_height)
    }

    fn for_each_dirty_rect_since(
        &self,
        after_seq: u64,
        f: &mut dyn FnMut(AtlasDirtyRectRef<'_>),
    ) -> Option<()> {
        if after_seq >= self.next_seq {
            return Some(());
        }
        if after_seq < self.min_seq {
            return None;
        }
        for d in &self.pending {
            if d.seq > after_seq {
                f(AtlasDirtyRectRef {
                    page: d.page,
                    epoch: d.epoch,
                    x: d.x,
                    y: d.y,
                    width: d.width,
                    height: d.height,
                    pixels: &d.pixels,
                });
            }
        }
        Some(())
    }
}

#[derive(Clone, Default)]
struct TestScene {
    generation: u64,
    viewport_px: [u32; 2],
    clear_color_linear: [f32; 4],
    ambient_backdrop: Option<GpuAmbientBackdrop>,
    clips: Vec<GpuClipEntry>,
    quads: Vec<EffectQuad>,
    tex_quads: Vec<TexQuad>,
    charts: Vec<ChartDrawItem>,
    chart_glows: Vec<GpuChartGlow>,
    images: Vec<(ResourceId, Arc<DecodedImage>)>,
    backdrop_blurs: Vec<BackdropBlurItem>,
    brand_loaders: Vec<GpuBrandLoader>,
    items: Vec<RenderBatch>,
    motion_slots: Vec<GpuMotionSlot>,
    motion_affine_animated: Vec<bool>,
}

impl TestScene {
    fn reset(&mut self, vp: [u32; 2], clear_linear: [f32; 4]) {
        self.generation = self.generation.wrapping_add(1).max(1);
        self.viewport_px = [vp[0].max(1), vp[1].max(1)];
        self.clear_color_linear = clear_linear;
        self.ambient_backdrop = None;
        self.clips.clear();
        self.quads.clear();
        self.tex_quads.clear();
        self.charts.clear();
        self.chart_glows.clear();
        self.images.clear();
        self.backdrop_blurs.clear();
        self.brand_loaders.clear();
        self.items.clear();
        self.motion_slots.clear();
        self.motion_affine_animated.clear();
        self.motion_slots.push(GpuMotionSlot::IDENTITY);
        self.motion_affine_animated.push(false);
        self.clips.push(GpuClipEntry {
            rect: [
                0.0,
                0.0,
                self.viewport_px[0] as f32,
                self.viewport_px[1] as f32,
            ],
            parent: -1,
            ..Default::default()
        });
    }

    fn push_clip(&mut self, rect: [f32; 4], radii: [f32; 4], motion_id: u32) -> u32 {
        let id = self.clips.len() as u32;
        self.clips.push(GpuClipEntry {
            rect,
            radii,
            parent: 0,
            motion_id,
            pad: [0; 2],
        });
        id
    }

    fn push_motion(&mut self, slot: GpuMotionSlot, affine_anim: bool) -> u32 {
        if self.motion_slots.is_empty() {
            self.motion_slots.push(GpuMotionSlot::IDENTITY);
            self.motion_affine_animated.push(false);
        }
        let id = self.motion_slots.len() as u32;
        self.motion_slots.push(slot);
        self.motion_affine_animated.push(affine_anim);
        id
    }

    fn emit_quad(&mut self, q: EffectQuad) {
        let idx = self.quads.len() as u32;
        self.quads.push(q);
        if let Some(RenderBatch::Quads { start, count }) = self.items.last_mut()
            && *start + *count == idx
        {
            *count += 1;
        } else {
            self.items.push(RenderBatch::Quads {
                start: idx,
                count: 1,
            });
        }
    }

    fn emit_tex_quad(&mut self, q: TexQuad, source: TexSource) {
        let idx = self.tex_quads.len() as u32;
        self.tex_quads.push(q);
        if let Some(RenderBatch::TexQuads {
            start,
            count,
            source: s,
        }) = self.items.last_mut()
            && *start + *count == idx
            && *s == source
        {
            *count += 1;
        } else {
            self.items.push(RenderBatch::TexQuads {
                start: idx,
                count: 1,
                source,
            });
        }
    }

    fn emit_chart(&mut self, c: ChartDrawItem) {
        if !c.tess.is_empty() {
            self.items
                .push(RenderBatch::Chart(self.charts.len() as u32));
            self.charts.push(c);
        }
    }

    fn emit_chart_glow(&mut self, g: GpuChartGlow) {
        let idx = self.chart_glows.len() as u32;
        self.chart_glows.push(g);
        if let Some(RenderBatch::ChartGlows { start, count }) = self.items.last_mut()
            && *start + *count == idx
        {
            *count += 1;
        } else {
            self.items.push(RenderBatch::ChartGlows {
                start: idx,
                count: 1,
            });
        }
    }

    fn emit_backdrop_blur(&mut self, item: BackdropBlurItem) {
        self.items
            .push(RenderBatch::BackdropBlur(self.backdrop_blurs.len() as u32));
        self.backdrop_blurs.push(item);
    }

    fn emit_brand_loader(&mut self, item: GpuBrandLoader) {
        let idx = self.brand_loaders.len() as u32;
        self.brand_loaders.push(item);
        if let Some(RenderBatch::BrandLoaders { start, count }) = self.items.last_mut()
            && *start + *count == idx
        {
            *count += 1;
        } else {
            self.items.push(RenderBatch::BrandLoaders {
                start: idx,
                count: 1,
            });
        }
    }

    fn push_layer(&mut self, bounds: [f32; 4], opacity: f32, motion_id: u32) {
        self.items.push(RenderBatch::PushLayer {
            bounds,
            opacity,
            clip_id: 0,
            motion_id,
        });
    }

    fn pop_layer(&mut self) {
        self.items.push(RenderBatch::PopLayer);
    }

    fn packet(&self) -> FramePacket<'_> {
        FramePacket {
            viewport_px: self.viewport_px,
            clear_color_linear: self.clear_color_linear,
            generation: self.generation,
            ambient_backdrop: self.ambient_backdrop,
            clips: &self.clips,
            quads: &self.quads,
            tex_quads: &self.tex_quads,
            charts: &self.charts,
            chart_glows: &self.chart_glows,
            images: &self.images,
            backdrop_blurs: &self.backdrop_blurs,
            brand_loaders: &self.brand_loaders,
            items: &self.items,
            motion_slots: &self.motion_slots,
            motion_affine_animated: &self.motion_affine_animated,
            motion_generation: 0,
        }
    }
}

fn err_no_adapter<T>() -> Result<T, RenderError> {
    Err(RenderError::NoAdapter)
}

fn make_1x1_tex(
    d: &ProtocolObject<dyn MTLDevice>,
    t: &Arc<GpuMemoryTracker>,
) -> Result<TrackedTexture, RenderError> {
    create_private_texture2d(
        d,
        t,
        1,
        1,
        fallback_rgba8_format(),
        MTLTextureUsage::ShaderRead,
    )
}

fn make_ring_ctx(
    c: &Arc<SharedMetalContext>,
    t: &Arc<GpuMemoryTracker>,
) -> Result<FrameRing, RenderError> {
    FrameRing::new(&c.device, t)
}

fn make_tex_ctx(
    c: &Arc<SharedMetalContext>,
    t: &Arc<GpuMemoryTracker>,
) -> Result<TrackedTexture, RenderError> {
    make_1x1_tex(&c.device, t)
}

fn dummy_psos(
    _: &Retained<ProtocolObject<dyn MTLDevice>>,
    _: &str,
    _: bool,
) -> Result<PsoBank, RenderError> {
    Err(RenderError::NoAdapter)
}

fn dummy_pres_init(
    _: &Arc<SharedMetalContext>,
    _: &Arc<GpuMemoryTracker>,
) -> Result<(Option<MetalPresenter>, Option<(u32, u32, u32, u32)>), RenderError> {
    Err(RenderError::NoAdapter)
}

fn fail_acquire_ctx() -> Result<Arc<SharedMetalContext>, RenderError> {
    Err(RenderError::NoAdapter)
}

fn fail_frame_ring(
    _: &ProtocolObject<dyn MTLDevice>,
    _: &Arc<GpuMemoryTracker>,
) -> Result<FrameRing, RenderError> {
    Err(RenderError::NoAdapter)
}

fn fail_fallback_tex(
    _: &ProtocolObject<dyn MTLDevice>,
    _: &Arc<GpuMemoryTracker>,
) -> Result<TrackedTexture, RenderError> {
    Err(RenderError::NoAdapter)
}

fn fail_mem_pool(
    _: &objc2::runtime::ProtocolObject<dyn MTLDevice>,
    _: &Arc<GpuMemoryTracker>,
    _: bool,
) -> Result<SceneGpuBuffers, RenderError> {
    Err(RenderError::NoAdapter)
}

fn noop_cb(_: &objc2::runtime::ProtocolObject<dyn MTLCommandBuffer>) {}

fn acquire_shared_auto_fn() -> Result<Arc<SharedMetalContext>, RenderError> {
    acquire_shared_context(BackendMode::Auto)
}

#[test]
fn metal_bootstrap_prewarm_and_shared_context() {
    let _ = prewarm_with(fail_acquire_ctx);
    join_bootstrap_if_running();
    let _ = prewarm_with(acquire_shared_auto_fn);
    join_bootstrap_if_running();
    let ctx = acquire_shared_context(BackendMode::Auto).expect("metal ctx");
    let pre_layer = CAMetalLayer::new();
    let _ = MetalRenderer::new_for_layer_with_ctx(
        Ok(Arc::clone(&ctx)),
        pre_layer,
        64,
        64,
        1.0,
        None,
        None,
    )
    .expect("consume prewarmed");

    prewarm_default_metal();
    join_bootstrap_if_running();
    assert!(!prewarm_with(fail_acquire_ctx));

    assert!(is_context_alive(&ctx));
    let _ = PrewarmedRendererParts::build(Arc::clone(&ctx)).expect("build parts");
    let tr_boot = Arc::new(GpuMemoryTracker::default());
    assert!(
        PrewarmedRendererParts::build_with(
            Arc::clone(&ctx),
            Arc::clone(&tr_boot),
            &mut fail_frame_ring,
            &mut fail_fallback_tex,
            &mut fail_mem_pool,
        )
        .is_err()
    );
    assert!(
        PrewarmedRendererParts::build_with(
            Arc::clone(&ctx),
            Arc::clone(&tr_boot),
            &mut FrameRing::new,
            &mut fail_fallback_tex,
            &mut fail_mem_pool,
        )
        .is_err()
    );
    assert!(
        PrewarmedRendererParts::build_with(
            Arc::clone(&ctx),
            Arc::clone(&tr_boot),
            &mut FrameRing::new,
            &mut make_1x1_tex,
            &mut fail_mem_pool,
        )
        .is_err()
    );
    assert!(
        MetalRenderer::new_for_layer_with_ctx(
            Err(RenderError::NoAdapter),
            CAMetalLayer::new(),
            32,
            32,
            1.0,
            None,
            None,
        )
        .is_err()
    );
}

#[test]
fn metal_device_selection_samplers_and_context_eviction() {
    let ctx = acquire_shared_context(BackendMode::Auto).expect("metal ctx");

    assert!(select_device_from_list(&[], false).is_none());
    assert!(select_device_from_list(&[], true).is_none());
    let dev_slice = [Retained::clone(&ctx.device)];
    assert!(select_device_from_list(&dev_slice, false).is_some());
    assert!(select_device_from_list(&dev_slice, true).is_some());
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct SynthDev(u8, bool, bool);
    fn synth_lp(d: &SynthDev) -> bool {
        d.1
    }
    fn synth_hl(d: &SynthDev) -> bool {
        d.2
    }
    assert_eq!(
        select_device_with::<SynthDev>(&[], true, &mut synth_lp, &mut synth_hl),
        None
    );
    assert_eq!(
        select_device_with::<SynthDev>(&[], false, &mut synth_lp, &mut synth_hl),
        None
    );
    let sw_lp = [SynthDev(1, false, false), SynthDev(2, true, false)];
    assert_eq!(
        select_device_with(&sw_lp, true, &mut synth_lp, &mut synth_hl),
        Some(SynthDev(2, true, false))
    );
    let sw_hl = [SynthDev(1, false, false), SynthDev(2, false, true)];
    assert_eq!(
        select_device_with(&sw_hl, true, &mut synth_lp, &mut synth_hl),
        Some(SynthDev(2, false, true))
    );
    let sw_fb = [SynthDev(1, false, false)];
    assert_eq!(
        select_device_with(&sw_fb, true, &mut synth_lp, &mut synth_hl),
        Some(SynthDev(1, false, false))
    );
    let hw_best = [
        SynthDev(1, false, true),
        SynthDev(2, true, false),
        SynthDev(3, false, false),
    ];
    assert_eq!(
        select_device_with(&hw_best, false, &mut synth_lp, &mut synth_hl),
        Some(SynthDev(3, false, false))
    );
    let hw_lp = [SynthDev(1, false, true), SynthDev(2, true, false)];
    assert_eq!(
        select_device_with(&hw_lp, false, &mut synth_lp, &mut synth_hl),
        Some(SynthDev(2, true, false))
    );
    let hw_fb = [SynthDev(1, true, true)];
    assert_eq!(
        select_device_with(&hw_fb, false, &mut synth_lp, &mut synth_hl),
        Some(SynthDev(1, true, true))
    );
    assert!(open_system_device_with(false, &mut Vec::new, &mut || None).is_err());
    assert!(
        open_system_device_with(false, &mut Vec::new, &mut || Some(Retained::clone(
            &ctx.device
        )),)
        .is_ok()
    );
    assert!(
        open_system_device_with(
            false,
            &mut || vec![Retained::clone(&ctx.device)],
            &mut || None,
        )
        .is_ok()
    );
    assert!(
        open_system_device_with(
            true,
            &mut || vec![Retained::clone(&ctx.device)],
            &mut || None,
        )
        .is_ok()
    );
    assert!(
        open_system_device_with(true, &mut Vec::new, &mut || Some(Retained::clone(
            &ctx.device
        )))
        .is_ok()
    );
    assert!(create_linear_sampler(&ctx.device).is_ok());
    assert!(create_linear_sampler_with(&ctx.device, &mut |_, _| None).is_err());
    assert!(create_command_queue_with(&ctx.device, &mut |_| None).is_err());
    assert!(create_command_queue_with(&ctx.device, &mut |d| d.newCommandQueue()).is_ok());

    assert!(
        create_context_with(BackendMode::Hardware, &mut |_| Err(RenderError::NoAdapter)).is_err()
    );
    assert!(
        create_context_with_ops(
            BackendMode::Hardware,
            &mut |_| Ok(Retained::clone(&ctx.device)),
            &mut |_| err_no_adapter(),
            &mut create_linear_sampler,
            &mut dummy_psos,
        )
        .is_err()
    );
    assert!(
        create_context_with_ops(
            BackendMode::Hardware,
            &mut |_| Ok(Retained::clone(&ctx.device)),
            &mut |d| d.newCommandQueue().ok_or(RenderError::NoAdapter),
            &mut |_| err_no_adapter(),
            &mut dummy_psos,
        )
        .is_err()
    );
    assert!(
        create_context_with_ops(
            BackendMode::Hardware,
            &mut |_| Ok(Retained::clone(&ctx.device)),
            &mut |d| d.newCommandQueue().ok_or(RenderError::NoAdapter),
            &mut create_linear_sampler,
            &mut dummy_psos,
        )
        .is_err()
    );
    let sw_ctx = create_context_with(BackendMode::Software, &mut |_| {
        Ok(Retained::clone(&ctx.device))
    })
    .expect("sw ctx");
    assert_eq!(sw_ctx.backend_label, "Metal(Software)");

    let mut empty_slot: Option<Arc<SharedMetalContext>> = None;
    assert!(acquire_context_slot(&mut empty_slot, &mut |_| true, &mut err_no_adapter).is_err());
    let mut slot: Option<Arc<SharedMetalContext>> = None;
    let mut alive_calls = 0usize;
    let first = acquire_context_slot(&mut slot, &mut |_| true, &mut || Ok(Arc::clone(&ctx)))
        .expect("slot init");
    let second = acquire_context_slot(
        &mut slot,
        &mut |_| {
            alive_calls += 1;
            alive_calls == 1
        },
        &mut err_no_adapter,
    )
    .expect("slot hit");
    assert!(Arc::ptr_eq(&first, &second));
    let third = acquire_context_slot(&mut slot, &mut |_| false, &mut || Ok(Arc::clone(&sw_ctx)))
        .expect("slot replace");
    assert!(Arc::ptr_eq(&third, &sw_ctx));
    evict_shared_context(&ctx);
    let reacquired = acquire_shared_context_direct(BackendMode::Auto).expect("reacquire");
    evict_shared_context(&reacquired);
    let _ = acquire_shared_context(BackendMode::Auto).expect("auto after evict");
}

#[test]
fn metal_memory_arena_buffers_textures_and_frame_ring() {
    let ctx = acquire_shared_context(BackendMode::Auto).expect("metal ctx");

    let tr = Arc::new(GpuMemoryTracker::default());
    tr.set_fail_on_op(1);
    assert!(create_buffer_with(&tr, 64, &mut |_| None).is_err());
    assert!(create_buffer_with(&tr, 64, &mut |_| None).is_err());
    tr.set_fail_on_op(1);
    assert!(create_texture2d_with(&tr, &mut || None).is_err());
    assert!(create_texture2d_with(&tr, &mut || None).is_err());

    assert_eq!(AtlasKind::Mask.bytes_per_pixel(), 1);
    assert_eq!(AtlasKind::Color.bytes_per_pixel(), 4);
    assert!(checked_tex_upload_layout(0, 4, 4, 0).is_err());
    assert!(checked_tex_upload_layout(4, 0, 4, 0).is_err());
    assert!(checked_tex_upload_layout(4, 4, 0, 0).is_err());
    assert!(checked_tex_upload_layout(MAX_SURFACE_DIM + 1, 1, 4, 0).is_err());
    assert!(checked_tex_upload_layout(1, MAX_SURFACE_DIM + 1, 1, 0).is_err());
    assert!(checked_tex_upload_layout(2, 2, usize::MAX, 0).is_err());
    assert!(checked_tex_upload_layout(8, 1, 1 << 30, 0).is_err());
    assert!(checked_tex_upload_layout(2, 2, 4, 4).is_err());
    assert!(checked_tex_upload_layout(2, 2, 1, 16).is_err());
    assert_eq!(
        checked_tex_upload_layout(2, 2, 1, 4).unwrap(),
        (2, 256, 512)
    );
    assert_eq!(
        checked_tex_upload_layout(2, 2, 4, 16).unwrap(),
        (8, 256, 512)
    );

    let mut arena = FrameUploadArena::new(&ctx.device, &tr, 1024).expect("arena");
    let mut retired = Vec::new();
    let _ = arena
        .write_bytes(&ctx.device, &tr, &mut retired, 16, &[])
        .expect("empty write");
    let big_bytes = vec![7u8; (3 * 1024 * 1024) as usize];
    let _ = arena
        .write_bytes(&ctx.device, &tr, &mut retired, 16, &big_bytes)
        .expect("grow write");
    assert!(arena.realloc_count() >= 1);
    arena.reset();
    let _ = arena
        .reserve_structured::<[f32; 4]>(&ctx.device, &tr, &mut retired, 4)
        .expect("reserve");
    tr.set_fail_on_op(1);
    assert!(
        arena
            .write_bytes(&ctx.device, &tr, &mut retired, 16, &[1u8; 4])
            .is_err()
    );
    tr.set_fail_on_op(2);
    assert!(
        arena
            .write_bytes(
                &ctx.device,
                &tr,
                &mut retired,
                16,
                &vec![2u8; 8 * 1024 * 1024]
            )
            .is_err()
    );
    tr.set_fail_on_op(1);
    assert!(
        arena
            .reserve_structured::<[f32; 4]>(&ctx.device, &tr, &mut retired, 2)
            .is_err()
    );
    assert!(
        arena
            .alloc_tex_upload(&ctx.device, &tr, &mut retired, 0, 0, 4, &[])
            .is_err()
    );
    tr.set_fail_on_op(1);
    assert!(
        arena
            .alloc_tex_upload(&ctx.device, &tr, &mut retired, 1, 1, 4, &[0u8; 4])
            .is_err()
    );
    tr.set_fail_on_op(0);
    assert!(
        arena
            .alloc_tex_upload(&ctx.device, &tr, &mut retired, 2, 2, 1, &[0u8; 4])
            .is_ok()
    );
    drop(retired);

    tr.set_fail_on_op(1);
    assert!(SceneGpuBuffers::new(&ctx.device, &tr, false).is_err());
    tr.set_fail_on_op(0);

    for uma in [true, false] {
        tr.set_fail_on_op(1);
        assert!(SceneBuffer::new(&ctx.device, &tr, 128, uma).is_err());
        tr.set_fail_on_op(0);
        let mut sb = SceneBuffer::new(&ctx.device, &tr, 128, uma).expect("scene buf");
        let _ = sb.active_buffer();
        let mut copies = Vec::new();
        let mut ret = Vec::new();
        sb.upload_bytes(&ctx.device, &tr, 0, &mut arena, &mut ret, &mut copies, &[])
            .expect("empty upload");
        let grow = vec![3u8; 2048];
        tr.set_fail_on_op(1);
        assert!(
            sb.upload_bytes(
                &ctx.device,
                &tr,
                0,
                &mut arena,
                &mut ret,
                &mut copies,
                &grow,
            )
            .is_err()
        );
        if !uma {
            tr.set_fail_on_op(1);
            assert!(
                sb.upload_bytes(
                    &ctx.device,
                    &tr,
                    0,
                    &mut arena,
                    &mut ret,
                    &mut copies,
                    &[1u8; 64],
                )
                .is_err()
            );
        }
        tr.set_fail_on_op(0);
        sb.upload_bytes(
            &ctx.device,
            &tr,
            0,
            &mut arena,
            &mut ret,
            &mut copies,
            &grow,
        )
        .expect("grow upload");
        assert_eq!(copies.is_empty(), uma);
    }

    assert!(create_shared_event_with(&mut || None).is_err());
    tr.set_fail_on_op(1);
    assert!(FrameRing::new(&ctx.device, &tr).is_err());
    tr.set_fail_on_op(0);
    assert!(FrameRing::new_with(&ctx.device, &tr, &mut err_no_adapter).is_err());
    let mut ring = FrameRing::new(&ctx.device, &tr).expect("ring");
    assert_eq!(ring.allocator_count(), 3);
    assert_eq!(ring.completed_fence(), 0);
    assert!(ring.begin_frame_with(&mut || None).is_err());
    ring.set_test_faults(true, false);
    assert!(ring.begin_frame(&ctx.queue).is_err());
    ring.set_test_faults(false, true);
    let (_slot, cb) = ring.begin_frame(&ctx.queue).expect("begin");
    assert!(ring.end_and_submit(&cb, &mut noop_cb).is_err());
    ring.set_test_faults(false, false);
    let (_slot, cb2) = ring.begin_frame(&ctx.queue).expect("begin 2");
    let fv = ring
        .end_and_submit(&cb2, &mut |c| {
            noop_cb(c);
            c.commit();
        })
        .expect("submit");
    assert!(fv >= 1);
    ring.drain();
    assert!(ring.max_observed_in_flight() <= 3);
    assert!(ring.last_gpu_time_us() >= 0.0);
    assert!(begin_frame_cmd_with(&mut || Err(surface_err("fault"))).is_err());
    assert!(submit_cmd_buf_with(&mut || Err(surface_err("fault"))).is_err());
}

#[test]
fn metal_pipeline_cache_binary_archive_and_compile_errors() {
    let ctx = acquire_shared_context(BackendMode::Auto).expect("metal ctx");

    let _ = pipeline_err("detail");
    assert!(!tier_a_source().is_empty());
    assert!(!tier_b_source().is_empty());
    assert!(!macos_build_version().is_empty());
    let digest = compute_pso_cache_digest("gpu", "x86_64", "15");
    assert_eq!(hex_digest(&digest).len(), 64);
    assert!(pso_cache_path_from_home(None, &digest).is_none());
    assert!(pso_cache_path_from_home(Some(PathBuf::from("/tmp")), &digest).is_some());
    let _ = default_pso_cache_path("gpu");

    let tmp_dir = std::env::temp_dir().join(format!("kytrix-metal-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&tmp_dir).expect("create temp dir");
    let cache_file = tmp_dir.join("nested/pso_cache.metallib");
    fn ok_mkdir(_: &std::path::Path) -> std::io::Result<()> {
        Ok(())
    }
    fn ok_ser(_: &std::path::Path) -> Result<(), RenderError> {
        Ok(())
    }
    fn ok_rename(_: &std::path::Path, _: &std::path::Path) -> std::io::Result<()> {
        Ok(())
    }
    assert!(
        serialize_binary_archive_atomic_with(
            &cache_file,
            &mut |_| Err(std::io::Error::other("mkdir")),
            &mut ok_ser,
            &mut ok_rename,
        )
        .is_err()
    );
    assert!(
        serialize_binary_archive_atomic_with(
            &cache_file,
            &mut ok_mkdir,
            &mut |_| Err(surface_err("ser")),
            &mut ok_rename,
        )
        .is_err()
    );
    assert!(
        serialize_binary_archive_atomic_with(
            &cache_file,
            &mut ok_mkdir,
            &mut ok_ser,
            &mut |_, _| Err(std::io::Error::other("rename")),
        )
        .is_err()
    );
    assert!(
        serialize_binary_archive_atomic_with(
            std::path::Path::new(""),
            &mut ok_mkdir,
            &mut ok_ser,
            &mut ok_rename,
        )
        .is_ok()
    );

    assert!(compile_library(&ctx.device, "invalid msl syntax !!").is_err());
    let lib_a = compile_library(&ctx.device, &tier_a_source()).expect("lib_a");
    let lib_b = compile_library(&ctx.device, &tier_b_source()).expect("lib_b");
    assert!(build_pipeline_descriptor(2, &lib_a, None, None).is_err());
    assert!(compile_indices_parallel_with(&[0], &|_| Err(RenderError::NoAdapter)).is_err());
    assert!(
        !open_or_create_binary_archive_with(
            Some(&cache_file),
            &mut |_| true,
            &mut |_| None,
            &mut || None,
        )
        .1
    );

    let cold_bank =
        create_pso_bank_with_cache(&ctx.device, Some(cache_file.clone())).expect("cold");
    assert!(!cold_bank.cache_hit());
    assert!(cold_bank.try_get(P_CHART).is_ok());
    cold_bank.wait_all_ready().expect("cold ready");
    for idx in 0..PSO_COUNT {
        assert!(cold_bank.is_ready(idx));
        assert!(cold_bank.try_get(idx).is_ok());
    }
    let warm_bank = create_pso_bank_with_cache(&ctx.device, Some(cache_file)).expect("warm");
    let _ = warm_bank.cache_hit();
    warm_bank.wait_all_ready().expect("warm ready");
    assert!(
        open_or_create_binary_archive_with(None, &mut |_| false, &mut |_| None, &mut || {
            let desc = objc2_metal::MTLBinaryArchiveDescriptor::new();
            desc.setUrl(None);
            ctx.device.newBinaryArchiveWithDescriptor_error(&desc).ok()
        })
        .0
        .is_some()
    );
    let direct_arch_desc = objc2_metal::MTLBinaryArchiveDescriptor::new();
    direct_arch_desc.setUrl(None);
    let arch = ctx
        .device
        .newBinaryArchiveWithDescriptor_error(&direct_arch_desc)
        .expect("binary archive");
    let _ = serialize_binary_archive_atomic(&arch, &tmp_dir.join("empty_arch.metallib"));

    let empty_msl = compile_library(
        &ctx.device,
        "#include <metal_stdlib>\nusing namespace metal;\nkernel void k() {}",
    )
    .expect("empty msl");
    assert!(build_pipeline_descriptor(0, &empty_msl, None, None).is_err());
    let vs_only_msl = compile_library(
        &ctx.device,
        "#include <metal_stdlib>\nusing namespace metal;\nvertex float4 vs_quad() { return float4(0.0); }",
    )
    .expect("vs only msl");
    assert!(build_pipeline_descriptor(0, &vs_only_msl, None, None).is_err());
    let bad_pso_desc =
        build_pipeline_descriptor(P_CHART, &lib_a, Some(&lib_b), None).expect("chart desc");
    bad_pso_desc.setVertexDescriptor(None);
    assert!(compile_pso_from_descriptor(&ctx.device, &bad_pso_desc).is_err());
    fn fail_create_pso(
        _: &objc2_metal::MTLRenderPipelineDescriptor,
    ) -> Result<
        Retained<objc2::runtime::ProtocolObject<dyn objc2_metal::MTLRenderPipelineState>>,
        RenderError,
    > {
        Err(RenderError::NoAdapter)
    }
    fn ok_arch_ser(
        _: &objc2::runtime::ProtocolObject<dyn objc2_metal::MTLBinaryArchive>,
        _: &std::path::Path,
    ) -> Result<(), RenderError> {
        Ok(())
    }
    assert!(compile_tier_psos_with(&[P_CHART], &lib_a, None, None, &fail_create_pso).is_err());
    assert!(
        compile_tier_psos_with(&[P_QUAD], &lib_a, None, Some(&arch), &fail_create_pso).is_err()
    );
    assert!(
        compile_tier_psos_with(&[P_QUAD], &lib_a, None, Some(&arch), &|d| {
            compile_pso_from_descriptor(&ctx.device, d)
        })
        .is_ok()
    );
    let pop_path = tmp_dir.join("pop_arch.metallib");
    assert!(!populate_and_serialize_binary_archive_with(
        &arch,
        &pop_path,
        &empty_msl,
        &lib_b,
        &mut |_, _| true,
        &mut ok_arch_ser,
    ));
    assert!(!populate_and_serialize_binary_archive_with(
        &arch,
        &pop_path,
        &lib_a,
        &lib_b,
        &mut |_, _| false,
        &mut ok_arch_ser,
    ));
    assert!(!populate_and_serialize_binary_archive_with(
        &arch,
        &pop_path,
        &lib_a,
        &lib_b,
        &mut |_, _| true,
        &mut |_, _| err_no_adapter(),
    ));
    assert!(populate_and_serialize_binary_archive_with(
        &arch,
        &pop_path,
        &lib_a,
        &lib_b,
        &mut |_, _| true,
        &mut ok_arch_ser,
    ));
    let _ = std::fs::remove_dir_all(&tmp_dir);

    let pso_arr = create_all_pipelines_with(&lib_a, &lib_b, &mut |desc| {
        Ok(ctx
            .device
            .newRenderPipelineStateWithDescriptor_error(desc)
            .expect("pso"))
    })
    .expect("all 9 psos");
    let ready_bank = PsoBank::from_ready(pso_arr, true);
    assert!(ready_bank.cache_hit());
    assert!(ready_bank.is_ready(0));
    assert!(ready_bank.try_get(0).is_ok());
    assert!(create_all_pipelines_with(&empty_msl, &lib_b, &mut fail_create_pso).is_err());
    assert!(create_all_pipelines_with(&lib_a, &lib_b, &mut fail_create_pso).is_err());

    fn ok_tier_a_empty(
        _: &objc2::runtime::ProtocolObject<dyn MTLDevice>,
        _: &[usize],
        _: &objc2::runtime::ProtocolObject<dyn objc2_metal::MTLLibrary>,
        _: Option<&objc2::runtime::ProtocolObject<dyn objc2_metal::MTLBinaryArchive>>,
    ) -> Result<
        Vec<(
            usize,
            Retained<objc2::runtime::ProtocolObject<dyn objc2_metal::MTLRenderPipelineState>>,
        )>,
        RenderError,
    > {
        Ok(Vec::new())
    }
    fn dummy_tier_a(
        _: &objc2::runtime::ProtocolObject<dyn MTLDevice>,
        _: &[usize],
        _: &objc2::runtime::ProtocolObject<dyn objc2_metal::MTLLibrary>,
        _: Option<&objc2::runtime::ProtocolObject<dyn objc2_metal::MTLBinaryArchive>>,
    ) -> Result<
        Vec<(
            usize,
            Retained<objc2::runtime::ProtocolObject<dyn objc2_metal::MTLRenderPipelineState>>,
        )>,
        RenderError,
    > {
        Err(RenderError::NoAdapter)
    }
    fn dummy_tier_b(
        _: &objc2::runtime::ProtocolObject<dyn MTLDevice>,
        _: &[usize],
        _: &objc2::runtime::ProtocolObject<dyn objc2_metal::MTLLibrary>,
        _: &objc2::runtime::ProtocolObject<dyn objc2_metal::MTLLibrary>,
        _: Option<&objc2::runtime::ProtocolObject<dyn objc2_metal::MTLBinaryArchive>>,
    ) -> Result<
        Vec<(
            usize,
            Retained<objc2::runtime::ProtocolObject<dyn objc2_metal::MTLRenderPipelineState>>,
        )>,
        RenderError,
    > {
        Err(RenderError::NoAdapter)
    }
    fn fail_compile_lib(
        _: &objc2::runtime::ProtocolObject<dyn MTLDevice>,
    ) -> Result<Retained<objc2::runtime::ProtocolObject<dyn objc2_metal::MTLLibrary>>, RenderError>
    {
        Err(RenderError::NoAdapter)
    }
    assert!(
        create_pso_bank_with_ops(
            &ctx.device,
            None,
            &mut |_| err_no_adapter(),
            &mut dummy_tier_a,
            Box::new(fail_compile_lib),
            Box::new(dummy_tier_b),
        )
        .is_err()
    );
    assert!(
        create_pso_bank_with_ops(
            &ctx.device,
            None,
            &mut |d| compile_library(d, &tier_a_source()),
            &mut dummy_tier_a,
            Box::new(fail_compile_lib),
            Box::new(dummy_tier_b),
        )
        .is_err()
    );
    let err_bg_bank = create_pso_bank_with_ops(
        &ctx.device,
        None,
        &mut |d| compile_library(d, &tier_a_source()),
        &mut ok_tier_a_empty,
        Box::new(fail_compile_lib),
        Box::new(dummy_tier_b),
    )
    .expect("bg err spawn");
    assert!(err_bg_bank.try_get(0).is_err());
    let err_tier_b_bank = create_pso_bank_with_ops(
        &ctx.device,
        None,
        &mut |d| compile_library(d, &tier_a_source()),
        &mut ok_tier_a_empty,
        Box::new(|d| compile_library(d, &tier_b_source())),
        Box::new(dummy_tier_b),
    )
    .expect("bg tier b err spawn");
    assert!(err_tier_b_bank.try_get(2).is_err());

    let empty_slots: Arc<[PsoSlotCell; PSO_COUNT]> =
        Arc::new(std::array::from_fn(|_| PsoSlotCell::new()));
    let empty_join = std::thread::spawn(|| Ok(()));
    let empty_bank = PsoBank::from_split(empty_slots, empty_join, false);
    assert!(!empty_bank.is_ready(0));
    assert!(empty_bank.try_get(0).is_err());
}

#[test]
fn metal_presenter_drawable_slot_and_commit_seams() {
    let ctx = acquire_shared_context(BackendMode::Auto).expect("metal ctx");

    let slot_dl = TestDrawableSlot::new();
    assert!(!slot_dl.is_attached());
    assert!(!slot_dl.has_pending());
    assert!(slot_dl.take_raw().is_none());

    let layer = CAMetalLayer::new();
    layer.setDevice(Some(&ctx.device));
    layer.setPixelFormat(MTLPixelFormat::BGRA8Unorm_sRGB);
    layer.setDrawableSize(CGSize::new(128.0, 128.0));
    layer.setMaximumDrawableCount(2);
    assert!(
        MetalPresenter::new_with(Retained::clone(&layer), (128, 128), None, None, &mut |_| {
            err_no_adapter()
        })
        .is_err()
    );
    assert!(
        MetalPresenter::new_with_colorspace(
            &ctx,
            Retained::clone(&layer),
            128,
            128,
            1.0,
            None,
            None,
            &mut || None,
        )
        .is_err()
    );
    let mut pres_no_dl =
        MetalPresenter::new(&ctx, Retained::clone(&layer), 128, 128, 2.0, None, None)
            .expect("pres no dl");
    assert!(pres_no_dl.acquire_with(&mut |_| None).is_none());
    let mut pres = MetalPresenter::new(
        &ctx,
        Retained::clone(&layer),
        128,
        128,
        2.0,
        Some(Arc::clone(&slot_dl.attached)),
        Some(slot_dl.take_fn()),
    )
    .expect("presenter");
    assert_eq!(pres.active_dimensions(), (128, 128));
    assert!(!pres.will_reconfigure_on_resize(128, 128));
    assert!(pres.will_reconfigure_on_resize(256, 128));
    pres.set_in_modal_loop(true);
    assert_eq!(pres.current_max_latency(), 2);
    pres.set_in_modal_loop(false);
    assert_eq!(pres.current_max_latency(), 1);
    pres.set_needs_backdrop_read(true);
    pres.set_needs_backdrop_read(false);
    fn noop_present() {}
    fn noop_sched(_: &ProtocolObject<dyn CAMetalDrawable>) {}
    fn noop_pres_now(_: &ProtocolObject<dyn CAMetalDrawable>) {}
    let drawable = layer.nextDrawable().expect("drawable 1");
    slot_dl.store(drawable, 12.34);
    assert!(slot_dl.has_pending());
    assert!(pres.acquire_with(&mut |_| None).is_some());
    let cb_p = ctx.queue.commandBuffer().expect("cb");
    pres.commit_and_present(&cb_p);
    cb_p.waitUntilCompleted();
    let drawable2 = layer.nextDrawable().expect("drawable 2");
    pres.set_in_modal_loop(true);
    slot_dl.store(drawable2, 0.0);
    assert!(pres.acquire_with(&mut |_| None).is_some());
    let cb_p2 = ctx.queue.commandBuffer().expect("cb2");
    pres.commit_and_present(&cb_p2);
    cb_p2.waitUntilCompleted();
    pres.set_in_modal_loop(false);
    let drawable3 = layer.nextDrawable().expect("drawable 3");
    pres.set_needs_backdrop_read(true);
    slot_dl.store(drawable3, 0.0);
    let _ = pres.acquire_with(&mut |_| None);
    pres.set_needs_backdrop_read(false);
    let drawable4 = layer.nextDrawable().expect("drawable 4");
    assert!(pres.acquire_with(&mut |_| None).is_none());
    let mut commits_m = 0usize;
    let mut sched_m = 0usize;
    let mut pres_now = 0usize;
    commit_and_present_with(
        true,
        Some(QueuedMetalDrawable {
            drawable: drawable4,
        }),
        &mut || commits_m += 1,
        &mut || {
            noop_present();
            sched_m += 1;
        },
        &mut noop_sched,
        &mut |d| {
            noop_pres_now(d);
            pres_now += 1;
        },
    );
    assert_eq!((commits_m, sched_m, pres_now), (1, 1, 1));
    let d_stale = layer.nextDrawable().expect("stale drawable");
    assert!(!pres.resize(128, 128));
    slot_dl.store(Retained::clone(&d_stale), 0.0);
    assert!(pres.resize(256, 160));
    assert!(!slot_dl.has_pending());
    assert_eq!(pres.resize_buffers_count(), 1);
    slot_dl.store(d_stale, 0.0);
    assert!(pres.acquire_with(&mut |_| None).is_none());
    assert!(pres.acquire_with(&mut |_| None).is_none());
    let next_called = std::cell::Cell::new(0usize);
    let mut count_next =
        |_: &CAMetalLayer| -> Option<Retained<ProtocolObject<dyn CAMetalDrawable>>> {
            next_called.set(next_called.get() + 1);
            None
        };
    assert!(pres.acquire_with(&mut count_next).is_none());
    assert_eq!(next_called.get(), 1);
    slot_dl.set_attached(true);
    assert!(slot_dl.is_attached());
    assert!(pres.acquire_with(&mut count_next).is_none());
    assert_eq!(next_called.get(), 1);
    let d_wrong_usage = layer.nextDrawable().expect("wrong usage drawable");
    pres.set_needs_backdrop_read(true);
    slot_dl.store(d_wrong_usage, 1.0);
    assert!(pres.acquire_with(&mut count_next).is_none());
    assert_eq!(next_called.get(), 1);
    pres.set_needs_backdrop_read(false);
    slot_dl.set_attached(false);
    assert!(!slot_dl.is_attached());
    let mut dummy_commits = 0usize;
    commit_and_present_with(
        false,
        None,
        &mut || dummy_commits += 1,
        &mut noop_present,
        &mut noop_sched,
        &mut noop_pres_now,
    );
    assert_eq!(dummy_commits, 1);
    let d_sched = layer.nextDrawable().expect("sched drawable");
    let mut sched_commits = 0usize;
    commit_and_present_with(
        false,
        Some(QueuedMetalDrawable { drawable: d_sched }),
        &mut || sched_commits += 1,
        &mut noop_present,
        &mut noop_sched,
        &mut noop_pres_now,
    );
    assert_eq!(sched_commits, 1);
}

#[test]
fn metal_renderer_build_capacity_layers_backdrops_and_eviction() {
    let ctx = acquire_shared_context(BackendMode::Auto).expect("metal ctx");
    let layer = CAMetalLayer::new();
    layer.setDevice(Some(&ctx.device));
    layer.setPixelFormat(MTLPixelFormat::BGRA8Unorm_sRGB);
    layer.setDrawableSize(CGSize::new(128.0, 128.0));
    layer.setMaximumDrawableCount(2);

    assert!(
        MetalRenderer::build_with_ops(
            err_no_adapter(),
            &mut make_ring_ctx,
            &mut make_tex_ctx,
            &mut dummy_pres_init,
        )
        .is_err()
    );
    assert!(
        MetalRenderer::build_with_ops(
            Ok(Arc::clone(&ctx)),
            &mut |_, _| err_no_adapter(),
            &mut make_tex_ctx,
            &mut dummy_pres_init,
        )
        .is_err()
    );
    assert!(
        MetalRenderer::build_with_ops(
            Ok(Arc::clone(&ctx)),
            &mut make_ring_ctx,
            &mut |_, _| err_no_adapter(),
            &mut dummy_pres_init,
        )
        .is_err()
    );
    assert!(
        MetalRenderer::build_with_ops(
            Ok(Arc::clone(&ctx)),
            &mut make_ring_ctx,
            &mut make_tex_ctx,
            &mut dummy_pres_init,
        )
        .is_err()
    );
    assert!(
        MetalRenderer::build_with_ops(
            Ok(Arc::clone(&ctx)),
            &mut make_ring_ctx,
            &mut make_tex_ctx,
            &mut |_, tr| {
                tr.set_fail_on_op(1);
                Ok((None, Some((64, 64, 64, 64))))
            },
        )
        .is_err()
    );
    assert!(
        MetalRenderer::build_with_ops(
            Ok(Arc::clone(&ctx)),
            &mut make_ring_ctx,
            &mut make_tex_ctx,
            &mut |_, tr| {
                tr.set_fail_on_op(9);
                Ok((None, Some((64, 64, 64, 64))))
            },
        )
        .is_err()
    );
    assert!(
        MetalRenderer::build_with_ops(
            Ok(Arc::clone(&ctx)),
            &mut make_ring_ctx,
            &mut make_tex_ctx,
            &mut |_, tr| {
                tr.set_fail_on_op(25);
                Ok((None, Some((64, 64, 64, 64))))
            },
        )
        .is_err()
    );
    assert!(
        MetalRenderer::new_with_presenter(BackendMode::Auto, &mut |_| err_no_adapter()).is_err()
    );
    let mut pres_r = MetalRenderer::new_with_presenter(BackendMode::Auto, &mut |c| {
        MetalPresenter::new(c, Retained::clone(&layer), 64, 64, 1.0, None, None)
    })
    .expect("pres renderer");
    assert_eq!(pres_r.surface_capacity_dimensions(), Some((64, 64)));
    assert!(pres_r.readback().is_err());
    assert!(pres_r.readback_full_target().is_err());
    pres_r.set_in_modal_loop(true);
    assert_eq!(pres_r.current_max_latency(), 2);
    pres_r.set_in_modal_loop(false);
    pres_r.resize(96, 96).expect("pres resize");
    pres_r.resize(96, 96).expect("pres resize same");
    assert_eq!(pres_r.resize_buffers_count(), 1);
    let _ = pres_r.has_unified_memory();
    let _ = pres_r.context();
    let _ = pres_r.tracker_ref();
    let _ = pres_r.ring_mut();

    let mut no_target_r =
        MetalRenderer::build_with_context(Ok(Arc::clone(&ctx)), &mut |_, _| Ok((None, None)))
            .expect("no target");
    assert!(no_target_r.readback().is_err());
    assert!(no_target_r.readback_full_target().is_err());
    assert!(
        no_target_r
            .render_frame(&TestScene::default().packet(), &TestAtlas::new(64, 4))
            .is_err()
    );

    let mut cap_r = MetalRenderer::new_headless_with_capacity(
        128,
        128,
        128 + AUX_TARGET_QUANTUM * 2,
        128 + AUX_TARGET_QUANTUM * 2,
        BackendMode::Auto,
    )
    .expect("cap renderer");
    let mut dl = TestScene::default();
    dl.reset([128, 128], hex_linear(DARK_CANVAS_HEX));
    dl.generation = 1;
    dl.ambient_backdrop = Some(GpuAmbientBackdrop::default());
    dl.clips.push(GpuClipEntry {
        rect: [0.0, 0.0, 128.0, 128.0],
        radii: [4.0; 4],
        parent: 0,
        motion_id: 0,
        pad: [0; 2],
    });
    dl.emit_quad(EffectQuad {
        rect: [8.0, 8.0, 32.0, 32.0],
        radii: [4.0; 4],
        fills: [hex_linear(0xEF4444), [0.0; 4]],
        border_shadow: [[0.0; 4], [0.0; 4]],
        metrics: [0.0; 6],
        meta: [0, 1, 0, 0, 0, 0],
    });
    dl.emit_brand_loader(GpuBrandLoader {
        rect: [48.0, 8.0, 24.0, 24.0],
        opacity: 1.0,
        clip_id: 0,
        motion_id: 0,
        variant: 0,
    });
    let mut tess = TessellatedChart::default();
    tess.vertices.extend_from_slice(&[
        GpuChartVertex {
            pos: [10.0, 50.0],
            color: hex_linear(0x38BDF8),
            aa_coord: 0.0,
            aa_feather: 0.25,
        },
        GpuChartVertex {
            pos: [40.0, 50.0],
            color: hex_linear(0x38BDF8),
            aa_coord: 0.0,
            aa_feather: 0.25,
        },
        GpuChartVertex {
            pos: [25.0, 80.0],
            color: hex_linear(0x38BDF8),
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
                50.0,
                66.0 + kind as f32 * 16.0,
                74.0,
            ],
            color: hex_linear(0x22C55E),
            geom_a: [
                54.0 + kind as f32 * 16.0,
                54.0,
                62.0 + kind as f32 * 16.0,
                70.0,
            ],
            geom_b: [58.0 + kind as f32 * 16.0, 52.0, 72.0, 1.5],
            geom_c: [1.0, 1.0, 0.0, 0.0],
            falloff: [2.0, 6.0, 0.45, 0.25],
            kind,
            clip_id: 1,
            motion_id: 0,
            max_r: 8.0,
        });
    }
    let semi_img = Arc::new(DecodedImage::from_srgb_rgba8(
        2,
        2,
        vec![
            255, 0, 0, 128, 0, 255, 0, 255, 0, 0, 255, 0, 255, 255, 255, 180,
        ],
    ));
    dl.images.push((ResourceId(70_001), semi_img));
    dl.emit_tex_quad(
        TexQuad {
            rect: [8.0, 90.0, 16.0, 16.0],
            uv: [0.0, 0.0, 1.0, 1.0],
            color: [1.0; 4],
            radii: [4.0; 4],
            meta: [0, 0, TexQuad::MODE_IMAGE, 0],
        },
        TexSource::Image(0),
    );
    dl.push_layer([0.0, 0.0, 128.0, 128.0], 0.75, 0);
    dl.emit_backdrop_blur(BackdropBlurItem {
        rect: [30.0, 90.0, 24.0, 24.0],
        radii: [4.0; 4],
        blur_px: 8.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    });
    dl.pop_layer();
    dl.emit_backdrop_blur(BackdropBlurItem {
        rect: [60.0, 90.0, 24.0, 24.0],
        radii: [4.0; 4],
        blur_px: 4.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    });
    dl.emit_backdrop_blur(BackdropBlurItem {
        rect: [92.0, 90.0, 24.0, 24.0],
        radii: [4.0; 4],
        blur_px: 4.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    });

    let atlas = TestAtlas::new(64, 4);
    let slot_m = dl.push_motion(
        GpuMotionSlot {
            affine_row0: [1.0, 0.0, 2.0, 0.0],
            affine_row1: [0.0, 1.0, 3.0, 0.0],
            ..GpuMotionSlot::IDENTITY
        },
        false,
    );
    let bd_static = BackdropBlurItem {
        rect: [10.0, 10.0, 20.0, 20.0],
        radii: [0.0; 4],
        blur_px: 6.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    };
    let bd_moved = BackdropBlurItem {
        motion_id: slot_m,
        ..bd_static
    };
    let dl_pkt = dl.packet();
    let _ = backdrop_world_rect(&bd_static, &dl_pkt);
    let _ = backdrop_world_rect(&bd_moved, &dl_pkt);
    let _ = expand_rect_over_backdrops([10, 10, 10, 10], &[bd_moved], &dl_pkt, (128, 128));
    let _ = expand_rect_over_backdrops([0, 0, 120, 120], &[bd_static], &dl_pkt, (128, 128));

    let st1 = cap_r.render_first_frame(&dl_pkt, &atlas).expect("first");
    assert!(!st1.skipped);
    assert!(cap_r.aux_alloc_generation() >= 2);
    assert!(cap_r.backdrop_copy_count() >= 1);
    assert!(cap_r.kawase_pass_count() >= 2);
    assert!(cap_r.backdrop_capacity().is_some());
    assert!(cap_r.image_atlas_page_count() >= 1);
    assert!(cap_r.image_cache_len() >= 1);
    assert!(cap_r.has_cached_image(ResourceId(70_001)));

    let st_mot = cap_r
        .render_motion_only(&dl_pkt, &atlas)
        .expect("motion only");
    assert_eq!(st_mot.atlas_upload_bytes, 0);
    assert_eq!(cap_r.batch_rebuilds(), 1);

    let full_img = cap_r.readback_full_target().expect("full target readback");
    assert!(full_img.width > 128);
    let active_img = cap_r.readback().expect("active readback");
    assert_eq!((active_img.width, active_img.height), (128, 128));

    let off_tex = create_private_texture2d(
        &cap_r.context().device,
        cap_r.tracker_ref(),
        8,
        8,
        MTLPixelFormat::BGRA8Unorm_sRGB,
        MTLTextureUsage::RenderTarget,
    )
    .expect("rb tex");
    fn make_rb_shared(
        d: &ProtocolObject<dyn MTLDevice>,
        t: &Arc<GpuMemoryTracker>,
        sz: u64,
    ) -> Result<TrackedBuffer, RenderError> {
        create_buffer(d, t, sz, MTLResourceOptions::StorageModeShared)
    }
    fn rb_begin_ok(
        r: &mut FrameRing,
        q: &ProtocolObject<dyn MTLCommandQueue>,
    ) -> Result<(usize, Retained<ProtocolObject<dyn MTLCommandBuffer>>), RenderError> {
        r.begin_frame(q)
    }
    fn rb_submit_ok(
        r: &mut FrameRing,
        cb: &ProtocolObject<dyn MTLCommandBuffer>,
    ) -> Result<u64, RenderError> {
        r.end_and_submit(cb, &mut |c| c.commit())
    }
    fn rb_map_ok(b: &ProtocolObject<dyn MTLBuffer>) -> Result<*mut u8, RenderError> {
        Ok(b.contents().as_ptr().cast::<u8>())
    }
    assert!(
        cap_r
            .readback_texture_region_with(
                &off_tex.texture,
                8,
                8,
                &mut make_rb_shared,
                &mut rb_begin_ok,
                &mut rb_submit_ok,
                &mut rb_map_ok,
            )
            .is_ok()
    );
    assert!(
        cap_r
            .readback_texture_region_with(
                &off_tex.texture,
                8,
                8,
                &mut |_, _, _| Err(RenderError::Readback("rb alloc".into())),
                &mut rb_begin_ok,
                &mut rb_submit_ok,
                &mut rb_map_ok,
            )
            .is_err()
    );
    assert!(
        cap_r
            .readback_texture_region_with(
                &off_tex.texture,
                8,
                8,
                &mut make_rb_shared,
                &mut |_, _| Err(RenderError::Readback("begin".into())),
                &mut rb_submit_ok,
                &mut rb_map_ok,
            )
            .is_err()
    );
    assert!(
        cap_r
            .readback_texture_region_with(
                &off_tex.texture,
                8,
                8,
                &mut make_rb_shared,
                &mut rb_begin_ok,
                &mut |_, _| Err(RenderError::Readback("submit".into())),
                &mut rb_map_ok,
            )
            .is_err()
    );
    assert!(
        cap_r
            .readback_texture_region_with(
                &off_tex.texture,
                8,
                8,
                &mut make_rb_shared,
                &mut rb_begin_ok,
                &mut rb_submit_ok,
                &mut |_| Err(RenderError::Readback("map".into())),
            )
            .is_err()
    );

    assert!(cap_r.backend_name().starts_with("Metal("));
    cap_r.set_in_modal_loop(true);
    cap_r.touch_cached_image((ResourceId(999_999), 1, 1));

    let mut dl_semi = TestScene::default();
    dl_semi.reset([128, 128], [0.0; 4]);
    dl_semi.generation = 2;
    dl_semi.emit_quad(EffectQuad {
        rect: [4.0, 4.0, 32.0, 32.0],
        radii: [0.0; 4],
        fills: [rgba8_premul_linear(200, 100, 50, 128), [0.0; 4]],
        border_shadow: [[0.0; 4], [0.0; 4]],
        metrics: [0.0; 6],
        meta: [0, 0, 0, 0, 0, 0],
    });
    dl_semi.images.push((
        ResourceId(70_010),
        Arc::new(DecodedImage {
            width: 0,
            height: 0,
            pixels: Bytes::new(),
        }),
    ));
    dl_semi.images.push((
        ResourceId(70_011),
        Arc::new(DecodedImage {
            width: 4,
            height: 4,
            pixels: Bytes::from_static(&[1, 2, 3]),
        }),
    ));
    dl_semi.images.push((
        ResourceId(70_012),
        Arc::new(DecodedImage::from_srgb_rgba8(2, 2, vec![255; 16])),
    ));
    dl_semi.images.push((
        ResourceId(70_013),
        Arc::new(DecodedImage::from_srgb_rgba8(2, 2, vec![200; 16])),
    ));
    let empty_tess = TessellatedChart::default();
    let empty_chart_idx = dl_semi.charts.len() as u32;
    dl_semi.charts.push(ChartDrawItem {
        tess: Arc::new(empty_tess),
        clip_id: 0,
        motion_id: 0,
    });
    dl_semi.items.push(RenderBatch::Chart(empty_chart_idx));
    dl_semi.emit_tex_quad(
        TexQuad {
            rect: [0.0, 0.0, 4.0, 4.0],
            uv: [0.0, 0.0, 1.0, 1.0],
            color: [1.0; 4],
            radii: [0.0; 4],
            meta: [0, 0, TexQuad::MODE_IMAGE, 0],
        },
        TexSource::Image(0),
    );
    dl_semi.emit_tex_quad(
        TexQuad {
            rect: [2.0, 2.0, 8.0, 8.0],
            uv: [0.0, 0.0, 1.0, 1.0],
            color: [1.0; 4],
            radii: [0.0; 4],
            meta: [0, 0, TexQuad::MODE_IMAGE, 0],
        },
        TexSource::Image(2),
    );
    dl_semi.emit_tex_quad(
        TexQuad {
            rect: [12.0, 2.0, 8.0, 8.0],
            uv: [0.0, 0.0, 1.0, 1.0],
            color: [1.0; 4],
            radii: [0.0; 4],
            meta: [0, 0, TexQuad::MODE_IMAGE, 0],
        },
        TexSource::Image(3),
    );
    dl_semi.push_layer([0.0, 0.0, 128.0, 128.0], 0.0, 0);
    dl_semi.push_layer([0.0, 0.0, 64.0, 64.0], 0.5, 0);
    dl_semi.emit_quad(EffectQuad::default());
    dl_semi.pop_layer();
    dl_semi.pop_layer();
    dl_semi.pop_layer();
    dl_semi.push_layer([0.0, 0.0, 128.0, 128.0], 0.75, 0);
    dl_semi.push_layer([0.0, 0.0, 128.0, 128.0], 0.5, 0);
    dl_semi.pop_layer();
    dl_semi.push_layer([0.0, 0.0, 128.0, 128.0], 0.6, 0);
    let _ = cap_r
        .render_frame(&dl_semi.packet(), &atlas)
        .expect("semi + unclosed layers");
    let _ = cap_r
        .render_motion_only(&dl_semi.packet(), &atlas)
        .expect("motion only with null image key");
    let semi_rb = cap_r.readback().expect("semi readback");
    assert_eq!((semi_rb.width, semi_rb.height), (128, 128));

    let mut dl_empty = TestScene::default();
    dl_empty.reset([128, 128], hex_linear(0x111111));
    dl_empty.clips.clear();
    dl_empty.generation = 3;
    let _ = cap_r
        .render_frame(&dl_empty.packet(), &atlas)
        .expect("empty dl");

    let mut dl_bd_reuse = TestScene::default();
    dl_bd_reuse.reset([128, 128], hex_linear(0x16161A));
    dl_bd_reuse.generation = 4;
    dl_bd_reuse.emit_backdrop_blur(BackdropBlurItem {
        rect: [4.0, 4.0, 20.0, 20.0],
        radii: [0.0; 4],
        blur_px: 4.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    });
    dl_bd_reuse.emit_backdrop_blur(BackdropBlurItem {
        rect: [80.0, 4.0, 20.0, 20.0],
        radii: [0.0; 4],
        blur_px: 4.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    });
    dl_bd_reuse.emit_backdrop_blur(BackdropBlurItem {
        rect: [4.0, 80.0, 20.0, 20.0],
        radii: [0.0; 4],
        blur_px: 8.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    });
    dl_bd_reuse.motion_slots = dl.motion_slots.clone();
    dl_bd_reuse.motion_affine_animated = dl.motion_affine_animated.clone();
    dl_bd_reuse.emit_backdrop_blur(bd_moved);
    let _ = cap_r
        .render_frame(&dl_bd_reuse.packet(), &atlas)
        .expect("bd reuse + diff blur + motion");

    cap_r.set_frame_damage(RenderDamage::Partial([80, 80, 20, 20]));
    let _ = cap_r
        .render_frame(&dl_bd_reuse.packet(), &atlas)
        .expect("partial bd skip");

    let mut big_r = MetalRenderer::new_headless(1024, 1024, BackendMode::Auto).expect("big r");
    let mut dl_big = TestScene::default();
    dl_big.reset([1024, 1024], hex_linear(0x16161A));
    dl_big.generation = 1;
    dl_big.push_layer([0.0, 0.0, 1024.0, 1024.0], 0.8, 0);
    dl_big.emit_quad(EffectQuad {
        rect: [10.0, 10.0, 40.0, 40.0],
        radii: [0.0; 4],
        fills: [[1.0; 4], [0.0; 4]],
        border_shadow: [[0.0; 4], [0.0; 4]],
        metrics: [0.0; 6],
        meta: [0, 0, 0, 0, 0, 0],
    });
    dl_big.pop_layer();
    let _ = big_r
        .render_frame(&dl_big.packet(), &atlas)
        .expect("big layer");
    let mut dl_small = TestScene::default();
    dl_small.reset([64, 64], hex_linear(0x16161A));
    dl_small.generation = 2;
    let _ = big_r
        .render_frame(&dl_small.packet(), &atlas)
        .expect("shrink offscreen");
    big_r
        .trim_idle_resources()
        .expect("trim layers + offscreen");
    cap_r.trim_idle_resources().expect("trim");

    let mut evict_r = MetalRenderer::new_headless(128, 128, BackendMode::Auto).expect("evict r");
    let mut dl_evict = TestScene::default();
    dl_evict.reset([128, 128], hex_linear(DARK_CANVAS_HEX));
    dl_evict.generation = 1;
    let big_px = Arc::new(DecodedImage::from_srgb_rgba8(
        160,
        160,
        [0u8, 255, 0, 255].repeat(160 * 160),
    ));
    dl_evict.images.push((ResourceId(1), Arc::clone(&big_px)));
    let tile_px = Arc::new(DecodedImage::from_srgb_rgba8(
        120,
        120,
        [0u8, 128, 255, 255].repeat(120 * 120),
    ));
    for i in 0..18u32 {
        dl_evict
            .images
            .push((ResourceId(10_000 + i), Arc::clone(&tile_px)));
    }
    let px1 = Arc::new(DecodedImage::from_srgb_rgba8(1, 1, vec![255, 0, 0, 255]));
    for i in 0..515u32 {
        dl_evict
            .images
            .push((ResourceId(80_000 + i), Arc::clone(&px1)));
    }
    let _ = evict_r
        .render_frame(&dl_evict.packet(), &atlas)
        .expect("evict batch 1");
    dl_evict.generation = 2;
    dl_evict.images.clear();
    dl_evict.images.push((ResourceId(90_001), Arc::clone(&px1)));
    dl_evict.images.push((ResourceId(80_514), Arc::clone(&px1)));
    dl_evict.emit_tex_quad(
        TexQuad {
            rect: [4.0, 4.0, 8.0, 8.0],
            uv: [0.0, 0.0, 1.0, 1.0],
            color: [1.0; 4],
            radii: [0.0; 4],
            meta: [0, 0, TexQuad::MODE_IMAGE, 0],
        },
        TexSource::Image(1),
    );
    let _ = evict_r
        .render_frame(&dl_evict.packet(), &atlas)
        .expect("evict batch 2");
    assert!(evict_r.image_cache_len() <= 512);
    assert!(evict_r.image_atlas_page_count() >= 2);
    let _ = evict_r
        .render_frame(&dl_empty.packet(), &atlas)
        .expect("recycle retired image allocs");

    let mut atlas_sw = TestAtlas::new(256, 2);
    let mask_px = vec![255u8; 4 * 4];
    let mask_fill_px = vec![255u8; 200 * 200];
    let fill_px = vec![255u8; 200 * 200 * 4];
    let _ = atlas_sw.alloc_upload(AtlasKind::Mask, 200, 200, &mask_fill_px);
    let _ = atlas_sw.alloc_upload(AtlasKind::Mask, 200, 200, &mask_fill_px);
    let mut atlas_r = MetalRenderer::new_headless(64, 64, BackendMode::Auto).expect("atlas r");
    let _ = atlas_r
        .render_frame(&dl_empty.packet(), &atlas_sw)
        .expect("atlas mask pages");
    let _ = atlas_sw.alloc_upload(AtlasKind::Mask, 4, 4, &mask_px);
    let _ = atlas_r
        .render_frame(&dl_empty.packet(), &atlas_sw)
        .expect("atlas inc dirty");
    let _ = atlas_sw.alloc_upload(AtlasKind::Mask, 4, 4, &mask_px);
    atlas_sw.drain_dirty_uploads();
    let _ = atlas_r
        .render_frame(&dl_empty.packet(), &atlas_sw)
        .expect("atlas non-inc rev");
    let _ = atlas_sw.alloc_upload(AtlasKind::Color, 200, 200, &fill_px);
    let _ = atlas_r
        .render_frame(&dl_empty.packet(), &atlas_sw)
        .expect("atlas kind replace");

    let mut empty_dmg = MetalRenderer::new_headless(64, 64, BackendMode::Auto).expect("dmg r");
    let mut dl_dmg = TestScene::default();
    dl_dmg.reset([64, 64], rgba8_premul_linear(22, 22, 26, 128));
    dl_dmg.emit_quad(EffectQuad {
        rect: [8.0, 8.0, 16.0, 16.0],
        radii: [0.0; 4],
        fills: [[1.0; 4], [0.0; 4]],
        border_shadow: [[0.0; 4], [0.0; 4]],
        metrics: [0.0; 6],
        meta: [0, 0, 0, 0, 0, 0],
    });
    let _ = empty_dmg
        .render_frame(&dl_dmg.packet(), &atlas)
        .expect("initial");
    empty_dmg.set_frame_damage(RenderDamage::Empty);
    let skipped = empty_dmg
        .render_frame(&dl_dmg.packet(), &atlas)
        .expect("empty dmg");
    assert_eq!(skipped.draw_calls, 0);
    empty_dmg.set_frame_damage(RenderDamage::Partial([9999, 9999, 10, 10]));
    let oob = empty_dmg
        .render_frame(&dl_dmg.packet(), &atlas)
        .expect("oob partial");
    assert_eq!(oob.draw_calls, 0);
    empty_dmg.set_frame_damage(RenderDamage::Partial([8, 8, 16, 16]));
    let partial = empty_dmg
        .render_frame(&dl_dmg.packet(), &atlas)
        .expect("partial translucent");
    assert!(partial.draw_calls >= 1);
    let mut dl_zero_clear = TestScene::default();
    dl_zero_clear.reset([64, 64], [0.0; 4]);
    dl_zero_clear.emit_quad(EffectQuad::default());
    empty_dmg.set_frame_damage(RenderDamage::Partial([0, 0, 16, 16]));
    let _ = empty_dmg
        .render_frame(&dl_zero_clear.packet(), &atlas)
        .expect("partial transparent zero clear");

    let mut dl_small_layer = TestScene::default();
    dl_small_layer.reset([64, 64], hex_linear(0x16161A));
    dl_small_layer.push_layer([0.0, 0.0, 64.0, 64.0], 0.8, 0);
    dl_small_layer.pop_layer();
    let mut grow_layer_r = MetalRenderer::new_headless(64, 64, BackendMode::Auto).expect("grow lr");
    let _ = grow_layer_r
        .render_frame(&dl_small_layer.packet(), &atlas)
        .expect("small layer frame");
    let _ = grow_layer_r
        .render_frame(&dl_big.packet(), &atlas)
        .expect("grow layer frame");

    let discrete_ctx = Arc::new(SharedMetalContext {
        device: Retained::clone(&ctx.device),
        queue: Retained::clone(&ctx.queue),
        sampler: Retained::clone(&ctx.sampler),
        psos: create_pso_bank_with_cache(&ctx.device, None).expect("discrete psos"),
        backend_label: "Metal(Discrete)",
        has_unified_memory: false,
    });
    let mut discrete_r = MetalRenderer::build_with_context(Ok(discrete_ctx), &mut |_, _| {
        Ok((None, Some((128, 128, 128, 128))))
    })
    .expect("discrete r");
    let _ = discrete_r
        .render_frame(&dl.packet(), &atlas)
        .expect("discrete frame");

    for fail_op in 1..=32u64 {
        let mut fr = MetalRenderer::new_headless(64, 64, BackendMode::Auto).expect("fault r");
        let mut atlas_f = TestAtlas::new(256, 2);
        let _ = atlas_f.alloc_upload(AtlasKind::Mask, 4, 4, &mask_px);
        let mut dl_f = TestScene::default();
        dl_f.reset([256, 256], rgba8_premul_linear(20, 30, 40, 128));
        dl_f.generation = 99;
        dl_f.ambient_backdrop = dl.ambient_backdrop;
        for _ in 0..270 {
            dl_f.clips.push(GpuClipEntry {
                rect: [0.0, 0.0, 256.0, 256.0],
                radii: [0.0; 4],
                parent: 0,
                motion_id: 0,
                pad: [0; 2],
            });
        }
        for _ in 0..270 {
            dl_f.emit_quad(EffectQuad::default());
        }
        for _ in 0..1030 {
            dl_f.emit_tex_quad(
                TexQuad {
                    rect: [0.0, 0.0, 4.0, 4.0],
                    uv: [0.0, 0.0, 1.0, 1.0],
                    color: [1.0; 4],
                    radii: [0.0; 4],
                    meta: [0, 0, TexQuad::MODE_IMAGE, 0],
                },
                TexSource::Image(0),
            );
        }
        for _ in 0..20 {
            dl_f.emit_brand_loader(GpuBrandLoader {
                rect: [0.0, 0.0, 16.0, 16.0],
                opacity: 1.0,
                clip_id: 0,
                motion_id: 0,
                variant: 0,
            });
        }
        for _ in 0..20 {
            let mut t = TessellatedChart::default();
            t.vertices.resize(
                16,
                GpuChartVertex {
                    pos: [1.0, 1.0],
                    color: [1.0; 4],
                    aa_coord: 0.0,
                    aa_feather: 0.25,
                },
            );
            t.indices.resize(30, 0);
            dl_f.emit_chart(ChartDrawItem {
                tess: Arc::new(t),
                clip_id: 0,
                motion_id: 0,
            });
        }
        for _ in 0..20 {
            dl_f.emit_chart_glow(GpuChartGlow::default());
        }
        dl_f.images
            .push((ResourceId(70_001), Arc::clone(&dl.images[0].1)));
        dl_f.images.push((ResourceId(70_002), Arc::clone(&big_px)));
        dl_f.push_layer([0.0, 0.0, 256.0, 256.0], 0.8, 0);
        dl_f.emit_backdrop_blur(BackdropBlurItem {
            rect: [8.0, 8.0, 24.0, 24.0],
            radii: [0.0; 4],
            blur_px: 8.0,
            clip_id: 0,
            motion_id: 0,
            pad: 0,
        });
        dl_f.pop_layer();
        fr.set_frame_damage(RenderDamage::Partial([0, 0, 64, 64]));
        fr.tracker_ref().set_fail_on_op(fail_op);
        let res = fr.render_frame(&dl_f.packet(), &atlas_f);
        fr.tracker_ref().set_fail_on_op(0);
        if res.is_ok() {
            break;
        }
    }

    for fail_op in 1..=14u64 {
        let mut fr_b = MetalRenderer::new_headless(64, 64, BackendMode::Auto).expect("fault rb");
        let mut atlas_b = TestAtlas::new(256, 2);
        let _ = atlas_b.alloc_upload(AtlasKind::Mask, 4, 4, &mask_px);
        let mut dl_init = TestScene::default();
        dl_init.reset([64, 64], hex_linear(0x111111));
        dl_init.generation = 1;
        let _ = fr_b
            .render_frame(&dl_init.packet(), &atlas_b)
            .expect("init rb");
        let _ = atlas_b.alloc_upload(AtlasKind::Mask, 4, 4, &mask_px);
        let mut dl_b = TestScene::default();
        dl_b.reset([64, 64], rgba8_premul_linear(20, 30, 40, 128));
        dl_b.generation = 2;
        dl_b.emit_quad(EffectQuad::default());
        fr_b.set_frame_damage(RenderDamage::Partial([0, 0, 32, 32]));
        fr_b.tracker_ref().set_fail_on_op(fail_op);
        let res = fr_b.render_frame(&dl_b.packet(), &atlas_b);
        fr_b.tracker_ref().set_fail_on_op(0);
        if res.is_ok() {
            break;
        }
    }

    let mut ring_fault_r = MetalRenderer::new_headless(64, 64, BackendMode::Auto).expect("ring f");
    ring_fault_r.ring_mut().set_test_faults(true, false);
    assert!(
        ring_fault_r
            .render_frame(&dl_small.packet(), &atlas)
            .is_err()
    );
    assert!(
        ring_fault_r
            .render_first_frame(&dl_small.packet(), &atlas)
            .is_err()
    );
    ring_fault_r.ring_mut().set_test_faults(false, true);
    assert!(
        ring_fault_r
            .render_frame(&dl_small.packet(), &atlas)
            .is_err()
    );
    ring_fault_r.ring_mut().set_test_faults(false, false);

    ring_fault_r.set_fail_encoder_on_op(1);
    assert!(ring_fault_r.readback().is_err());
    ring_fault_r.set_fail_encoder_on_op(0);
}

#[test]
fn metal_renderer_encoder_fault_injection_paths() {
    let atlas = TestAtlas::new(256, 2);
    let mut dl_small = TestScene::default();
    dl_small.reset([64, 64], hex_linear(0x16161A));
    dl_small.generation = 2;

    let mut enc_fresh = MetalRenderer::new_headless(64, 64, BackendMode::Auto).expect("enc fresh");
    enc_fresh.set_fail_encoder_on_op(1);
    assert!(enc_fresh.render_frame(&dl_small.packet(), &atlas).is_err());
    enc_fresh.set_fail_encoder_on_op(0);
    let _ = enc_fresh
        .render_frame(&dl_small.packet(), &atlas)
        .expect("enc warm");
    enc_fresh.set_fail_encoder_on_op(1);
    assert!(enc_fresh.render_frame(&dl_small.packet(), &atlas).is_err());
    enc_fresh.set_fail_encoder_on_op(0);

    let mut dl_enc_q = TestScene::default();
    dl_enc_q.reset([64, 64], hex_linear(0x16161A));
    dl_enc_q.generation = 10;
    dl_enc_q.emit_quad(EffectQuad::default());
    enc_fresh.set_fail_encoder_on_op(1);
    assert!(enc_fresh.render_frame(&dl_enc_q.packet(), &atlas).is_err());
    enc_fresh.set_fail_encoder_on_op(0);

    let mut dl_enc_nested = TestScene::default();
    dl_enc_nested.reset([64, 64], hex_linear(0x16161A));
    dl_enc_nested.generation = 11;
    dl_enc_nested.push_layer([0.0, 0.0, 64.0, 64.0], 0.8, 0);
    dl_enc_nested.push_layer([0.0, 0.0, 64.0, 64.0], 0.7, 0);
    dl_enc_nested.emit_quad(EffectQuad::default());
    dl_enc_nested.pop_layer();
    dl_enc_nested.pop_layer();
    dl_enc_nested.push_layer([0.0, 0.0, 64.0, 64.0], 0.5, 0);
    dl_enc_nested.pop_layer();
    dl_enc_nested.push_layer([0.0, 0.0, 64.0, 64.0], 0.6, 0);
    for op in 1..=8u64 {
        enc_fresh.set_fail_encoder_on_op(op);
        let res = enc_fresh.render_frame(&dl_enc_nested.packet(), &atlas);
        enc_fresh.set_fail_encoder_on_op(0);
        if res.is_ok() {
            break;
        }
    }

    let mut dl_enc_bd = TestScene::default();
    dl_enc_bd.reset([64, 64], hex_linear(0x16161A));
    dl_enc_bd.generation = 12;
    dl_enc_bd.emit_backdrop_blur(BackdropBlurItem {
        rect: [4.0, 4.0, 20.0, 20.0],
        radii: [0.0; 4],
        blur_px: 8.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    });
    dl_enc_bd.push_layer([0.0, 0.0, 64.0, 64.0], 0.8, 0);
    dl_enc_bd.emit_backdrop_blur(BackdropBlurItem {
        rect: [8.0, 8.0, 20.0, 20.0],
        radii: [0.0; 4],
        blur_px: 8.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    });
    for op in 1..=14u64 {
        enc_fresh.set_fail_encoder_on_op(op);
        let res = enc_fresh.render_frame(&dl_enc_bd.packet(), &atlas);
        enc_fresh.set_fail_encoder_on_op(0);
        if res.is_ok() {
            break;
        }
    }

    let mut trim_err_r = MetalRenderer::new_headless_with_capacity(
        64,
        64,
        64 + AUX_TARGET_QUANTUM * 2,
        64 + AUX_TARGET_QUANTUM * 2,
        BackendMode::Auto,
    )
    .expect("trim err r");
    trim_err_r.tracker_ref().set_fail_on_op(1);
    assert!(trim_err_r.trim_idle_resources().is_err());
    trim_err_r.tracker_ref().set_fail_on_op(0);

    let ctx = acquire_shared_context(BackendMode::Auto).expect("metal ctx");
    let sw_ctx = create_context_with(BackendMode::Software, &mut |_| {
        Ok(Retained::clone(&ctx.device))
    })
    .expect("sw ctx");
    let err_tier_b_bank = create_pso_bank_with_ops(
        &ctx.device,
        None,
        &mut |d| compile_library(d, &tier_a_source()),
        &mut |_, _, _, _| Ok(Vec::new()),
        Box::new(|d| compile_library(d, &tier_b_source())),
        Box::new(|_, _, _, _, _| Err(RenderError::NoAdapter)),
    )
    .expect("bg tier b err spawn");
    let mut dl = TestScene::default();
    dl.reset([64, 64], hex_linear(0x16161A));
    dl.generation = 1;
    dl.emit_brand_loader(GpuBrandLoader {
        rect: [8.0, 8.0, 24.0, 24.0],
        opacity: 1.0,
        clip_id: 0,
        motion_id: 0,
        variant: 0,
    });
    let mut dl_empty = TestScene::default();
    dl_empty.reset([64, 64], hex_linear(0x111111));
    dl_empty.generation = 2;
    let layer = CAMetalLayer::new();
    layer.setDevice(Some(&ctx.device));
    layer.setPixelFormat(MTLPixelFormat::BGRA8Unorm_sRGB);
    layer.setDrawableSize(CGSize::new(64.0, 64.0));

    let err_ctx = Arc::new(SharedMetalContext {
        device: Retained::clone(&ctx.device),
        queue: Retained::clone(&ctx.queue),
        sampler: Retained::clone(&ctx.sampler),
        psos: err_tier_b_bank,
        backend_label: "Metal(Err)",
        has_unified_memory: ctx.has_unified_memory,
    });
    let mut err_pso_r = MetalRenderer::build_with_context(Ok(err_ctx), &mut |_, _| {
        Ok((None, Some((64, 64, 64, 64))))
    })
    .expect("err pso r");
    assert!(err_pso_r.render_frame(&dl.packet(), &atlas).is_err());

    let no_dev_layer = CAMetalLayer::new();
    let mut no_dev_r = MetalRenderer::build_with_context(Ok(Arc::clone(&ctx)), &mut |_, _| {
        MetalPresenter::new_with(
            Retained::clone(&no_dev_layer),
            (64, 64),
            None,
            None,
            &mut |_| Ok(()),
        )
        .map(|p| (Some(p), None))
    })
    .expect("no dev r");
    let skip_st = no_dev_r
        .render_first_frame(&dl_empty.packet(), &atlas)
        .expect("skipped first");
    assert!(skip_st.skipped);

    let slot_skip = TestDrawableSlot::new();
    let skip_layer = CAMetalLayer::new();
    let mut skip_r = MetalRenderer::new_for_layer_with_ctx(
        Ok(Arc::clone(&ctx)),
        Retained::clone(&skip_layer),
        64,
        64,
        1.0,
        Some(Arc::clone(&slot_skip.attached)),
        Some(slot_skip.take_fn()),
    )
    .expect("skip r");
    let fb_st = skip_r
        .render_first_frame(&dl_empty.packet(), &atlas)
        .expect("fallback nextDrawable");
    assert!(!fb_st.skipped);
    let swap_d = skip_layer.nextDrawable().expect("swap drawable");
    slot_skip.store(swap_d, 0.0);
    skip_r.set_frame_damage(RenderDamage::Partial([0, 0, 16, 16]));
    let swap_st = skip_r
        .render_first_frame(&dl_empty.packet(), &atlas)
        .expect("swap partial");
    assert!(!swap_st.skipped);

    let prewarm_old = acquire_shared_context(BackendMode::Auto).expect("ctx");
    evict_shared_context(&prewarm_old);
    prewarm_default_metal();
    join_bootstrap_if_running();
    let prewarm_r_ctx = acquire_shared_context(BackendMode::Auto).expect("ctx2");
    let _ = take_prewarmed_parts(&sw_ctx);
    let mut layer_r = MetalRenderer::new_for_layer_with_ctx(
        Ok(Arc::clone(&prewarm_r_ctx)),
        Retained::clone(&layer),
        64,
        64,
        1.0,
        None,
        None,
    )
    .expect("for layer prewarmed");
    layer_r.resize(128, 128).expect("layer resize");
    layer_r.trim_idle_resources().expect("layer trim");
    let _ = MetalRenderer::new_for_layer(
        NonNull::from(&*layer).cast(),
        64,
        64,
        1.0,
        BackendMode::Auto,
        None,
        None,
    )
    .expect("for layer raw pointer");
    prewarm_default_metal();
    join_bootstrap_if_running();
    assert!(
        MetalRenderer::new_for_layer_with_ops(
            Ok(Arc::clone(&prewarm_r_ctx)),
            Retained::clone(&layer),
            64,
            64,
            1.0,
            None,
            None,
            &mut |_, _, _, _, _, _, _| err_no_adapter(),
        )
        .is_err()
    );
    assert!(
        MetalRenderer::new_for_layer_with_ops(
            Ok(prewarm_r_ctx),
            layer,
            64,
            64,
            1.0,
            None,
            None,
            &mut |_, _, _, _, _, _, _| err_no_adapter(),
        )
        .is_err()
    );
    let mut r_cov = MetalRenderer::new_headless(64, 64, BackendMode::Auto).expect("cov r");
    let mut dl_oob_clip = TestScene::default();
    dl_oob_clip.reset([64, 64], hex_linear(0x16161A));
    dl_oob_clip.generation = 1;
    dl_oob_clip.emit_backdrop_blur(BackdropBlurItem {
        rect: [4.0, 4.0, 20.0, 20.0],
        radii: [0.0; 4],
        blur_px: 4.0,
        clip_id: 999,
        motion_id: 0,
        pad: 0,
    });
    dl_oob_clip.emit_quad(EffectQuad::default());
    dl_oob_clip.quads[0].meta[1] = 1;
    dl_oob_clip.emit_backdrop_blur(BackdropBlurItem {
        rect: [30.0, 4.0, 20.0, 20.0],
        radii: [0.0; 4],
        blur_px: 4.0,
        clip_id: 999,
        motion_id: 0,
        pad: 0,
    });
    let _ = r_cov
        .render_frame(&dl_oob_clip.packet(), &atlas)
        .expect("oob clip bd");

    let mut dl_amb_err = TestScene::default();
    dl_amb_err.reset([64, 64], hex_linear(0x16161A));
    dl_amb_err.generation = 2;
    dl_amb_err.ambient_backdrop = Some(GpuAmbientBackdrop::default());
    for op in 1..=16u64 {
        let mut r_amb = MetalRenderer::new_headless(64, 64, BackendMode::Auto).expect("amb err r");
        r_amb.set_fail_encoder_on_op(op);
        let res = r_amb.render_frame(&dl_amb_err.packet(), &atlas);
        r_amb.set_fail_encoder_on_op(0);
        if res.is_ok() {
            break;
        }
    }

    let mut dl_bd_cache_err = TestScene::default();
    dl_bd_cache_err.reset([64, 64], hex_linear(0x16161A));
    dl_bd_cache_err.generation = 3;
    let _ = dl_bd_cache_err.push_clip([0.0, 0.0, 64.0, 64.0], [0.0; 4], 0);
    dl_bd_cache_err.emit_quad(EffectQuad::solid(
        [0.0, 0.0, 32.0, 32.0],
        [0.0; 4],
        [1.0; 4],
        0,
        0,
    ));
    dl_bd_cache_err.emit_backdrop_blur(BackdropBlurItem {
        rect: [4.0, 4.0, 20.0, 20.0],
        radii: [0.0; 4],
        blur_px: 4.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    });
    for op in 1..=32u64 {
        let mut r_bd_oom =
            MetalRenderer::new_headless(64, 64, BackendMode::Auto).expect("bd oom r");
        r_bd_oom.tracker_ref().set_fail_on_op(op);
        let res = r_bd_oom.render_frame(&dl_bd_cache_err.packet(), &atlas);
        r_bd_oom.tracker_ref().set_fail_on_op(0);
        if res.is_ok() {
            break;
        }
    }
    for op in 1..=32u64 {
        let mut r_bd_enc =
            MetalRenderer::new_headless(64, 64, BackendMode::Auto).expect("bd enc r");
        r_bd_enc.set_fail_encoder_on_op(op);
        let res = r_bd_enc.render_frame(&dl_bd_cache_err.packet(), &atlas);
        r_bd_enc.set_fail_encoder_on_op(0);
        if res.is_ok() {
            break;
        }
    }

    let mut dl_root_bd = TestScene::default();
    dl_root_bd.reset([64, 64], hex_linear(0x16161A));
    dl_root_bd.generation = 4;
    dl_root_bd.emit_backdrop_blur(BackdropBlurItem {
        rect: [4.0, 4.0, 20.0, 20.0],
        radii: [0.0; 4],
        blur_px: 4.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    });
    for op in 1..=32u64 {
        let mut r_root_bd =
            MetalRenderer::new_headless(64, 64, BackendMode::Auto).expect("root bd oom r");
        r_root_bd.tracker_ref().set_fail_on_op(op);
        let res = r_root_bd.render_frame(&dl_root_bd.packet(), &atlas);
        r_root_bd.tracker_ref().set_fail_on_op(0);
        if res.is_ok() {
            break;
        }
    }

    let mut dl_sparse = TestScene::default();
    dl_sparse.reset([256, 256], hex_linear(0x16161A));
    dl_sparse.generation = 5;
    for rect in [
        [0.0, 0.0, 20.0, 20.0],
        [200.0, 200.0, 20.0, 20.0],
        [200.0, 200.0, 20.0, 20.0],
        [200.0, 200.0, 20.0, 20.0],
        [0.0, 0.0, 20.0, 20.0],
    ] {
        dl_sparse.emit_quad(EffectQuad::solid(rect, [0.0; 4], [1.0; 4], 0, 0));
    }
    let mut r_sparse = MetalRenderer::new_headless(256, 256, BackendMode::Auto).expect("sparse r");
    let _ = r_sparse
        .render_frame(&dl_sparse.packet(), &atlas)
        .expect("sparse warmup");
    for op in 1..=32u64 {
        r_sparse.set_frame_damage(RenderDamage::Partial([0, 0, 50, 50]));
        r_sparse.tracker_ref().set_fail_on_op(op);
        let res = r_sparse.render_frame(&dl_sparse.packet(), &atlas);
        r_sparse.tracker_ref().set_fail_on_op(0);
        if res.is_ok() {
            break;
        }
    }

    let mut dl_trail_layer = TestScene::default();
    dl_trail_layer.reset([64, 64], hex_linear(0x16161A));
    dl_trail_layer.generation = 6;
    dl_trail_layer.push_layer([0.0, 0.0, 64.0, 64.0], 0.8, 0);
    dl_trail_layer.emit_quad(EffectQuad::solid(
        [4.0, 4.0, 20.0, 20.0],
        [0.0; 4],
        [1.0; 4],
        0,
        0,
    ));
    for op in 1..=32u64 {
        let mut r_trail =
            MetalRenderer::new_headless(64, 64, BackendMode::Auto).expect("trail layer r");
        r_trail.set_fail_encoder_on_op(op);
        let res = r_trail.render_frame(&dl_trail_layer.packet(), &atlas);
        r_trail.set_fail_encoder_on_op(0);
        if res.is_ok() {
            break;
        }
    }

    assert!(bench_metal_warm_binary_archive_init_us(1) > 0.0);
    assert!(bench_metal_first_frame_with_readback_us(1) > 0.0);
    let empty_atlas = EmptyAtlas;
    assert_eq!(empty_atlas.page_size(), 64);
    assert!(empty_atlas.page_ref(0).is_none());
    assert!(
        empty_atlas
            .for_each_dirty_rect_since(0, &mut |_| {})
            .is_some()
    );
}

#[test]
fn metal_static_backdrop_kawase_passes() {
    let extra = measure_metal_static_backdrop_kawase_passes();
    assert_eq!(extra, 0);
}

fn measure_metal_static_backdrop_kawase_passes() -> u64 {
    let mut r = MetalRenderer::new_headless(256, 256, BackendMode::Auto).expect("bd r");
    let mut dl1 = TestScene::default();
    dl1.reset([256, 256], hex_linear(DARK_CANVAS_HEX));
    dl1.generation = 1;
    dl1.emit_quad(EffectQuad {
        rect: [0.0, 0.0, 256.0, 256.0],
        radii: [0.0; 4],
        fills: [hex_linear(0x1E293B), [0.0; 4]],
        border_shadow: [[0.0; 4], [0.0; 4]],
        metrics: [0.0; 6],
        meta: [0, 0, 0, 0, 0, 0],
    });
    dl1.emit_backdrop_blur(BackdropBlurItem {
        rect: [16.0, 16.0, 96.0, 64.0],
        radii: [6.0; 4],
        blur_px: 8.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    });
    let atlas = TestAtlas::new(64, 4);
    let _ = r.render_frame(&dl1.packet(), &atlas).expect("bd frame 1");
    let single_passes = r.kawase_pass_count();

    let mut dl2 = dl1.clone();
    dl2.generation = 2;
    dl2.emit_backdrop_blur(BackdropBlurItem {
        rect: [140.0, 16.0, 96.0, 64.0],
        radii: [6.0; 4],
        blur_px: 8.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    });
    let _ = r.render_frame(&dl2.packet(), &atlas).expect("bd frame 2");
    let two_passes = r.kawase_pass_count() - single_passes;
    assert!(single_passes >= 2);
    two_passes.saturating_sub(single_passes)
}

#[test]
fn metal_telemetry_partial_damage_world_aabb_and_trim() {
    let mut atlas = TestAtlas::new(64, 4);
    assert!(
        atlas
            .alloc_upload(AtlasKind::Mask, 8, 8, &[255; 64])
            .is_some()
    );
    assert!(
        atlas
            .alloc_upload(AtlasKind::Color, 8, 8, &[200; 256])
            .is_some()
    );

    let mut r_cap = MetalRenderer::new_headless_with_capacity(
        128,
        128,
        128 + AUX_TARGET_QUANTUM * 2,
        128 + AUX_TARGET_QUANTUM * 2,
        BackendMode::Auto,
    )
    .expect("cap renderer");
    assert!(!r_cap.will_reconfigure_on_resize(128, 128));
    let mut dl_cap = TestScene::default();
    dl_cap.reset([128, 128], hex_linear(DARK_CANVAS_HEX));
    dl_cap.generation = 1;
    dl_cap.ambient_backdrop = Some(GpuAmbientBackdrop::default());
    dl_cap.push_layer([0.0, 0.0, 64.0, 64.0], 0.8, 0);
    dl_cap.emit_quad(EffectQuad::solid(
        [4.0, 4.0, 40.0, 40.0],
        [0.0; 4],
        [0.5; 4],
        0,
        0,
    ));
    dl_cap.pop_layer();
    dl_cap.emit_backdrop_blur(BackdropBlurItem {
        rect: [8.0, 8.0, 48.0, 48.0],
        radii: [4.0; 4],
        blur_px: 8.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    });
    let _ = r_cap
        .render_frame(&dl_cap.packet(), &atlas)
        .expect("cap frame");
    assert!(r_cap.trim_idle_resources().is_ok());

    let ctx_pres = acquire_shared_context(BackendMode::Auto).expect("ctx pres");
    let trim_layer = CAMetalLayer::new();
    trim_layer.setDevice(Some(&ctx_pres.device));
    trim_layer.setPixelFormat(MTLPixelFormat::BGRA8Unorm_sRGB);
    trim_layer.setDrawableSize(CGSize::new(640.0, 640.0));
    trim_layer.setMaximumDrawableCount(2);
    let mut r_pres_trim = MetalRenderer::new_with_presenter(BackendMode::Auto, &mut |c| {
        MetalPresenter::new(c, Retained::clone(&trim_layer), 640, 640, 1.0, None, None)
    })
    .expect("pres trim r");
    assert!(r_pres_trim.will_reconfigure_on_resize(128, 128));
    assert!(!r_pres_trim.will_reconfigure_on_resize(640, 640));
    let mut dl_640 = dl_cap.clone();
    dl_640.viewport_px = [640, 640];
    dl_640.generation = 2;
    dl_640.clips[0].rect = [0.0, 0.0, 640.0, 640.0];
    let _ = r_pres_trim
        .render_frame(&dl_640.packet(), &atlas)
        .expect("pres 640 frame");
    r_pres_trim.resize(128, 128).expect("pres resize 128");
    assert!(r_pres_trim.trim_idle_resources().is_ok());

    let mut r = MetalRenderer::new_headless(256, 256, BackendMode::Auto).expect("metal full r");
    let mut dl = TestScene::default();
    dl.reset([256, 256], hex_linear(DARK_CANVAS_HEX));
    dl.generation = 1;
    dl.ambient_backdrop = Some(GpuAmbientBackdrop::default());
    let clip_static = dl.push_clip([4.0, 4.0, 240.0, 240.0], [4.0; 4], 0);
    let m_affine = dl.push_motion(
        GpuMotionSlot {
            affine_row0: [1.0, 0.0, 4.0, 0.0],
            affine_row1: [0.0, 1.0, 4.0, 0.0],
            ..GpuMotionSlot::IDENTITY
        },
        true,
    );
    let m_zero_op = dl.push_motion(
        GpuMotionSlot {
            params: [0.0, 0.0, 0.0, 0.0],
            ..GpuMotionSlot::IDENTITY
        },
        false,
    );
    let img = Arc::new(DecodedImage::from_linear_premul_srgba8(
        2,
        2,
        Bytes::from_static(&[255; 16]),
    ));
    dl.images.push((ResourceId(77), img));
    dl.emit_quad(EffectQuad::solid(
        [10.0, 10.0, 80.0, 80.0],
        [4.0; 4],
        hex_linear(0x2563EB),
        clip_static,
        m_affine,
    ));
    dl.emit_tex_quad(
        TexQuad {
            rect: [16.0, 16.0, 24.0, 24.0],
            uv: [0.0, 0.0, 0.5, 0.5],
            color: [1.0; 4],
            radii: [0.0; 4],
            meta: [clip_static, m_affine, TexQuad::MODE_MASK, 0],
        },
        TexSource::Atlas(0),
    );
    dl.emit_tex_quad(
        TexQuad {
            rect: [44.0, 16.0, 24.0, 24.0],
            uv: [0.0, 0.0, 1.0, 1.0],
            color: [1.0; 4],
            radii: [2.0; 4],
            meta: [clip_static, m_affine, TexQuad::MODE_IMAGE, 0],
        },
        TexSource::Image(0),
    );
    dl.emit_backdrop_blur(BackdropBlurItem {
        rect: [12.0, 12.0, 72.0, 72.0],
        radii: [6.0; 4],
        blur_px: 8.0,
        clip_id: clip_static,
        motion_id: 0,
        pad: 0,
    });
    dl.push_layer([8.0, 8.0, 120.0, 120.0], 0.85, 0);
    dl.push_layer([12.0, 12.0, 64.0, 64.0], 0.9, 0);
    dl.emit_quad(EffectQuad::solid(
        [16.0, 16.0, 20.0, 20.0],
        [0.0; 4],
        [1.0; 4],
        0,
        0,
    ));
    dl.pop_layer();
    dl.emit_tex_quad(
        TexQuad {
            rect: [20.0, 20.0, 12.0, 12.0],
            uv: [0.0, 0.0, 0.5, 0.5],
            color: [1.0; 4],
            radii: [0.0; 4],
            meta: [0, m_affine, TexQuad::MODE_MASK, 0],
        },
        TexSource::Atlas(0),
    );
    dl.emit_tex_quad(
        TexQuad {
            rect: [20.0, 20.0, 0.0, 12.0],
            uv: [0.0; 4],
            color: [1.0; 4],
            radii: [0.0; 4],
            meta: [0, m_zero_op, TexQuad::MODE_MASK, 0],
        },
        TexSource::Atlas(0),
    );
    dl.emit_chart(ChartDrawItem {
        clip_id: 0,
        motion_id: m_affine,
        tess: Arc::new(TessellatedChart {
            vertices: vec![
                GpuChartVertex {
                    pos: [24.0, 64.0],
                    color: [1.0, 0.2, 0.2, 1.0],
                    aa_coord: 0.0,
                    aa_feather: 1.0,
                },
                GpuChartVertex {
                    pos: [56.0, 64.0],
                    color: [0.2, 1.0, 0.2, 1.0],
                    aa_coord: 0.5,
                    aa_feather: 1.0,
                },
                GpuChartVertex {
                    pos: [40.0, 32.0],
                    color: [0.2, 0.2, 1.0, 1.0],
                    aa_coord: 1.0,
                    aa_feather: 1.0,
                },
            ],
            indices: vec![0, 1, 2],
            glows: Vec::new(),
        }),
    });
    dl.emit_chart_glow(GpuChartGlow {
        bounds: [24.0, 32.0, 56.0, 64.0],
        color: [0.2, 0.9, 0.4, 0.8],
        geom_a: [24.0, 64.0, 56.0, 64.0],
        geom_b: [40.0, 32.0, 24.0, 64.0],
        geom_c: [1.0, 4.0, 0.0, 0.0],
        falloff: [1.0, 0.0, 0.0, 0.0],
        kind: 0,
        clip_id: 0,
        motion_id: m_affine,
        max_r: 4.0,
    });
    dl.emit_chart_glow(GpuChartGlow {
        bounds: [10.0, 10.0, 10.0, 10.0],
        color: [0.0; 4],
        geom_a: [0.0; 4],
        geom_b: [0.0; 4],
        geom_c: [0.0; 4],
        falloff: [0.0; 4],
        kind: 0,
        clip_id: 0,
        motion_id: m_zero_op,
        max_r: 0.0,
    });
    dl.emit_brand_loader(GpuBrandLoader {
        rect: [72.0, 72.0, 24.0, 24.0],
        opacity: 0.9,
        clip_id: 0,
        motion_id: m_affine,
        variant: 0,
    });
    dl.emit_brand_loader(GpuBrandLoader {
        rect: [72.0, 72.0, 24.0, 24.0],
        opacity: 0.0,
        clip_id: 0,
        motion_id: m_zero_op,
        variant: 0,
    });
    dl.emit_backdrop_blur(BackdropBlurItem {
        rect: [16.0, 16.0, 48.0, 48.0],
        radii: [4.0; 4],
        blur_px: 6.0,
        clip_id: 0,
        motion_id: m_affine,
        pad: 0,
    });
    dl.pop_layer();

    let _ = r.render_frame(&dl.packet(), &atlas).expect("full frame 1");
    r.set_frame_damage(RenderDamage::Partial([8, 8, 96, 96]));
    dl.generation = 2;
    let _ = r
        .render_frame(&dl.packet(), &atlas)
        .expect("partial frame 2");

    dl.emit_backdrop_blur(BackdropBlurItem {
        rect: [10.0, 10.0, 120.0, 120.0],
        radii: [4.0; 4],
        blur_px: 8.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    });
    r.set_frame_damage(RenderDamage::Full);
    dl.generation = 3;
    let _ = r.render_frame(&dl.packet(), &atlas).expect("full frame 3");

    let tel = r.gpu_telemetry();
    assert_eq!(tel.command_allocators, r.command_allocator_count());
    assert_eq!(tel.max_in_flight, r.max_observed_in_flight());
    assert_eq!(tel.committed_gpu_bytes, r.committed_gpu_bytes());
    assert_eq!(tel.gpu_alloc_count, r.gpu_resource_alloc_count());
    assert_eq!(tel.partial_scissor_frames, r.partial_scissor_frames());
    assert_eq!(tel.full_render_frames, r.full_render_frames());
    assert_eq!(tel.swapchain_recreate_count, r.swapchain_recreate_count());
    assert_eq!(tel.dirty_present_count, r.dirty_present_count());
    assert_eq!(tel.upload_arena_reallocs, r.upload_arena_realloc_count());
    assert!(r.partial_scissor_frames() >= 1);
    assert!(r.full_render_frames() >= 2);
    assert!(r.completed_fence() >= 3);
    assert!(r.last_gpu_time_us() >= 0.0);
}

#[test]
fn metal_r8_mask_bipolar_contrast_readback() {
    let mut atlas = TestAtlas::new(64, 2);
    let a0 = atlas
        .alloc_upload(AtlasKind::Mask, 8, 8, &[0u8; 64])
        .unwrap();
    let a128 = atlas
        .alloc_upload(AtlasKind::Mask, 8, 8, &[128u8; 64])
        .unwrap();
    let a255 = atlas
        .alloc_upload(AtlasKind::Mask, 8, 8, &[255u8; 64])
        .unwrap();
    let uv = |(_, x, y, w, h): (u16, u16, u16, u16, u16)| {
        let s = 64.0f32;
        [
            x as f32 / s,
            y as f32 / s,
            (x + w) as f32 / s,
            (y + h) as f32 / s,
        ]
    };

    for (bg_hex, fg_hex, mid_max) in [
        (0xDDD6C7u32, 0x151311u32, 140u8),
        (0x292930u32, 0xEDEBE6u32, 165u8),
    ] {
        let mut r = MetalRenderer::new_headless(64, 64, BackendMode::Auto).expect("headless");
        let mut dl = TestScene::default();
        dl.reset([64, 64], hex_linear(bg_hex));
        let fg = hex_linear(fg_hex);
        for (i, alloc) in [a0, a128, a255].into_iter().enumerate() {
            let x = 8.0 + i as f32 * 16.0;
            dl.emit_tex_quad(
                TexQuad {
                    rect: [x, 8.0, 8.0, 8.0],
                    uv: uv(alloc),
                    color: fg,
                    radii: [0.0; 4],
                    meta: [0, 0, TexQuad::MODE_MASK, 0],
                },
                TexSource::Atlas(alloc.0),
            );
        }
        let stats = r.render_frame(&dl.packet(), &atlas).expect("render mask");
        assert_eq!(stats.atlas_upload_bytes, 10 * 64);
        let img = r.readback().expect("readback");
        let bg_px = img.pixel_at(12, 12);
        let mid_px = img.pixel_at(28, 12);
        let fg_px = img.pixel_at(44, 12);
        let exp_bg = [
            ((bg_hex >> 16) & 0xFF) as u8,
            ((bg_hex >> 8) & 0xFF) as u8,
            (bg_hex & 0xFF) as u8,
        ];
        let exp_fg = [
            ((fg_hex >> 16) & 0xFF) as u8,
            ((fg_hex >> 8) & 0xFF) as u8,
            (fg_hex & 0xFF) as u8,
        ];
        for c in 0..3 {
            assert!(bg_px[c].abs_diff(exp_bg[c]) <= 1);
            assert!(mid_px[c] <= mid_max);
            assert!(fg_px[c].abs_diff(exp_fg[c]) <= 1);
        }
        assert!(mid_px[0] > exp_fg[0].min(exp_bg[0]) && mid_px[0] < exp_fg[0].max(exp_bg[0]));
    }
}

#[test]
fn metal_pso_bank_concurrent_try_get_waits_for_split_bg() {
    let ctx = acquire_shared_context(BackendMode::Auto).expect("metal ctx");
    let lib_a = compile_library(&ctx.device, &tier_a_source()).expect("lib_a");
    let lib_b = compile_library(&ctx.device, &tier_b_source()).expect("lib_b");
    let desc = build_pipeline_descriptor(P_CHART, &lib_a, Some(&lib_b), None).expect("desc");
    let pso = compile_pso_from_descriptor(&ctx.device, &desc).expect("pso");
    let send_pso = SendObj(pso);

    let slots: Arc<[PsoSlotCell; PSO_COUNT]> =
        Arc::new(std::array::from_fn(|_| PsoSlotCell::new()));
    let bg_slots = Arc::clone(&slots);
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let bg_handle = std::thread::spawn(move || {
        let _ = rx.recv();
        let p = send_pso;
        bg_slots[P_CHART].set(p.0);
        Ok(())
    });
    let bank = PsoBank::from_split(slots, bg_handle, false);
    let entered = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let mut workers = Vec::new();
        for _ in 0..4 {
            workers.push(scope.spawn(|| {
                entered.fetch_add(1, Ordering::Release);
                bank.try_get(P_CHART).map(|_| ())
            }));
        }
        while entered.load(Ordering::Acquire) < 4 {
            std::thread::yield_now();
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
        tx.send(()).unwrap();
        for w in workers {
            assert!(w.join().unwrap().is_ok());
        }
    });

    let err_slots: Arc<[PsoSlotCell; PSO_COUNT]> =
        Arc::new(std::array::from_fn(|_| PsoSlotCell::new()));
    let (err_tx, err_rx) = std::sync::mpsc::channel::<()>();
    let err_handle = std::thread::spawn(move || {
        let _ = err_rx.recv();
        Err(RenderError::DeviceInit("concurrent metal bg fail".into()))
    });
    let err_bank = PsoBank::from_split(err_slots, err_handle, false);
    let err_entered = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let mut workers = Vec::new();
        for _ in 0..4 {
            workers.push(scope.spawn(|| {
                err_entered.fetch_add(1, Ordering::Release);
                err_bank.try_get(P_CHART).map(|_| ())
            }));
        }
        while err_entered.load(Ordering::Acquire) < 4 {
            std::thread::yield_now();
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
        err_tx.send(()).unwrap();
        for w in workers {
            assert!(w.join().unwrap().is_err());
        }
    });

    let mut seen_tmps = Vec::new();
    for _ in 0..2 {
        serialize_binary_archive_atomic_with(
            std::path::Path::new("/tmp/metal_pso_race.metallib"),
            &mut |_| Ok(()),
            &mut |p| {
                seen_tmps.push(p.to_path_buf());
                Ok(())
            },
            &mut |_, _| Ok(()),
        )
        .unwrap();
    }
    assert_ne!(seen_tmps[0], seen_tmps[1]);
}
