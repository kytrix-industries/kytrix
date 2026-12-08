use std::{ffi::c_void, ptr::NonNull, sync::Arc, time::Instant};

use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_metal::{
    MTLBlitCommandEncoder, MTLBuffer, MTLClearColor, MTLCommandBuffer, MTLCommandBufferStatus,
    MTLCommandEncoder, MTLDevice, MTLDrawable, MTLIndexType, MTLLoadAction, MTLOrigin,
    MTLPixelFormat, MTLPrimitiveType, MTLRenderCommandEncoder, MTLRenderPassDescriptor,
    MTLResourceOptions, MTLScissorRect, MTLSize, MTLStoreAction, MTLTexture, MTLTextureDescriptor,
    MTLTextureUsage, MTLViewport,
};
use objc2_quartz_core::CAMetalDrawable;

#[cfg(test)]
use crate::paint::instance::InstanceBuffer;
#[cfg(any(test, feature = "test-support"))]
use crate::render::macos::readback::{Readback, ReadbackImage};
#[cfg(feature = "perf-probe")]
use crate::render::timer::GpuTimings;
use crate::{
    error::EngineError,
    math::{DevicePoint, DeviceRect, dp},
    paint::{
        atlas::AtlasKind,
        instance::{FrameOp, GLYPH_QUAD_BYTES, GLYPH_RUN_BYTES},
    },
    render::{
        chain::Palettes,
        compositor::{
            DamageRects, FramePlan, MAX_DRAW_PASSES, Plan, clamped_copy_metrics, rect_contains,
        },
        damage::MAX_DAMAGE_RECTS,
        frame::{BatchKind, DrawBatch, FramePayload, FrameSlot, MAX_FRAMES_IN_FLIGHT},
        layer::{
            DrawScope, DrawView, LAYER_UNIFORM_DWORDS, LayerOp, LayerPlan, LayerTargetKey,
            layer_composite_bounds, layer_composite_words, layer_slot,
        },
        macos::{
            atlas::AtlasTextures,
            core::{GpuCore, PersistLease},
            device::{Device, GpuObject, init_error, on_gpu_thread},
            geometry::GeometryRegistry,
            layer::LayerTargets,
            pipeline::{BlendMode, PipelineSet},
            present,
            queue::{InFlight, Queue},
            swapchain::MAXIMUM_DRAWABLE_COUNT,
        },
        retire::GpuResourceHandle,
        stats::{BlitMetrics, InstanceUpload},
        timer::{FrameTimings, GpuTimerSample, Section},
        uniform::RootUniform,
    },
    window::FrameIndex,
};

const ROOT_UNIFORM_BYTES: usize = 112;

fn surface_bytes(size: (u32, u32)) -> u64 {
    u64::from(size.0.max(1))
        .saturating_mul(u64::from(size.1.max(1)))
        .saturating_mul(4)
}

#[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
pub(crate) fn memory_breakdown(
    surface: (u32, u32),
    window_target: bool,
    layer_resident: u64,
) -> crate::window::resources::GpuMemoryBreakdown {
    let persist = crate::render::macos::core::persist_bytes(surface);
    let drawables = if window_target {
        surface_bytes(surface).saturating_mul(MAXIMUM_DRAWABLE_COUNT as u64)
    } else {
        0
    };
    crate::window::resources::GpuMemoryBreakdown::from_parts(0, persist, drawables, layer_resident)
}

#[cfg(test)]
pub(crate) fn target_bytes(surface: (u32, u32), window_target: bool, layer_resident: u64) -> u64 {
    memory_breakdown(surface, window_target, layer_resident).total_bytes
}

const FRAME_UNIFORM_DWORDS: usize = 8;

const LAYER_PUSH_BYTES: usize = (FRAME_UNIFORM_DWORDS + LAYER_UNIFORM_DWORDS as usize) * 4;

const PALETTE_BYTES: usize = 16;

const PALETTE_IDENTITY: [[f32; 4]; 8] = [
    [0.0, 0.0, 1.0, 1.0],
    [1.0, 0.0, 0.0, 0.0],
    [1.0, 1.0, 1.0, 1.0],
    [0.0, 0.0, 0.0, 0.0],
    [1.0, 1.0, 1.0, 1.0],
    [0.0, 0.0, 0.0, 0.0],
    [1.0, 1.0, 1.0, 1.0],
    [0.0, 0.0, 0.0, 0.0],
];

const TARGET_FORMAT: MTLPixelFormat = MTLPixelFormat::BGRA8Unorm_sRGB;

pub(crate) struct GpuRenderer {
    core: Arc<GpuCore>,
    persist_lease: PersistLease,
    device: Device,
    queue: Queue,
    pending_slot: Option<FrameSlot>,
    pipeline: Option<PipelineSet>,
    atlas: AtlasTextures,
    persist: Persist,
    drawable_syncs: DrawableSyncs,
    upload: UploadArena,
    clear_color: [f32; 4],
    surface: (u32, u32),
    scale: f32,
    geometry: GeometryRegistry,
    layer_targets: LayerTargets,
    palette: Option<Arc<Palettes>>,
    layer_ops: Option<Arc<[LayerOp]>>,
    fresh: bool,
    last_sequence: u64,
    window_target: bool,
    #[cfg(any(test, feature = "perf-probe"))]
    observed_stats: crate::render::RenderStats,
    #[cfg(feature = "perf-probe")]
    observed_timings: Option<GpuTimings>,
    #[cfg(any(test, feature = "test-support"))]
    readback: Readback,
}

unsafe impl Send for GpuRenderer {}

impl GpuRenderer {
    pub(crate) fn new_offscreen(size: (u32, u32)) -> Result<Self, EngineError> {
        let core = GpuCore::shared()?;
        Self::with_device(
            Device::new()?,
            core,
            Arc::new(InFlight::new()),
            size,
            false,
            [0.0; 4],
        )
    }

    pub(crate) fn new_window(
        device: Device,
        core: Arc<GpuCore>,
        in_flight: Arc<InFlight>,
        size: (u32, u32),
        background_linear: [f32; 4],
    ) -> Result<Self, EngineError> {
        Self::with_device(device, core, in_flight, size, true, background_linear)
    }

    fn with_device(
        device: Device,
        core: Arc<GpuCore>,
        in_flight: Arc<InFlight>,
        size: (u32, u32),
        window_target: bool,
        clear_color: [f32; 4],
    ) -> Result<Self, EngineError> {
        let size = (size.0.max(1), size.1.max(1));
        let queue = Queue::new(&device, in_flight)?;
        let mut device = device;
        let atlas = AtlasTextures::new(&mut device)?;
        let persist_lease = PersistLease::new(Arc::clone(&core), size)?;
        let persist = Persist::new(&mut device, size)?;
        let upload = UploadArena::new(&mut device)?;
        Ok(Self {
            core,
            persist_lease,
            device,
            queue,
            pipeline: None,
            atlas,
            persist,
            drawable_syncs: DrawableSyncs::new(),
            upload,
            clear_color,
            surface: size,
            scale: 1.0,
            geometry: GeometryRegistry::new(),
            layer_targets: LayerTargets::new(),
            palette: None,
            layer_ops: None,
            pending_slot: None,
            fresh: true,
            last_sequence: 0,
            window_target,
            #[cfg(any(test, feature = "perf-probe"))]
            observed_stats: crate::render::RenderStats::default(),
            #[cfg(feature = "perf-probe")]
            observed_timings: None,
            #[cfg(any(test, feature = "test-support"))]
            readback: Readback::new(),
        })
    }

    fn ensure_pipeline(&mut self) -> Result<(), EngineError> {
        if self.pipeline.is_some() {
            return Ok(());
        }
        let set = self
            .core
            .pipeline_set(TARGET_FORMAT, BlendMode::Premultiplied)?;
        self.pipeline = Some(set);
        Ok(())
    }

    fn debug_assert_gpu_thread(&self, entry: &'static str) {
        debug_assert!(
            !self.window_target || on_gpu_thread(),
            "Metal window target: {entry} may only run on the kytrix-metal thread"
        );
    }

    pub(crate) fn surface(&self) -> (u32, u32) {
        self.surface
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn layer_pool_report(&self) -> crate::render::layer::PoolMemoryReport {
        self.layer_targets.pool_report()
    }

    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    pub(crate) fn gpu_memory_breakdown(&self) -> crate::window::resources::GpuMemoryBreakdown {
        memory_breakdown(
            self.surface,
            self.window_target,
            self.layer_targets.resident_bytes(),
        )
    }

    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    pub(crate) fn gpu_target_bytes(&self) -> u64 {
        self.gpu_memory_breakdown().total_bytes
    }

    pub(crate) fn is_fresh(&self) -> bool {
        self.fresh
    }

    pub(crate) fn try_acquire_upload_slot(&mut self) -> Option<FrameSlot> {
        self.pending_slot = self.queue.try_acquire();
        self.pending_slot
    }

    pub(crate) fn release_upload_slot(&mut self) {
        if let Some(slot) = self.pending_slot.take() {
            self.queue.release(slot);
        }
    }

    pub(crate) fn prepare_target(&mut self, size: (u32, u32)) -> Result<bool, EngineError> {
        self.debug_assert_gpu_thread("prepare_target");
        let size = (size.0.max(1), size.1.max(1));
        if size == self.surface {
            return Ok(false);
        }
        self.persist_lease.resize(size)?;
        let old = self.persist.recreate(&mut self.device, size)?;
        self.queue.retire(self.last_sequence, old);
        self.surface = size;
        self.fresh = true;
        self.drawable_syncs.entries.clear();
        Ok(true)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn set_scale(&mut self, scale: f32) {
        self.scale = scale;
    }

    pub(crate) fn set_background_color(&mut self, linear: [f32; 4]) {
        self.debug_assert_gpu_thread("set_background_color");
        self.clear_color = linear;
    }

    pub(crate) fn submit_frame(
        &mut self,
        request: &crate::render::frame::FrameRequest,
        drawable: &ProtocolObject<dyn CAMetalDrawable>,
        frame: &mut FramePlan,
        completed: impl Fn(Retained<ProtocolObject<dyn MTLCommandBuffer>>) + Send + 'static,
    ) -> Result<(crate::render::RenderStats, Vec<GpuTimerSample>), EngineError> {
        debug_assert!(
            on_gpu_thread(),
            "Metal window frames may only be submitted on the kytrix-metal thread"
        );
        if let Some(error) = self.device.lost_error() {
            return Err(error);
        }
        self.scale = request.scale;
        let mut timings = FrameTimings::new();
        timings.reset(request.index);
        let (slot, command, stats) = self.record_frame(
            request.index,
            &request.payload,
            frame,
            Some(drawable),
            &mut timings,
        )?;
        let mtl_drawable: &ProtocolObject<dyn MTLDrawable> = drawable.as_ref();
        let present_started = Instant::now();
        present::present(&command, mtl_drawable);
        self.queue
            .submit(request.index, slot, &command, completed)?;
        self.fresh = false;
        frame.presented();
        self.last_sequence = slot.signal_value;
        timings.push(GpuTimerSample {
            section: Section::Present,
            cpu_ns: elapsed_ns(present_started),
            gpu_ns: 0,
        });
        debug_assert!(
            timings.samples().len() <= 3,
            "at most three sections per frame"
        );
        Ok((stats, timings.samples().to_vec()))
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn submit_snapshot(
        &mut self,
        index: FrameIndex,
        payload: &FramePayload,
        frame: &mut FramePlan,
        timings: &mut FrameTimings,
    ) -> Result<crate::render::RenderStats, EngineError> {
        if let Some(error) = self.device.lost_error() {
            return Err(error);
        }
        timings.reset(index);
        let (slot, command, stats) = self.record_frame(index, payload, frame, None, timings)?;
        if let Some(sample) = self
            .queue
            .submit_blocking(index, slot, &command, &mut self.device)?
        {
            timings.push(sample);
        }
        let present_started = Instant::now();
        self.fresh = false;
        frame.presented();
        self.last_sequence = slot.signal_value;
        timings.push(GpuTimerSample {
            section: Section::Present,
            cpu_ns: elapsed_ns(present_started),
            gpu_ns: 0,
        });
        #[cfg(feature = "perf-probe")]
        {
            let mut observed = stats;
            observed.frame = Some(index);
            self.note_observation(observed, timings);
            Ok(observed)
        }
        #[cfg(not(feature = "perf-probe"))]
        {
            #[cfg(test)]
            {
                self.observed_stats = stats;
            }
            Ok(stats)
        }
    }

    #[cfg(feature = "perf-probe")]
    pub(crate) fn observed_stats(&self) -> crate::render::RenderStats {
        self.observed_stats
    }

    #[cfg(feature = "perf-probe")]
    pub(crate) fn observed_timings(&self) -> Option<GpuTimings> {
        self.observed_timings
    }

    #[cfg(all(feature = "perf-probe", any(test, feature = "test-support")))]
    fn note_observation(&mut self, stats: crate::render::RenderStats, timings: &FrameTimings) {
        self.observed_stats = stats;
        self.observed_timings = timings.gpu_timings();
    }

    pub(crate) fn on_frame_completed(
        &mut self,
        index: FrameIndex,
        sequence: u64,
        buffer: &ProtocolObject<dyn MTLCommandBuffer>,
    ) -> Result<(Option<GpuTimerSample>, Option<FrameIndex>), EngineError> {
        debug_assert!(
            on_gpu_thread(),
            "command buffer completions may only be drained on the kytrix-metal thread"
        );
        if buffer.status() == MTLCommandBufferStatus::Error {
            return Err(self.queue.failure(index, buffer, &mut self.device));
        }
        Ok(self
            .queue
            .on_completed(index, sequence, buffer, &mut self.device))
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn readback(&mut self) -> Result<ReadbackImage, EngineError> {
        self.debug_assert_gpu_thread("readback");
        self.readback.capture(
            &self.device,
            &self.queue,
            self.persist.texture(),
            self.surface,
            0,
        )
    }

    #[cfg(test)]
    pub(crate) fn render_snapshot(
        &mut self,
        buffer: &InstanceBuffer,
        palette: Option<std::sync::Arc<crate::render::chain::Palettes>>,
        layers: Option<std::sync::Arc<[crate::render::layer::LayerOp]>>,
    ) -> Result<ReadbackImage, EngineError> {
        let mut payload = FramePayload::full(buffer, Vec::new(), Vec::new());
        payload.set_palette(palette);
        payload.set_layers(layers);
        let mut timings = FrameTimings::new();
        let mut frame = FramePlan::new(Plan::Full, true);
        self.submit_snapshot(FrameIndex::from_raw(1), &payload, &mut frame, &mut timings)?;
        self.readback()
    }

    pub(crate) fn queue_atlas_upload(
        &mut self,
        kind: AtlasKind,
        layer: u16,
        spec: crate::render::AtlasArraySpec,
        pixels: Vec<u8>,
        rects: crate::render::atlas::DirtyRects,
    ) {
        self.debug_assert_gpu_thread("queue_atlas_upload");
        self.atlas.queue_upload(kind, layer, spec, pixels, rects);
    }

    pub(crate) fn atlas_pending(&self, kind: AtlasKind) -> bool {
        self.atlas.pending(kind)
    }

    fn record_frame(
        &mut self,
        index: FrameIndex,
        payload: &FramePayload,
        frame: &FramePlan,
        drawable: Option<&ProtocolObject<dyn CAMetalDrawable>>,
        timings: &mut FrameTimings,
    ) -> Result<
        (
            FrameSlot,
            Retained<ProtocolObject<dyn MTLCommandBuffer>>,
            crate::render::RenderStats,
        ),
        EngineError,
    > {
        self.debug_assert_gpu_thread("record_frame");
        debug_assert_eq!(
            timings.frame(),
            index,
            "timings must be reset for this frame"
        );
        debug_assert!(
            !matches!(frame.plan(), Plan::Partial(damage) if damage.is_empty()),
            "a partial plan must carry a non-empty dirty set"
        );
        let frame_started = Instant::now();
        self.ensure_pipeline()?;
        let slot = match self.pending_slot.take() {
            Some(slot) => slot,
            None => self.queue.try_acquire().ok_or_else(|| EngineError::AppInit {
                detail: smol_str::format_smolstr!(
                    "record_frame could not acquire an upload slot (all {} slots busy on a synchronous path)",
                    crate::render::frame::MAX_FRAMES_IN_FLIGHT
                ),
            })?,
        };
        let command = self.queue.begin()?;
        let upload = self.upload.write(
            &mut self.device,
            &mut self.queue,
            slot.signal_value,
            slot.index,
            payload,
        )?;
        let instance_count = upload.instances;
        timings.push(GpuTimerSample {
            section: Section::Upload,
            cpu_ns: elapsed_ns(frame_started),
            gpu_ns: 0,
        });
        let mut full = frame.is_full();
        let mut draw_calls = 0u32;
        let mut layer_content_draws = 0u32;
        let mut geometry_uploaded_bytes = 0usize;
        let mut geometry_retired: Vec<GpuResourceHandle> = Vec::new();
        self.geometry.begin_frame();
        let _rebuilt = self
            .atlas
            .prepare(&mut self.device, &mut self.queue, slot.signal_value)?;
        if self.atlas.has_pending() {
            let blit = command
                .blitCommandEncoder()
                .ok_or_else(|| init_error("blitCommandEncoder(atlas)", "returned nil"))?;
            self.atlas.record_uploads(
                &mut self.device,
                &mut self.queue,
                slot.signal_value,
                slot.index,
                &blit,
            )?;
            blit.endEncoding();
        }
        if !payload.geometry().is_empty() {
            geometry_uploaded_bytes = self.geometry.prepare(
                &mut self.device,
                &command,
                payload.geometry(),
                &mut geometry_retired,
            )?;
        }
        if let Some(palette) = payload.palette() {
            self.palette = Some(Arc::clone(palette));
        }
        if let Some(layers) = payload.layers() {
            self.layer_ops = if layers.is_empty() {
                None
            } else {
                Some(Arc::clone(layers))
            };
        }
        let palette = self.palette.as_deref();
        let layers: &[LayerOp] = self.layer_ops.as_deref().unwrap_or(&[]);
        let layer_plan = palette.and_then(|palette| {
            LayerPlan::new(layers, palette, payload.ops(), payload.scroll(), self.scale)
        });
        let signal = slot.signal_value;
        let layer_pass = match &layer_plan {
            Some(plan) => self
                .layer_targets
                .sync(&mut self.device, &mut self.queue, signal, plan),
            None => {
                self.layer_targets.release_all(&mut self.queue, signal);
                false
            }
        };
        let forced_full = layer_pass
            && !full
            && layer_plan
                .as_ref()
                .is_some_and(|plan| plan.needs_full_damage(&self.layer_targets));
        if forced_full {
            full = true;
        }
        {
            let instances = self.upload.slot(slot.index).instances.clone();
            let (palette_buffer, alpha_buffer, layer_alpha_buffer, layer_transform_buffer) = (
                self.upload.slot(slot.index).palette(),
                self.upload.slot(slot.index).alpha(),
                self.upload.slot(slot.index).alpha(),
                self.upload.slot(slot.index).alpha(),
            );
            let bindings = PassBindings {
                pipeline: self
                    .pipeline
                    .as_ref()
                    .expect("ensure_pipeline must run before recording a frame"),
                slot: self.upload.slot(slot.index),
                palette: palette_buffer,
                alpha: alpha_buffer,
                layer_alpha: layer_alpha_buffer,
                layer_transform: layer_transform_buffer,
                atlas: &self.atlas,
                sampler: self.core.sampler(),
            };
            if let (true, Some(plan)) = (layer_pass, layer_plan.as_ref()) {
                layer_content_draws = draw_layer_contents(LayerContentPass {
                    command: &command,
                    bindings: &bindings,
                    layer_targets: &mut self.layer_targets,
                    geometry: &mut self.geometry,
                    instances: &instances,
                    payload,
                    layers,
                    plan,
                    palette,
                    scale: self.scale,
                    instance_count,
                })?;
            }
            let pass = MTLRenderPassDescriptor::new();
            let color = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
            color.setTexture(Some(self.persist.texture()));
            color.setLoadAction(if full {
                MTLLoadAction::Clear
            } else {
                MTLLoadAction::Load
            });
            color.setStoreAction(MTLStoreAction::Store);
            let [r, g, b, a] = self.clear_color;
            color.setClearColor(MTLClearColor {
                red: f64::from(r),
                green: f64::from(g),
                blue: f64::from(b),
                alpha: f64::from(a),
            });
            let encoder = command
                .renderCommandEncoderWithDescriptor(&pass)
                .ok_or_else(|| init_error("renderCommandEncoder", "returned nil"))?;
            let root = bind(&encoder, &bindings, self.surface, self.scale);
            let clear_draws = if full {
                0
            } else {
                match frame.plan() {
                    Plan::Partial(damage) => clear_damage_rects(
                        &encoder,
                        &bindings,
                        self.surface,
                        &damage,
                        self.clear_color,
                        root,
                    ),
                    Plan::Idle | Plan::Full => 0,
                }
            };
            draw_calls = draw_calls.saturating_add(clear_draws);
            let whole = [0, 0, self.surface.0 as i32, self.surface.1 as i32];
            let mut scene = ScenePass {
                encoder: &encoder,
                bindings: &bindings,
                layer_targets: &mut self.layer_targets,
                geometry: &mut self.geometry,
                instances: &instances,
                payload,
                layers,
                plan: layer_plan.as_ref(),
                layer_pass,
                palette,
                scale: self.scale,
                instance_count,
            };
            match full {
                true => {
                    encoder.setScissorRect(whole_scissor(self.surface));
                    draw_calls = draw_scene(&mut scene, root, whole)?;
                }
                false => match frame.plan() {
                    Plan::Idle | Plan::Full => {}
                    Plan::Partial(damage) => {
                        for rect in damage.as_slice() {
                            let Some(scissor) = clipped_rect(rect, self.surface) else {
                                continue;
                            };
                            encoder.setScissorRect(scissor);
                            draw_calls = draw_calls.saturating_add(draw_scene(
                                &mut scene,
                                root,
                                [
                                    rect.x0.value(),
                                    rect.y0.value(),
                                    rect.x1.value(),
                                    rect.y1.value(),
                                ],
                            )?);
                        }
                    }
                },
            }
            encoder.endEncoding();
        }
        draw_calls = draw_calls.saturating_add(layer_content_draws);
        for handle in geometry_retired {
            self.queue.retire(slot.signal_value, handle);
        }
        let mut blit_metrics = None;
        if let Some(drawable) = drawable {
            let target = drawable.texture();
            let damage = if forced_full {
                FrameDamage::Full
            } else {
                match frame.present_dirty() {
                    Some(damage) => FrameDamage::Partial(damage),
                    None => FrameDamage::Full,
                }
            };
            let damage_rects = match damage {
                FrameDamage::Full => 0,
                FrameDamage::Partial(damage) => {
                    u32::try_from(damage.as_slice().len()).unwrap_or(u32::MAX)
                }
            };
            let mtl_drawable: &ProtocolObject<dyn MTLDrawable> = drawable.as_ref();
            let copy = self.drawable_syncs.plan(
                mtl_drawable.drawableID(),
                (target.width() as u32, target.height() as u32),
                damage,
                self.surface,
            );
            let (copy_rects, blit_bytes) = match copy {
                DrawableCopy::Full => (1, surface_bytes(self.surface)),
                DrawableCopy::Rects(rects) => clamped_copy_metrics(&rects, self.surface),
            };
            blit_metrics = Some(BlitMetrics {
                damage_rects,
                copy_rects,
                blit_bytes,
                full_blit: matches!(copy, DrawableCopy::Full),
                present_full: matches!(damage, FrameDamage::Full),
            });
            let blit = command
                .blitCommandEncoder()
                .ok_or_else(|| init_error("blitCommandEncoder", "returned nil"))?;
            match copy {
                DrawableCopy::Full => blit_persist_rect(
                    &blit,
                    self.persist.texture(),
                    &target,
                    whole_scissor(self.surface),
                ),
                DrawableCopy::Rects(rects) => {
                    for rect in rects.as_slice() {
                        let Some(region) = clipped_rect(rect, self.surface) else {
                            continue;
                        };
                        blit_persist_rect(&blit, self.persist.texture(), &target, region);
                    }
                }
            }
            blit.endEncoding();
        }
        let (damage_rects, copy_rects, blit_bytes, full_blit, present_full) = match blit_metrics {
            Some(metrics) => (
                Some(metrics.damage_rects),
                Some(metrics.copy_rects),
                Some(metrics.blit_bytes),
                Some(metrics.full_blit),
                Some(metrics.present_full),
            ),
            None => (None, None, None, None, None),
        };
        #[cfg(not(feature = "perf-probe"))]
        let _ = (
            damage_rects,
            copy_rects,
            blit_bytes,
            full_blit,
            present_full,
        );
        let layer_stats = self.layer_targets.frame_layer_stats();
        Ok((
            slot,
            command,
            crate::render::RenderStats {
                draw_calls,
                instances: payload.drawn_instances() + payload.drawn_runs(),
                glyph_runs: payload.drawn_runs(),
                glyph_quads: payload.drawn_quads(),
                #[cfg(feature = "perf-probe")]
                batches: u32::try_from(payload.batches().len()).unwrap_or(u32::MAX),
                #[cfg(feature = "perf-probe")]
                clip_limit_hits: payload.clip_limit_hits(),
                #[cfg(feature = "perf-probe")]
                clip_limit_dropped: payload.clip_limit_dropped(),
                #[cfg(feature = "perf-probe")]
                expand_ns: payload.expand_ns(),
                #[cfg(feature = "perf-probe")]
                clip_draws: 0,
                #[cfg(feature = "perf-probe")]
                clip_baked_draws: 0,
                #[cfg(feature = "perf-probe")]
                clipped_px: 0,
                #[cfg(feature = "perf-probe")]
                approximate_clips: 0,
                #[cfg(feature = "perf-probe")]
                instance_bytes_uploaded: upload.instance_bytes,
                #[cfg(feature = "perf-probe")]
                glyph_run_bytes_uploaded: upload.glyph_run_bytes,
                #[cfg(feature = "perf-probe")]
                glyph_quad_bytes_uploaded: upload.glyph_quad_bytes,
                geometry_uploaded_bytes,
                cache_hits: layer_stats.hits,
                cache_misses: layer_stats.misses,
                cache_content_draws: layer_stats.content_draws,
                cache_evictions: layer_stats.evictions,
                #[cfg(feature = "perf-probe")]
                clip_ops: upload.clips,
                #[cfg(feature = "perf-probe")]
                damage_rects,
                #[cfg(feature = "perf-probe")]
                copy_rects,
                #[cfg(feature = "perf-probe")]
                blit_bytes,
                #[cfg(feature = "perf-probe")]
                full_blit,
                #[cfg(feature = "perf-probe")]
                present_full,
                #[cfg(feature = "perf-probe")]
                frame: None,
            },
        ))
    }
}

struct PassBindings<'a> {
    pipeline: &'a PipelineSet,
    slot: &'a UploadSlot,
    palette: &'a ProtocolObject<dyn MTLBuffer>,
    alpha: &'a ProtocolObject<dyn MTLBuffer>,
    layer_alpha: &'a ProtocolObject<dyn MTLBuffer>,
    layer_transform: &'a ProtocolObject<dyn MTLBuffer>,
    atlas: &'a AtlasTextures,
    sampler: &'a ProtocolObject<dyn objc2_metal::MTLSamplerState>,
}

fn bind(
    encoder: &ProtocolObject<dyn MTLRenderCommandEncoder>,
    bindings: &PassBindings<'_>,
    surface: (u32, u32),
    scale: f32,
) -> RootUniform {
    encoder.setRenderPipelineState(bindings.pipeline.quad());
    let buffers = bindings.slot;
    let root = root_uniform(surface, scale);
    unsafe {
        encoder.setVertexBytes_length_atIndex(
            NonNull::from(root.words()).cast::<c_void>(),
            ROOT_UNIFORM_BYTES,
            2,
        );
        encoder.setVertexBuffer_offset_atIndex(Some(&buffers.instances), 0, 0);
        encoder.setFragmentBuffer_offset_atIndex(Some(&buffers.instances), 0, 0);
        encoder.setFragmentBuffer_offset_atIndex(Some(&buffers.clips), 0, 1);
        encoder.setVertexBuffer_offset_atIndex(Some(&buffers.runs), 0, 3);
        encoder.setFragmentBuffer_offset_atIndex(Some(&buffers.runs), 0, 3);
        encoder.setVertexBuffer_offset_atIndex(Some(&buffers.quads), 0, 4);
        encoder.setFragmentBuffer_offset_atIndex(Some(&buffers.quads), 0, 4);
        encoder.setVertexBuffer_offset_atIndex(Some(bindings.palette), 0, 5);
        encoder.setVertexBuffer_offset_atIndex(Some(bindings.alpha), 0, 9);
        encoder.setFragmentBuffer_offset_atIndex(Some(bindings.alpha), 0, 9);
        encoder.setVertexBuffer_offset_atIndex(Some(bindings.layer_transform), 0, 11);
        encoder.setFragmentTexture_atIndex(Some(bindings.atlas.texture(AtlasKind::Glyph)), 0);
        encoder.setFragmentTexture_atIndex(Some(bindings.atlas.texture(AtlasKind::Image)), 1);
        encoder.setFragmentTexture_atIndex(Some(bindings.atlas.texture(AtlasKind::ColorGlyph)), 2);
        encoder.setFragmentSamplerState_atIndex(Some(bindings.sampler), 0);
        encoder.setViewport(MTLViewport {
            originX: 0.0,
            originY: 0.0,
            width: f64::from(surface.0),
            height: f64::from(surface.1),
            znear: 0.0,
            zfar: 1.0,
        });
    }
    root
}

fn clear_damage_rects(
    encoder: &ProtocolObject<dyn MTLRenderCommandEncoder>,
    bindings: &PassBindings<'_>,
    surface: (u32, u32),
    damage: &DamageRects,
    clear_color: [f32; 4],
    frame: RootUniform,
) -> u32 {
    let mut draws = 0u32;
    for rect in damage.as_slice() {
        let Some(scissor) = clipped_rect(rect, surface) else {
            continue;
        };
        if draws == 0 {
            encoder.setRenderPipelineState(bindings.pipeline.clear());
        }
        encoder.setScissorRect(scissor);
        let uniform = frame.with_clear_color(clear_color);
        unsafe {
            encoder.setVertexBytes_length_atIndex(
                NonNull::from(uniform.words()).cast::<c_void>(),
                ROOT_UNIFORM_BYTES,
                2,
            );
            encoder.setFragmentBytes_length_atIndex(
                NonNull::from(uniform.words()).cast::<c_void>(),
                ROOT_UNIFORM_BYTES,
                2,
            );
            encoder.drawPrimitives_vertexStart_vertexCount(MTLPrimitiveType::Triangle, 0, 3);
        }
        draws = draws.saturating_add(1);
    }
    draws
}

const DRAWABLE_SYNC_SLOTS: usize = MAXIMUM_DRAWABLE_COUNT;

#[derive(Clone, Copy, Debug)]
enum FrameDamage {
    Full,
    Partial(DamageRects),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DrawableCopy {
    Full,
    Rects(DamageRects),
}

#[derive(Clone, Copy, Debug)]
struct DrawableSyncState {
    covered: bool,
    pending: DamageRects,
    stale: bool,
}

impl DrawableSyncState {
    const fn new() -> Self {
        Self {
            covered: false,
            pending: DamageRects::new(),
            stale: false,
        }
    }

    fn take_copy(&mut self, frame: FrameDamage, surface: (u32, u32)) -> DrawableCopy {
        let copy = if !self.covered || self.stale {
            DrawableCopy::Full
        } else {
            match frame {
                FrameDamage::Full => DrawableCopy::Full,
                FrameDamage::Partial(damage) => {
                    let mut rects = self.pending;
                    merge_damage(&mut rects, &damage);
                    let surface_area = u64::from(surface.0).saturating_mul(u64::from(surface.1));
                    let (_, copy_bytes) = clamped_copy_metrics(&rects, surface);
                    if copy_bytes >= surface_area.saturating_mul(4) {
                        DrawableCopy::Full
                    } else {
                        DrawableCopy::Rects(rects)
                    }
                }
            }
        };
        *self = Self {
            covered: true,
            pending: DamageRects::new(),
            stale: false,
        };
        copy
    }

    fn record_missed(&mut self, frame: FrameDamage) {
        match frame {
            FrameDamage::Full => {
                self.stale = true;
                self.pending = DamageRects::new();
            }
            FrameDamage::Partial(damage) if !self.stale => merge_damage(&mut self.pending, &damage),
            FrameDamage::Partial(_) => {}
        }
    }
}

fn merge_damage(pending: &mut DamageRects, damage: &DamageRects) {
    for rect in damage.as_slice() {
        if pending
            .as_slice()
            .iter()
            .any(|existing| rect_contains(*existing, *rect))
        {
            continue;
        }
        if pending.push(*rect) {
            continue;
        }
        pending.coalesce(MAX_DAMAGE_RECTS - MAX_DRAW_PASSES);
        assert!(
            pending.push(*rect),
            "a frame's damage set exceeds the draw-pass budget"
        );
    }
}

struct DrawableSyncs {
    entries: Vec<DrawableEntry>,
}

struct DrawableEntry {
    id: usize,
    state: DrawableSyncState,
}

impl DrawableSyncs {
    fn new() -> Self {
        Self {
            entries: Vec::with_capacity(DRAWABLE_SYNC_SLOTS),
        }
    }

    fn plan(
        &mut self,
        id: usize,
        size: (u32, u32),
        frame: FrameDamage,
        surface: (u32, u32),
    ) -> DrawableCopy {
        if size != surface {
            self.entries.clear();
            return DrawableCopy::Full;
        }
        let current = match self.entries.iter().position(|entry| entry.id == id) {
            Some(index) => {
                if index + 1 != self.entries.len() {
                    let entry = self.entries.remove(index);
                    self.entries.push(entry);
                }
                self.entries.len() - 1
            }
            None => {
                if self.entries.len() == DRAWABLE_SYNC_SLOTS {
                    self.entries.remove(0);
                }
                self.entries.push(DrawableEntry {
                    id,
                    state: DrawableSyncState::new(),
                });
                self.entries.len() - 1
            }
        };
        let copy = self.entries[current].state.take_copy(frame, surface);
        for (index, entry) in self.entries.iter_mut().enumerate() {
            if index != current {
                entry.state.record_missed(frame);
            }
        }
        copy
    }
}

struct Persist {
    texture: Retained<ProtocolObject<dyn MTLTexture>>,
    handle: GpuResourceHandle,
}

impl Persist {
    fn new(device: &mut Device, size: (u32, u32)) -> Result<Self, EngineError> {
        let texture = create_target(device, size)?;
        let handle = device.allocate(GpuObject::Texture(texture.clone()));
        Ok(Self { texture, handle })
    }

    fn recreate(
        &mut self,
        device: &mut Device,
        size: (u32, u32),
    ) -> Result<GpuResourceHandle, EngineError> {
        let texture = create_target(device, size)?;
        let handle = device.allocate(GpuObject::Texture(texture.clone()));
        let old = std::mem::replace(&mut self.handle, handle);
        self.texture = texture;
        Ok(old)
    }

    fn texture(&self) -> &ProtocolObject<dyn MTLTexture> {
        &self.texture
    }
}

fn create_target(
    device: &Device,
    size: (u32, u32),
) -> Result<Retained<ProtocolObject<dyn MTLTexture>>, EngineError> {
    let descriptor = unsafe {
        MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
            MTLPixelFormat::BGRA8Unorm_sRGB,
            size.0.max(1) as usize,
            size.1.max(1) as usize,
            false,
        )
    };
    descriptor.setUsage(MTLTextureUsage::RenderTarget);
    descriptor.setStorageMode(objc2_metal::MTLStorageMode::Private);
    device
        .raw()
        .newTextureWithDescriptor(&descriptor)
        .ok_or_else(|| init_error("newTextureWithDescriptor(persist)", "returned nil"))
}

struct UploadArena {
    slots: Vec<UploadSlot>,
}

struct UploadSlot {
    instances: Retained<ProtocolObject<dyn MTLBuffer>>,
    instance_handle: GpuResourceHandle,
    instance_capacity: u32,
    clips: Retained<ProtocolObject<dyn MTLBuffer>>,
    clip_handle: GpuResourceHandle,
    clip_capacity: u32,
    runs: Retained<ProtocolObject<dyn MTLBuffer>>,
    run_handle: GpuResourceHandle,
    run_capacity: u32,
    quads: Retained<ProtocolObject<dyn MTLBuffer>>,
    quad_handle: GpuResourceHandle,
    quad_capacity: u32,
    palette: Retained<ProtocolObject<dyn MTLBuffer>>,
    palette_handle: GpuResourceHandle,
    palette_capacity: u32,
    palette_epoch: u32,
    alpha: Retained<ProtocolObject<dyn MTLBuffer>>,
    alpha_handle: GpuResourceHandle,
    alpha_capacity: u32,
    alpha_epoch: u32,
    instance_epoch: u32,
    #[cfg(test)]
    instance_uploads: u32,
}

impl UploadSlot {
    fn palette(&self) -> &ProtocolObject<dyn MTLBuffer> {
        &self.palette
    }

    fn alpha(&self) -> &ProtocolObject<dyn MTLBuffer> {
        &self.alpha
    }
}

impl UploadArena {
    fn new(device: &mut Device) -> Result<Self, EngineError> {
        let mut slots = Vec::with_capacity(MAX_FRAMES_IN_FLIGHT);
        for _ in 0..MAX_FRAMES_IN_FLIGHT {
            let instances =
                create_upload(device, 256 * crate::paint::instance::PRIMITIVE_BYTES as u64)?;
            let instance_handle = device.allocate(GpuObject::Buffer(instances.clone()));
            let clips = create_upload(device, 8 * 48)?;
            let clip_handle = device.allocate(GpuObject::Buffer(clips.clone()));
            let runs = create_upload(device, 16 * GLYPH_RUN_BYTES as u64)?;
            let run_handle = device.allocate(GpuObject::Buffer(runs.clone()));
            let quads = create_upload(device, 64 * GLYPH_QUAD_BYTES as u64)?;
            let quad_handle = device.allocate(GpuObject::Buffer(quads.clone()));
            let palette = create_upload(device, 64 * PALETTE_BYTES as u64)?;
            let palette_handle = device.allocate(GpuObject::Buffer(palette.clone()));
            let alpha = create_upload(device, 64 * PALETTE_BYTES as u64)?;
            let alpha_handle = device.allocate(GpuObject::Buffer(alpha.clone()));
            write_upload(&alpha, bytemuck::cast_slice(&[[1.0f32; 4]; 64]));
            slots.push(UploadSlot {
                instances,
                instance_handle,
                instance_capacity: 256,
                clips,
                clip_handle,
                clip_capacity: 8,
                runs,
                run_handle,
                run_capacity: 16,
                quads,
                quad_handle,
                quad_capacity: 64,
                palette,
                palette_handle,
                palette_capacity: 64,
                palette_epoch: u32::MAX,
                alpha,
                alpha_handle,
                alpha_capacity: 64,
                alpha_epoch: u32::MAX,
                instance_epoch: u32::MAX,
                #[cfg(test)]
                instance_uploads: 0,
            });
        }
        Ok(Self { slots })
    }

    fn slot(&self, slot: usize) -> &UploadSlot {
        &self.slots[slot]
    }

    fn write(
        &mut self,
        device: &mut Device,
        queue: &mut Queue,
        sequence: u64,
        slot: usize,
        payload: &FramePayload,
    ) -> Result<InstanceUpload, EngineError> {
        let instance_count = payload.instance_count();
        let run_count = payload.run_count();
        let quad_count = payload.quad_count();
        let clip_count = payload
            .clips()
            .len()
            .min(crate::render::frame::MAX_CLIP_ENTRIES) as u32;
        let palette = payload.palette();
        let palette_count = palette.map_or(8, |palette| palette.device_transforms().len() as u32);
        let mut capacity_grew = false;
        if instance_count > self.slots[slot].instance_capacity {
            let capacity = instance_count.next_power_of_two().max(256);
            let buffer = create_upload(
                device,
                u64::from(capacity) * crate::paint::instance::PRIMITIVE_BYTES as u64,
            )?;
            let handle = device.allocate(GpuObject::Buffer(buffer.clone()));
            let old = self.slots[slot].instance_handle;
            self.slots[slot].instances = buffer;
            self.slots[slot].instance_handle = handle;
            self.slots[slot].instance_capacity = capacity;
            queue.retire(sequence, old);
            capacity_grew = true;
        }
        if clip_count > self.slots[slot].clip_capacity {
            let capacity = clip_count.next_power_of_two().max(8);
            let buffer = create_upload(device, u64::from(capacity) * 48)?;
            let handle = device.allocate(GpuObject::Buffer(buffer.clone()));
            let old = self.slots[slot].clip_handle;
            self.slots[slot].clips = buffer;
            self.slots[slot].clip_handle = handle;
            self.slots[slot].clip_capacity = capacity;
            queue.retire(sequence, old);
            capacity_grew = true;
        }
        if run_count > self.slots[slot].run_capacity {
            let capacity = run_count.next_power_of_two().max(16);
            let buffer = create_upload(device, u64::from(capacity) * GLYPH_RUN_BYTES as u64)?;
            let handle = device.allocate(GpuObject::Buffer(buffer.clone()));
            let old = self.slots[slot].run_handle;
            self.slots[slot].runs = buffer;
            self.slots[slot].run_handle = handle;
            self.slots[slot].run_capacity = capacity;
            queue.retire(sequence, old);
            capacity_grew = true;
        }
        if quad_count > self.slots[slot].quad_capacity {
            let capacity = quad_count.next_power_of_two().max(64);
            let buffer = create_upload(device, u64::from(capacity) * GLYPH_QUAD_BYTES as u64)?;
            let handle = device.allocate(GpuObject::Buffer(buffer.clone()));
            let old = self.slots[slot].quad_handle;
            self.slots[slot].quads = buffer;
            self.slots[slot].quad_handle = handle;
            self.slots[slot].quad_capacity = capacity;
            queue.retire(sequence, old);
            capacity_grew = true;
        }
        if palette_count > self.slots[slot].palette_capacity {
            let capacity = palette_count.next_power_of_two().max(64);
            let buffer = create_upload(device, u64::from(capacity) * PALETTE_BYTES as u64)?;
            let handle = device.allocate(GpuObject::Buffer(buffer.clone()));
            let old = self.slots[slot].palette_handle;
            self.slots[slot].palette = buffer;
            self.slots[slot].palette_handle = handle;
            self.slots[slot].palette_capacity = capacity;
            self.slots[slot].palette_epoch = u32::MAX;
            queue.retire(sequence, old);
            capacity_grew = true;
        }
        let alpha_count = palette.map_or(0, |palette| palette.alpha_table_len());
        if alpha_count > self.slots[slot].alpha_capacity {
            let capacity = alpha_count.next_power_of_two().max(64);
            let buffer = create_upload(device, u64::from(capacity) * PALETTE_BYTES as u64)?;
            let handle = device.allocate(GpuObject::Buffer(buffer.clone()));
            let old = self.slots[slot].alpha_handle;
            self.slots[slot].alpha = buffer;
            self.slots[slot].alpha_handle = handle;
            self.slots[slot].alpha_capacity = capacity;
            self.slots[slot].alpha_epoch = u32::MAX;
            queue.retire(sequence, old);
            capacity_grew = true;
        }
        let upload_instances = crate::render::frame::should_upload_instances(
            payload.content_epoch(),
            self.slots[slot].instance_epoch,
            capacity_grew,
        );
        #[cfg(feature = "perf-probe")]
        let mut uploaded = crate::render::stats::glyph_upload_bytes(0, 0, 0);
        if upload_instances {
            let instances = payload.instance_bytes();
            let runs = payload.run_bytes();
            let quads = payload.quad_bytes();
            #[cfg(feature = "perf-probe")]
            {
                uploaded = crate::render::stats::glyph_upload_bytes(
                    instances.len(),
                    runs.len(),
                    quads.len(),
                );
            }
            write_upload(&self.slots[slot].instances, instances);
            write_upload(&self.slots[slot].runs, runs);
            write_upload(&self.slots[slot].quads, quads);
            write_upload(
                &self.slots[slot].clips,
                payload.clip_bytes_bounded(crate::render::frame::MAX_CLIP_ENTRIES),
            );
            #[cfg(test)]
            {
                self.slots[slot].instance_uploads += 1;
            }
        }
        if let Some(palette) = palette
            && self.slots[slot].palette_epoch != palette.epoch()
        {
            write_upload(
                &self.slots[slot].palette,
                bytemuck::cast_slice(palette.device_transforms()),
            );
            self.slots[slot].palette_epoch = palette.epoch();
        } else if palette.is_none() {
            unsafe {
                std::ptr::copy_nonoverlapping(
                    PALETTE_IDENTITY.as_ptr().cast::<u8>(),
                    self.slots[slot].palette.contents().as_ptr().cast::<u8>(),
                    PALETTE_IDENTITY.len() * PALETTE_BYTES,
                );
            }
        }
        match palette {
            Some(palette) => {
                if self.slots[slot].alpha_epoch != palette.epoch() {
                    let destination = self.slots[slot].alpha.contents().as_ptr().cast::<u8>();
                    for index in 0..alpha_count {
                        let entry = palette.alpha_table_entry(index);
                        unsafe {
                            std::ptr::copy_nonoverlapping(
                                entry.as_ptr().cast::<u8>(),
                                destination.add(index as usize * PALETTE_BYTES),
                                PALETTE_BYTES,
                            );
                        }
                    }
                    self.slots[slot].alpha_epoch = palette.epoch();
                }
            }
            None => {
                if self.slots[slot].alpha_epoch != u32::MAX {
                    write_upload(
                        &self.slots[slot].alpha,
                        bytemuck::cast_slice(&[[1.0f32; 4]; 64]),
                    );
                    self.slots[slot].alpha_epoch = u32::MAX;
                }
            }
        }
        if upload_instances {
            self.slots[slot].instance_epoch = payload.content_epoch();
        }
        let mut upload = InstanceUpload::new(instance_count, run_count, quad_count, clip_count);
        upload.palette = palette_count;
        #[cfg(feature = "perf-probe")]
        let upload = upload.with_uploaded_bytes(uploaded);
        Ok(upload)
    }
}

fn create_upload(
    device: &Device,
    bytes: u64,
) -> Result<Retained<ProtocolObject<dyn MTLBuffer>>, EngineError> {
    device
        .raw()
        .newBufferWithLength_options(bytes as usize, MTLResourceOptions::StorageModeShared)
        .ok_or_else(|| init_error("newBufferWithLength_options(upload)", "returned nil"))
}

fn write_upload(buffer: &ProtocolObject<dyn MTLBuffer>, bytes: &[u8]) {
    if bytes.is_empty() {
        return;
    }
    unsafe {
        std::ptr::copy_nonoverlapping(
            bytes.as_ptr(),
            buffer.contents().as_ptr().cast::<u8>(),
            bytes.len(),
        );
    }
}

fn geometry_root(
    frame: RootUniform,
    draw: &crate::paint::instance::GeometryDrawGpu,
    clip_index: u32,
    clip_rect: [u32; 4],
) -> RootUniform {
    let rect = if clip_index == 0 {
        [0.0, 0.0, frame.words()[0], frame.words()[1]]
    } else {
        let x0 = f32::from_bits(clip_rect[0]);
        let y0 = f32::from_bits(clip_rect[1]);
        let x1 = f32::from_bits(clip_rect[2]);
        let y1 = f32::from_bits(clip_rect[3]);
        [x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0)]
    };
    RootUniform::geometry(frame, draw.transform, draw.color, clip_index, rect)
}

fn root_uniform(surface: (u32, u32), scale: f32) -> RootUniform {
    RootUniform::frame(surface.0 as f32, surface.1 as f32, scale)
}

fn scrolled_batch_bounds(batch: &DrawBatch, scroll: &[[f32; 2]]) -> DeviceRect {
    let offset = scroll
        .get(batch.scroll as usize)
        .copied()
        .unwrap_or([0.0, 0.0]);
    batch.bounds.translate(DevicePoint::new(
        dp(offset[0].round() as i32),
        dp(offset[1].round() as i32),
    ))
}

fn draw_ops(
    encoder: &ProtocolObject<dyn MTLRenderCommandEncoder>,
    instances: &Retained<ProtocolObject<dyn MTLBuffer>>,
    transform_palette: &ProtocolObject<dyn MTLBuffer>,
    payload: &FramePayload,
    instance_count: u32,
    scissor: [i32; 4],
    root: RootUniform,
    pipeline: &PipelineSet,
    geometry: &mut GeometryRegistry,
    palette: Option<&Palettes>,
    view: DrawView,
) -> Result<u32, EngineError> {
    let mut draw_calls = 0u32;
    let shift = view.shift();
    let device_scissor = [
        scissor[0] - shift[0],
        scissor[1] - shift[1],
        scissor[2] - shift[0],
        scissor[3] - shift[1],
    ];
    let scissor_bounds = DeviceRect::from_edges(
        dp(device_scissor[0]),
        dp(device_scissor[1]),
        dp(device_scissor[2]),
        dp(device_scissor[3]),
    );
    unsafe {
        encoder.setVertexBuffer_offset_atIndex(Some(transform_palette), 0, 5);
    }
    let batches = payload.batches();
    for batch in batches {
        if batch.first_op as usize >= view.end
            || (batch.first_op + batch.op_len) as usize <= view.start
        {
            continue;
        }
        debug_assert!(
            batch.first_op as usize >= view.start
                && (batch.first_op + batch.op_len) as usize <= view.end,
            "批次不得跨 DrawView 边界"
        );
        let layer_of_op = palette.map_or(0, |palette| palette.layer_of(batch.effect));
        match view.scope {
            DrawScope::All => {}
            DrawScope::Unlayered => {
                if layer_of_op != 0 {
                    continue;
                }
            }
            DrawScope::Layer(index) => {
                if layer_of_op != index {
                    continue;
                }
            }
        }
        if payload.bounds_reliable()
            && !scrolled_batch_bounds(batch, payload.scroll()).overlaps_inclusive(scissor_bounds)
        {
            continue;
        }
        let alpha_index = match batch.effect {
            crate::paint::scene::CHUNK_EFFECT_NONE => 0,
            effect => effect.saturating_add(1),
        };
        let alpha_content = matches!(view.scope, DrawScope::Layer(_));
        match batch.kind {
            BatchKind::Instances => {
                let (start, len, scroll) = (batch.start, batch.count, batch.scroll);
                if len == 0 {
                    continue;
                }
                debug_assert!(start.saturating_add(len) <= instance_count);
                let base_scroll = payload
                    .scroll()
                    .get(scroll as usize)
                    .copied()
                    .unwrap_or([0.0, 0.0]);
                let scroll_offset = [
                    base_scroll[0] + view.offset[0],
                    base_scroll[1] + view.offset[1],
                ];
                let uniform = root
                    .with_instance_base(start)
                    .with_scroll(scroll_offset)
                    .with_palette_alpha(alpha_index, alpha_content);
                let narrowed = crate::paint::instance::scrolled_scissor(
                    payload.scroll_clip(),
                    scroll,
                    device_scissor,
                )
                .map(|rect| {
                    [
                        rect[0] + shift[0],
                        rect[1] + shift[1],
                        rect[2] + shift[0],
                        rect[3] + shift[1],
                    ]
                });
                if let Some(rect) = narrowed {
                    if rect[0] >= rect[2] || rect[1] >= rect[3] {
                        continue;
                    }
                    encoder.setScissorRect(scissor_rect(rect));
                }
                unsafe {
                    encoder.setRenderPipelineState(pipeline.quad());
                    encoder.setVertexBytes_length_atIndex(
                        NonNull::from(uniform.words()).cast::<c_void>(),
                        ROOT_UNIFORM_BYTES,
                        2,
                    );
                    encoder.drawPrimitives_vertexStart_vertexCount_instanceCount_baseInstance(
                        MTLPrimitiveType::TriangleStrip,
                        0usize,
                        4usize,
                        len as usize,
                        0usize,
                    );
                }
                if narrowed.is_some() {
                    encoder.setScissorRect(scissor_rect(scissor));
                }
                draw_calls = draw_calls.saturating_add(1);
            }
            BatchKind::GlyphRun => {
                let (run, quad_base, quads, scroll) =
                    (batch.start, batch.quad_base, batch.count, batch.scroll);
                if quads == 0 {
                    continue;
                }
                let base_scroll = payload
                    .scroll()
                    .get(scroll as usize)
                    .copied()
                    .unwrap_or([0.0, 0.0]);
                let scroll_offset = [
                    base_scroll[0] + view.offset[0],
                    base_scroll[1] + view.offset[1],
                ];
                let uniform = root
                    .with_instance_base(run)
                    .with_quad_base(quad_base)
                    .with_scroll(scroll_offset)
                    .with_palette_alpha(alpha_index, alpha_content);
                let narrowed = crate::paint::instance::scrolled_scissor(
                    payload.scroll_clip(),
                    scroll,
                    device_scissor,
                )
                .map(|rect| {
                    [
                        rect[0] + shift[0],
                        rect[1] + shift[1],
                        rect[2] + shift[0],
                        rect[3] + shift[1],
                    ]
                });
                if let Some(rect) = narrowed {
                    if rect[0] >= rect[2] || rect[1] >= rect[3] {
                        continue;
                    }
                    encoder.setScissorRect(scissor_rect(rect));
                }
                unsafe {
                    encoder.setRenderPipelineState(pipeline.quad_run());
                    encoder.setVertexBytes_length_atIndex(
                        NonNull::from(uniform.words()).cast::<c_void>(),
                        ROOT_UNIFORM_BYTES,
                        2,
                    );
                    encoder.drawPrimitives_vertexStart_vertexCount_instanceCount_baseInstance(
                        MTLPrimitiveType::Triangle,
                        0usize,
                        6 * quads as usize,
                        1usize,
                        0usize,
                    );
                }
                if narrowed.is_some() {
                    encoder.setScissorRect(scissor_rect(scissor));
                }
                draw_calls = draw_calls.saturating_add(1);
            }
            BatchKind::Geometry => {
                let Some(FrameOp::Geometry {
                    index,
                    clip_index,
                    clip_rect,
                    ..
                }) = payload.ops().get(batch.start as usize).copied()
                else {
                    debug_assert!(false, "geometry 批次必须指向 Geometry op");
                    continue;
                };
                let draw = payload.geometry().get(index as usize).ok_or_else(|| {
                    EngineError::GeometryRegister {
                        detail: smol_str::format_smolstr!("geometry op index {index} out of range"),
                    }
                })?;
                geometry.touch(draw.id);
                let entry = geometry
                    .get(draw.id)
                    .ok_or_else(|| EngineError::GeometryRegister {
                        detail: smol_str::format_smolstr!(
                            "geometry {}:{} was not prepared before drawing",
                            draw.id.index(),
                            draw.id.generation()
                        ),
                    })?;
                let args = draw.draw_indexed(entry.index_count())?;
                let layer_frame = match view.scope {
                    DrawScope::Layer(_) => root.with_scroll(view.offset),
                    DrawScope::All | DrawScope::Unlayered => root,
                };
                let uniform = geometry_root(layer_frame, draw, clip_index, clip_rect)
                    .with_palette_alpha(alpha_index, alpha_content);
                debug_assert_eq!(args.base_vertex, 0, "Metal 没有 base vertex 参数");
                let index_offset = entry.index_offset()
                    + args.first_index as usize * entry.index_type().size() as usize;
                let index_count = args.count as usize;
                unsafe {
                    encoder.setRenderPipelineState(pipeline.geometry(entry.pipeline()));
                    encoder.setVertexBytes_length_atIndex(
                        NonNull::from(uniform.words()).cast::<c_void>(),
                        ROOT_UNIFORM_BYTES,
                        2,
                    );
                    encoder.setVertexBuffer_offset_atIndex(
                        Some(geometry.vertex_buffer()),
                        entry.vertex_offset(),
                        0,
                    );
                    encoder.setFragmentBytes_length_atIndex(
                        NonNull::from(uniform.words()).cast::<c_void>(),
                        ROOT_UNIFORM_BYTES,
                        2,
                    );
                    encoder
                        .drawIndexedPrimitives_indexCount_indexType_indexBuffer_indexBufferOffset(
                            metal_topology(entry.topology()),
                            index_count,
                            metal_index_type(entry.index_type()),
                            geometry.index_buffer(),
                            index_offset,
                        );
                    encoder.setVertexBuffer_offset_atIndex(Some(instances), 0, 0);
                }
                draw_calls = draw_calls.saturating_add(1);
            }
        }
    }
    Ok(draw_calls)
}

struct LayerContentPass<'a> {
    command: &'a ProtocolObject<dyn MTLCommandBuffer>,
    bindings: &'a PassBindings<'a>,
    layer_targets: &'a mut LayerTargets,
    geometry: &'a mut GeometryRegistry,
    instances: &'a Retained<ProtocolObject<dyn MTLBuffer>>,
    payload: &'a FramePayload,
    layers: &'a [LayerOp],
    plan: &'a LayerPlan,
    palette: Option<&'a Palettes>,
    scale: f32,
    instance_count: u32,
}

fn draw_layer_contents(pass: LayerContentPass<'_>) -> Result<u32, EngineError> {
    let LayerContentPass {
        command,
        bindings,
        layer_targets,
        geometry,
        instances,
        payload,
        layers,
        plan,
        palette,
        scale,
        instance_count,
    } = pass;
    if !layer_targets.active() {
        return Ok(0);
    }
    let ops_len = payload.ops().len();
    let mut draws = 0u32;
    for entry in plan.draw_order() {
        if !layer_targets.needs_content(entry.target, entry.content) {
            layer_targets.note_content_reused();
            continue;
        }
        let layer = layers
            .get(entry.layer)
            .ok_or_else(|| EngineError::AppInit {
                detail: smol_str::SmolStr::new_static("layer plan entry without a layer op"),
            })?;
        let size = layer.target.physical_size();
        if size[0] == 0 || size[1] == 0 {
            return Ok(draws);
        }
        let origin = layer.target.physical_origin();
        let offset = [-(origin[0] as f32), -(origin[1] as f32)];
        let Some(texture) = layer_targets.texture(entry.target) else {
            return Ok(draws);
        };
        let descriptor = MTLRenderPassDescriptor::new();
        let color = unsafe { descriptor.colorAttachments().objectAtIndexedSubscript(0) };
        color.setTexture(Some(texture));
        color.setLoadAction(MTLLoadAction::Clear);
        color.setStoreAction(MTLStoreAction::Store);
        color.setClearColor(MTLClearColor {
            red: 0.0,
            green: 0.0,
            blue: 0.0,
            alpha: 0.0,
        });
        let encoder = command
            .renderCommandEncoderWithDescriptor(&descriptor)
            .ok_or_else(|| init_error("renderCommandEncoder(layer)", "returned nil"))?;
        let root = bind(&encoder, bindings, (size[0], size[1]), scale);
        let scissor = [0, 0, size[0] as i32, size[1] as i32];
        encoder.setScissorRect(MTLScissorRect {
            x: 0,
            y: 0,
            width: size[0] as usize,
            height: size[1] as usize,
        });
        let index = layer.effect.index().saturating_add(1);
        let view = DrawView::layer(index, offset);
        let mut cursor = 0usize;
        for &(boundary, child) in &entry.insertions {
            if cursor < boundary {
                draws = draws.saturating_add(draw_ops(
                    &encoder,
                    instances,
                    bindings.palette,
                    payload,
                    instance_count,
                    scissor,
                    root,
                    bindings.pipeline,
                    &mut *geometry,
                    palette,
                    view.range(cursor, boundary),
                )?);
            }
            cursor = boundary;
            let Some(child_entry) = plan.entry(child) else {
                continue;
            };
            let Some(child_layer) = layers.get(child_entry.layer) else {
                continue;
            };
            draws = draws.saturating_add(composite_layer(
                &encoder,
                bindings,
                layer_targets,
                child_layer,
                origin,
                scissor,
                palette,
                scale,
                root,
            ));
        }
        if cursor < ops_len {
            draws = draws.saturating_add(draw_ops(
                &encoder,
                instances,
                bindings.palette,
                payload,
                instance_count,
                scissor,
                root,
                bindings.pipeline,
                &mut *geometry,
                palette,
                view.range(cursor, ops_len),
            )?);
        }
        encoder.endEncoding();
        layer_targets.note_content_drawn(entry.target, entry.content);
    }
    Ok(draws)
}

struct ScenePass<'a> {
    encoder: &'a ProtocolObject<dyn MTLRenderCommandEncoder>,
    bindings: &'a PassBindings<'a>,
    layer_targets: &'a mut LayerTargets,
    geometry: &'a mut GeometryRegistry,
    instances: &'a Retained<ProtocolObject<dyn MTLBuffer>>,
    payload: &'a FramePayload,
    layers: &'a [LayerOp],
    plan: Option<&'a LayerPlan>,
    layer_pass: bool,
    palette: Option<&'a Palettes>,
    scale: f32,
    instance_count: u32,
}

fn draw_scene(
    pass: &mut ScenePass<'_>,
    root: RootUniform,
    scissor: [i32; 4],
) -> Result<u32, EngineError> {
    let view = if pass.layer_pass {
        DrawView::unlayered()
    } else {
        DrawView::ALL
    };
    let ops_len = pass.payload.ops().len();
    let mut draws = 0u32;
    let mut cursor = 0usize;
    if pass.layer_pass
        && let Some(plan) = pass.plan
    {
        for entry in plan.root_order() {
            let boundary = entry.first_op.min(ops_len);
            if cursor < boundary {
                draws = draws.saturating_add(draw_ops(
                    pass.encoder,
                    pass.instances,
                    pass.bindings.palette,
                    pass.payload,
                    pass.instance_count,
                    scissor,
                    root,
                    pass.bindings.pipeline,
                    &mut *pass.geometry,
                    pass.palette,
                    view.range(cursor, boundary),
                )?);
                cursor = boundary;
            }
            let Some(layer) = pass.layers.get(entry.layer) else {
                continue;
            };
            let bounds = layer_composite_bounds(layer, pass.palette, pass.scale);
            if bounds[0] >= scissor[2]
                || bounds[1] >= scissor[3]
                || bounds[2] <= scissor[0]
                || bounds[3] <= scissor[1]
            {
                continue;
            }
            draws = draws.saturating_add(composite_layer(
                pass.encoder,
                pass.bindings,
                pass.layer_targets,
                layer,
                [0, 0],
                scissor,
                pass.palette,
                pass.scale,
                root,
            ));
        }
    }
    if cursor < ops_len {
        draws = draws.saturating_add(draw_ops(
            pass.encoder,
            pass.instances,
            pass.bindings.palette,
            pass.payload,
            pass.instance_count,
            scissor,
            root,
            pass.bindings.pipeline,
            &mut *pass.geometry,
            pass.palette,
            view.range(cursor, ops_len),
        )?);
    }
    Ok(draws)
}

fn composite_layer(
    encoder: &ProtocolObject<dyn MTLRenderCommandEncoder>,
    bindings: &PassBindings<'_>,
    layer_targets: &LayerTargets,
    layer: &LayerOp,
    shift: [i32; 2],
    scissor: [i32; 4],
    palette: Option<&Palettes>,
    scale: f32,
    root: RootUniform,
) -> u32 {
    let Some(key) = LayerTargetKey::of(layer.target, layer_slot(layer)) else {
        return 0;
    };
    let Some(texture) = layer_targets.texture(key) else {
        return 0;
    };
    let words = layer_composite_words(layer, palette, shift, scale);
    let mut push = [0.0f32; LAYER_PUSH_BYTES / 4];
    push[..FRAME_UNIFORM_DWORDS].copy_from_slice(&root.words()[..FRAME_UNIFORM_DWORDS]);
    push[FRAME_UNIFORM_DWORDS..].copy_from_slice(&words);
    encoder.setRenderPipelineState(bindings.pipeline.layer());
    unsafe {
        encoder.setVertexBytes_length_atIndex(
            NonNull::from(&push).cast::<c_void>(),
            LAYER_PUSH_BYTES,
            2,
        );
        encoder.setFragmentBytes_length_atIndex(
            NonNull::from(&push).cast::<c_void>(),
            LAYER_PUSH_BYTES,
            2,
        );
        encoder.setFragmentBuffer_offset_atIndex(Some(bindings.layer_alpha), 0, 6);
        encoder.setVertexBuffer_offset_atIndex(Some(bindings.layer_transform), 0, 11);
        encoder.setFragmentTexture_atIndex(Some(texture), 3);
        encoder.setFragmentSamplerState_atIndex(Some(bindings.sampler), 0);
        encoder.setScissorRect(scissor_rect(scissor));
        encoder.drawPrimitives_vertexStart_vertexCount_instanceCount_baseInstance(
            MTLPrimitiveType::TriangleStrip,
            0usize,
            4usize,
            1usize,
            0usize,
        );
    }
    1
}

fn metal_topology(topology: crate::paint::geometry::Topology) -> MTLPrimitiveType {
    match topology {
        crate::paint::geometry::Topology::TriangleList => MTLPrimitiveType::Triangle,
        crate::paint::geometry::Topology::TriangleStrip => MTLPrimitiveType::TriangleStrip,
    }
}

fn metal_index_type(kind: crate::paint::geometry::IndexType) -> MTLIndexType {
    match kind {
        crate::paint::geometry::IndexType::U16 => MTLIndexType::UInt16,
        crate::paint::geometry::IndexType::U32 => MTLIndexType::UInt32,
    }
}

fn blit_persist_rect(
    blit: &ProtocolObject<dyn MTLBlitCommandEncoder>,
    persist: &ProtocolObject<dyn MTLTexture>,
    target: &ProtocolObject<dyn MTLTexture>,
    region: MTLScissorRect,
) {
    let origin = MTLOrigin {
        x: region.x,
        y: region.y,
        z: 0,
    };
    let size = MTLSize {
        width: region.width,
        height: region.height,
        depth: 1,
    };
    unsafe {
        blit.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toTexture_destinationSlice_destinationLevel_destinationOrigin(
            persist, 0, 0, origin, size, target, 0, 0, origin,
        );
    }
}

fn scissor_rect(rect: [i32; 4]) -> MTLScissorRect {
    MTLScissorRect {
        x: rect[0].max(0) as usize,
        y: rect[1].max(0) as usize,
        width: (rect[2] - rect[0]).max(0) as usize,
        height: (rect[3] - rect[1]).max(0) as usize,
    }
}

fn whole_scissor(surface: (u32, u32)) -> MTLScissorRect {
    MTLScissorRect {
        x: 0,
        y: 0,
        width: surface.0 as usize,
        height: surface.1 as usize,
    }
}

fn clipped_rect(rect: &crate::math::DeviceRect, surface: (u32, u32)) -> Option<MTLScissorRect> {
    let limit_x = surface.0.min(i32::MAX as u32) as i32;
    let limit_y = surface.1.min(i32::MAX as u32) as i32;
    let x0 = rect.x0.value().clamp(0, limit_x);
    let y0 = rect.y0.value().clamp(0, limit_y);
    let x1 = rect.x1.value().clamp(0, limit_x);
    let y1 = rect.y1.value().clamp(0, limit_y);
    let width = x1.saturating_sub(x0) as u32;
    let height = y1.saturating_sub(y0) as u32;
    if width == 0 || height == 0 {
        return None;
    }
    Some(MTLScissorRect {
        x: x0 as usize,
        y: y0 as usize,
        width: width as usize,
        height: height as usize,
    })
}

fn elapsed_ns(started: Instant) -> u64 {
    started.elapsed().as_nanos() as u64
}

#[cfg(test)]
mod tests {
    use super::{
        DRAWABLE_SYNC_SLOTS, DrawableCopy, DrawableSyncState, DrawableSyncs, FrameDamage,
        clipped_rect, merge_damage, whole_scissor,
    };
    use crate::{
        math::{DeviceRect, dp, px},
        render::{
            compositor::{DamageRects, FramePlan, MAX_DRAW_PASSES, Plan, clamped_copy_metrics},
            damage::MAX_DAMAGE_RECTS,
            macos::swapchain::MAXIMUM_DRAWABLE_COUNT,
        },
    };

    fn damage(rects: &[(i32, i32, i32, i32)]) -> DamageRects {
        let mut set = DamageRects::new();
        for &(x0, y0, x1, y1) in rects {
            assert!(set.push(DeviceRect::new(dp(x0), dp(y0), dp(x1), dp(y1))));
        }
        set
    }

    fn present(
        states: &mut [DrawableSyncState; 3],
        current: usize,
        frame: FrameDamage,
        surface: (u32, u32),
    ) -> DrawableCopy {
        let copy = states[current].take_copy(frame, surface);
        for (index, state) in states.iter_mut().enumerate() {
            if index != current {
                state.record_missed(frame);
            }
        }
        copy
    }

    #[test]
    fn drawable_copy_metrics_match_the_windows_copy_extent() {
        let surface = (800, 600);
        let frame = damage(&[(0, 0, 10, 20), (40, 30, 44, 34)]);
        let mut state = DrawableSyncState::new();
        assert_eq!(
            state.take_copy(FrameDamage::Full, surface),
            DrawableCopy::Full,
            "首帧必须是整面 copy"
        );
        let copy = state.take_copy(FrameDamage::Partial(frame), surface);
        let DrawableCopy::Rects(rects) = copy else {
            panic!("expected rect copy, got {copy:?}");
        };
        assert_eq!(
            clamped_copy_metrics(&rects, surface),
            (2, 864),
            "与 Windows CopyExtent 同值：2 次 copy / (10×20 + 4×4)×4 B"
        );
        let whole = damage(&[(0, 0, 800, 600)]);
        let full = DrawableSyncState::new().take_copy(FrameDamage::Partial(whole), surface);
        assert_eq!(full, DrawableCopy::Full, "覆盖整面必须降级为整面 copy");
    }

    #[test]
    fn a_contained_damage_rect_is_copied_once() {
        let surface = (200, 200);
        let first = damage(&[(0, 0, 10, 10)]);
        let mut state = DrawableSyncState::new();
        assert_eq!(
            state.take_copy(FrameDamage::Full, surface),
            DrawableCopy::Full
        );
        state.record_missed(FrameDamage::Partial(first));
        let nested = damage(&[(2, 2, 4, 4)]);
        let copy = state.take_copy(FrameDamage::Partial(nested), surface);
        let DrawableCopy::Rects(rects) = copy else {
            panic!("expected rect copy, got {copy:?}");
        };
        assert_eq!(
            rects.as_slice().len(),
            1,
            "被已有脏区包含的矩形不得重复 copy"
        );
        assert_eq!(clamped_copy_metrics(&rects, surface), (1, 400));
    }

    #[cfg(feature = "perf-probe")]
    #[test]
    fn an_offscreen_frame_reports_no_damage_or_blit_metrics() {
        use crate::{
            render::{
                compositor::{FramePlan, Plan},
                frame::FramePayload,
                timer::FrameTimings,
            },
            window::FrameIndex,
        };

        let mut renderer = super::GpuRenderer::new_offscreen((32, 32)).expect("offscreen renderer");
        let mut frame = FramePlan::new(Plan::Full, true);
        let mut timings = FrameTimings::new();
        let stats = renderer
            .submit_snapshot(
                FrameIndex::from_raw(1),
                &FramePayload::empty(),
                &mut frame,
                &mut timings,
            )
            .expect("headless frame");
        assert_eq!(stats.damage_rects, None, "离屏无 damage");
        assert_eq!(stats.copy_rects, None, "离屏无 copy");
        assert_eq!(stats.blit_bytes, None, "离屏无 blit");
        assert_eq!(stats.full_blit, None, "离屏无 full_blit");
        assert_eq!(stats.present_full, None, "离屏无 present_full");
    }

    #[test]
    fn gpu_target_bytes_counts_the_persist_surface_drawables_and_layer_targets() {
        assert_eq!(
            super::target_bytes((64, 32), false, 0),
            64 * 32 * 4,
            "离屏目标只有 persist 表面"
        );
        assert_eq!(
            super::target_bytes((64, 32), true, 4_096),
            64 * 32 * 4
                + 64 * 32 * 4 * u64::try_from(MAXIMUM_DRAWABLE_COUNT).expect("drawable count")
                + 4_096,
            "窗口目标必须计 persist + 最大 drawable 数 × 表面"
        );
        assert_eq!(
            super::target_bytes((0, 0), false, 1),
            4 + 1,
            "零尺寸按单像素计（与 persist_bytes 同口径）"
        );
        assert_eq!(
            super::target_bytes((64, 32), true, u64::MAX),
            u64::MAX,
            "计数饱和而不是回绕"
        );
        let breakdown = super::memory_breakdown((64, 32), true, 4_096);
        assert_eq!(breakdown.persist_bytes, 64 * 32 * 4);
        assert_eq!(
            breakdown.swapchain_bytes,
            64 * 32 * 4 * u64::try_from(MAXIMUM_DRAWABLE_COUNT).expect("drawable count")
        );
        assert_eq!(breakdown.layer_bytes, 4_096);
    }

    #[test]
    fn damage_inside_the_surface_is_preserved() {
        let rect =
            clipped_rect(&DeviceRect::new(dp(4), dp(6), dp(40), dp(60)), (100, 80)).expect("rect");
        assert_eq!(rect.x, 4);
        assert_eq!(rect.y, 6);
        assert_eq!(rect.width, 36);
        assert_eq!(rect.height, 54);
    }

    #[test]
    fn one_pixel_dpi_rounding_clips_damage_to_the_drawable() {
        let rect = clipped_rect(
            &DeviceRect::new(dp(1398), dp(10), dp(1401), dp(20)),
            (1399, 1040),
        )
        .expect("rect");
        assert_eq!(rect.x, 1398);
        assert_eq!(rect.y, 10);
        assert_eq!(rect.width, 1, "只保留落在 drawable 内的 1 px");
        assert_eq!(rect.height, 10);
    }

    #[test]
    fn a_partial_damage_rect_past_the_edge_is_skipped_not_left_empty() {
        let surface = (1399, 1040);
        assert!(
            clipped_rect(
                &DeviceRect::new(dp(1399), dp(0), dp(1400), dp(1040)),
                surface
            )
            .is_none(),
            "整列都在 drawable 之外"
        );
        let rect = clipped_rect(
            &DeviceRect::new(dp(1398), dp(0), dp(1400), dp(1040)),
            surface,
        )
        .expect("rect");
        assert_eq!((rect.x, rect.width), (1398, 1));
    }

    #[test]
    fn a_damage_rect_entirely_outside_the_surface_has_no_region() {
        let surface = (1400, 1040);
        for rect in [
            DeviceRect::new(dp(1400), dp(0), dp(1420), dp(10)),
            DeviceRect::new(dp(-20), dp(0), dp(0), dp(10)),
            DeviceRect::new(dp(0), dp(1040), dp(10), dp(1060)),
            DeviceRect::new(dp(0), dp(-20), dp(10), dp(0)),
            DeviceRect::new(dp(2000), dp(2000), dp(2010), dp(2010)),
        ] {
            assert!(
                clipped_rect(&rect, surface).is_none(),
                "{rect:?} 在目标之外必须没有区域"
            );
        }
    }

    #[test]
    fn damage_straddling_the_origin_is_clamped_to_zero() {
        let rect =
            clipped_rect(&DeviceRect::new(dp(-8), dp(-4), dp(6), dp(10)), (100, 50)).expect("rect");
        assert_eq!((rect.x, rect.y), (0, 0));
        assert_eq!((rect.width, rect.height), (6, 10));
    }

    #[test]
    fn the_full_frame_region_covers_the_target() {
        let rect = whole_scissor((1400, 1040));
        assert_eq!((rect.x, rect.y), (0, 0));
        assert_eq!((rect.width, rect.height), (1400, 1040));
    }

    #[test]
    fn a_drawable_without_a_painted_region_copies_the_whole_surface() {
        let surface = (100, 80);
        let mut state = DrawableSyncState::new();
        assert!(
            !state.covered,
            "新 drawable 的已绘制区域为空：未写像素的内容未定义"
        );
        assert_eq!(
            state.take_copy(FrameDamage::Partial(damage(&[(10, 10, 20, 20)])), surface),
            DrawableCopy::Full
        );
        assert!(state.covered, "整面拷之后已绘制区域覆盖整面");
        assert!(state.pending.is_empty(), "补拷集已被消费");
    }

    #[test]
    fn a_covered_drawable_only_copies_this_frames_damage() {
        let surface = (100, 80);
        let mut state = DrawableSyncState {
            covered: true,
            pending: DamageRects::new(),
            stale: false,
        };
        let current = damage(&[(10, 10, 20, 20)]);
        assert_eq!(
            state.take_copy(FrameDamage::Partial(current), surface),
            DrawableCopy::Rects(current)
        );
    }

    #[test]
    fn a_rotating_drawable_catches_up_every_damage_it_missed() {
        let surface = (100, 80);
        let mut states = [DrawableSyncState::new(); 3];
        assert_eq!(
            present(&mut states, 0, FrameDamage::Full, surface),
            DrawableCopy::Full
        );
        let second = damage(&[(0, 0, 10, 10)]);
        assert_eq!(
            present(&mut states, 1, FrameDamage::Partial(second), surface),
            DrawableCopy::Full
        );
        let third = damage(&[(10, 0, 20, 10)]);
        assert_eq!(
            present(&mut states, 2, FrameDamage::Partial(third), surface),
            DrawableCopy::Full
        );
        let fourth = damage(&[(20, 0, 30, 10)]);
        let copy = present(&mut states, 0, FrameDamage::Partial(fourth), surface);
        assert_eq!(
            copy,
            DrawableCopy::Rects(damage(&[(0, 0, 10, 10), (10, 0, 20, 10), (20, 0, 30, 10),]))
        );
        let fifth = damage(&[(30, 0, 40, 10)]);
        assert_eq!(
            present(&mut states, 0, FrameDamage::Partial(fifth), surface),
            DrawableCopy::Rects(fifth)
        );
    }

    #[test]
    fn a_full_frame_forces_every_other_drawable_to_copy_the_whole_surface() {
        let surface = (100, 80);
        let mut states = [DrawableSyncState::new(); 3];
        assert_eq!(
            present(&mut states, 0, FrameDamage::Full, surface),
            DrawableCopy::Full
        );
        let first = damage(&[(0, 0, 10, 10)]);
        assert_eq!(
            present(&mut states, 1, FrameDamage::Partial(first), surface),
            DrawableCopy::Full
        );
        let second = damage(&[(10, 0, 20, 10)]);
        assert_eq!(
            present(&mut states, 0, FrameDamage::Partial(second), surface),
            DrawableCopy::Rects(damage(&[(0, 0, 10, 10), (10, 0, 20, 10)]))
        );
        assert_eq!(
            present(&mut states, 2, FrameDamage::Full, surface),
            DrawableCopy::Full
        );
        for current in [0, 1] {
            assert_eq!(
                present(
                    &mut states,
                    current,
                    FrameDamage::Partial(damage(&[(5, 5, 6, 6)])),
                    surface
                ),
                DrawableCopy::Full
            );
        }
    }

    #[test]
    fn accumulated_damage_covering_the_whole_surface_falls_back_to_a_full_copy() {
        let surface = (100, 80);
        let mut state = DrawableSyncState::new();
        assert_eq!(
            state.take_copy(FrameDamage::Full, surface),
            DrawableCopy::Full
        );
        state.record_missed(FrameDamage::Partial(damage(&[(0, 0, 100, 48)])));
        assert_eq!(
            state.take_copy(FrameDamage::Partial(damage(&[(0, 32, 100, 80)])), surface),
            DrawableCopy::Full
        );
    }

    #[test]
    fn missed_damage_stays_within_the_fixed_rect_budget() {
        let surface = (1000, 1000);
        let mut state = DrawableSyncState::new();
        assert_eq!(
            state.take_copy(FrameDamage::Full, surface),
            DrawableCopy::Full
        );
        for frame in 0..MAX_DAMAGE_RECTS {
            let mut frame_damage = DamageRects::new();
            for pass in 0..MAX_DRAW_PASSES {
                let x = ((frame * MAX_DRAW_PASSES + pass) * 2) as i32;
                assert!(frame_damage.push(DeviceRect::new(dp(x), dp(0), dp(x + 1), dp(1))));
            }
            state.record_missed(FrameDamage::Partial(frame_damage));
            assert!(
                state.pending.as_slice().len() <= MAX_DAMAGE_RECTS,
                "累计集不能超过固定容量"
            );
        }
        match state.take_copy(
            FrameDamage::Partial(damage(&[(900, 900, 901, 901)])),
            surface,
        ) {
            DrawableCopy::Rects(rects) => {
                assert!(rects.as_slice().len() <= MAX_DAMAGE_RECTS, "补拷矩形数有界");
            }
            other => panic!("expected a bounded rect copy, got {other:?}"),
        }
    }

    #[test]
    fn the_sync_table_keys_on_the_drawable_id() {
        let surface = (100, 80);
        let mut syncs = DrawableSyncs::new();
        assert_eq!(
            syncs.plan(7, surface, FrameDamage::Full, surface),
            DrawableCopy::Full
        );
        let second = damage(&[(0, 0, 10, 10)]);
        assert_eq!(
            syncs.plan(7, surface, FrameDamage::Partial(second), surface),
            DrawableCopy::Rects(second),
            "同一张 drawable 已经整面写过：只补本帧 damage"
        );
        assert_eq!(
            syncs.plan(
                8,
                surface,
                FrameDamage::Partial(damage(&[(0, 0, 10, 10)])),
                surface
            ),
            DrawableCopy::Full,
            "不同的 drawable 已绘制区域为空：必须整帧拷"
        );
    }

    #[test]
    fn the_sync_table_evicts_the_least_recently_used_drawable() {
        let surface = (100, 80);
        let mut syncs = DrawableSyncs::new();
        for id in 0..DRAWABLE_SYNC_SLOTS {
            assert_eq!(
                syncs.plan(id, surface, FrameDamage::Full, surface),
                DrawableCopy::Full
            );
        }
        assert_eq!(syncs.entries.len(), DRAWABLE_SYNC_SLOTS);
        assert_eq!(
            syncs.plan(DRAWABLE_SYNC_SLOTS, surface, FrameDamage::Full, surface),
            DrawableCopy::Full
        );
        assert_eq!(syncs.entries.len(), DRAWABLE_SYNC_SLOTS, "表容量固定");
        assert!(
            !syncs.entries.iter().any(|entry| entry.id == 0),
            "最久未用的条目被淘汰"
        );
        assert_eq!(
            syncs.plan(
                0,
                surface,
                FrameDamage::Partial(damage(&[(1, 1, 2, 2)])),
                surface
            ),
            DrawableCopy::Full,
            "淘汰后重现的 drawable 必须整帧拷"
        );
    }

    #[test]
    fn a_drawable_size_mismatch_invalidates_the_table() {
        let surface = (100, 80);
        let mut syncs = DrawableSyncs::new();
        assert_eq!(
            syncs.plan(1, surface, FrameDamage::Full, surface),
            DrawableCopy::Full
        );
        assert_eq!(
            syncs.plan(2, surface, FrameDamage::Full, surface),
            DrawableCopy::Full
        );
        assert_eq!(
            syncs.plan(
                1,
                (90, 70),
                FrameDamage::Partial(damage(&[(0, 0, 1, 1)])),
                surface
            ),
            DrawableCopy::Full
        );
        assert!(syncs.entries.is_empty(), "尺寸不符时整表作废");
        assert_eq!(
            syncs.plan(
                1,
                surface,
                FrameDamage::Partial(damage(&[(0, 0, 1, 1)])),
                surface
            ),
            DrawableCopy::Full,
            "作废之后旧状态不能复活"
        );
    }

    #[test]
    fn merging_into_a_full_set_keeps_every_rect_covered() {
        let mut pending = DamageRects::new();
        let mut originals = Vec::with_capacity(MAX_DAMAGE_RECTS + 2);
        for index in 0..MAX_DAMAGE_RECTS {
            let x = index as i32 * 2;
            let rect = DeviceRect::new(dp(x), dp(0), dp(x + 1), dp(1));
            assert!(pending.push(rect));
            originals.push(rect);
        }
        let extra = damage(&[(100, 100, 101, 101), (102, 100, 103, 101)]);
        originals.extend(extra.as_slice());
        merge_damage(&mut pending, &extra);
        assert!(pending.as_slice().len() <= MAX_DAMAGE_RECTS);
        for rect in originals {
            assert!(
                pending.as_slice().iter().any(|union| {
                    union.x0 <= rect.x0
                        && union.y0 <= rect.y0
                        && union.x1 >= rect.x1
                        && union.y1 >= rect.y1
                }),
                "{rect:?} 必须被某个累计矩形覆盖"
            );
        }
    }

    fn dm1_08_quad_payload(epoch: u32) -> crate::render::frame::FramePayload {
        use crate::paint::{
            color::Color,
            instance::InstanceEncoder,
            primitive::{Primitive, Quad, QuadPaint},
            scene::ChunkStore,
        };

        let mut chunks = ChunkStore::empty();
        let chunk = chunks.new_chunk();
        assert!(chunks.push(
            chunk,
            Primitive::Quad(Quad {
                bounds: crate::math::LogicalRect::new(
                    crate::math::px(2.0),
                    crate::math::px(2.0),
                    crate::math::px(16.0),
                    crate::math::px(16.0),
                ),
                corner_radius: [crate::math::px(0.0); 4],
                paint: QuadPaint::Solid {
                    fill: Color::srgb(1.0, 0.0, 0.0, 1.0),
                    border: None,
                },
            })
        ));
        chunks.set_order(&[chunk]);
        let mut encoder = InstanceEncoder::new();
        let buffer = encoder
            .encode(
                &chunks,
                crate::math::DevicePixelRatio::ONE,
                crate::paint::color::ColorResolver,
                &crate::paint::geometry_store::GeometryStore::new(),
            )
            .expect("encode");
        let mut payload = crate::render::frame::FramePayload::full(buffer, Vec::new(), Vec::new());
        payload.set_content_epoch(epoch);
        payload
    }

    fn dm1_08_uploaded_frames(renderer: &super::GpuRenderer) -> u32 {
        renderer
            .upload
            .slots
            .iter()
            .map(|slot| slot.instance_uploads)
            .sum()
    }

    fn dm1_08_submit(
        renderer: &mut super::GpuRenderer,
        index: u32,
        payload: &crate::render::frame::FramePayload,
    ) -> super::ReadbackImage {
        use crate::{
            render::{
                compositor::{FramePlan, Plan},
                timer::FrameTimings,
            },
            window::FrameIndex,
        };
        let mut frame = FramePlan::new(Plan::Full, true);
        let mut timings = FrameTimings::new();
        renderer
            .submit_snapshot(
                FrameIndex::from_raw(index),
                payload,
                &mut frame,
                &mut timings,
            )
            .expect("submit");
        renderer.readback().expect("readback")
    }

    #[test]
    fn dm1_08_a_repeated_content_epoch_skips_the_upload_on_a_reused_slot() {
        let mut renderer = super::GpuRenderer::new_offscreen((32, 32)).expect("offscreen renderer");
        let payload = dm1_08_quad_payload(7);
        let mut reference: Option<Vec<u8>> = None;
        for index in 1..=4u32 {
            let image = dm1_08_submit(&mut renderer, index, &payload);
            match &reference {
                None => reference = Some(image.rgba8),
                Some(bytes) => assert_eq!(
                    image.rgba8, *bytes,
                    "第 {index} 帧像素必须与首帧一致（跳过上传不得丢实例数据）"
                ),
            }
        }
        assert_eq!(
            dm1_08_uploaded_frames(&renderer),
            crate::render::frame::MAX_FRAMES_IN_FLIGHT as u32,
            "三槽首次各上传一次，回到槽 0 的第四帧必须跳过"
        );
    }

    #[test]
    fn dm1_08_a_content_epoch_change_forces_the_upload_even_when_the_bytes_are_identical() {
        let mut renderer = super::GpuRenderer::new_offscreen((32, 32)).expect("offscreen renderer");
        let first = dm1_08_quad_payload(5);
        let second = dm1_08_quad_payload(6);
        assert_eq!(
            first.instance_bytes(),
            second.instance_bytes(),
            "两个 payload 的实例字节必须逐字节相同"
        );
        for index in 1..=crate::render::frame::MAX_FRAMES_IN_FLIGHT as u32 {
            dm1_08_submit(&mut renderer, index, &first);
        }
        dm1_08_submit(
            &mut renderer,
            crate::render::frame::MAX_FRAMES_IN_FLIGHT as u32 + 1,
            &second,
        );
        assert_eq!(
            dm1_08_uploaded_frames(&renderer),
            crate::render::frame::MAX_FRAMES_IN_FLIGHT as u32 + 1,
            "epoch 变化即使字节相同也必须重传"
        );
    }

    #[test]
    fn dm1_08_a_zero_content_epoch_payload_always_uploads() {
        let mut renderer = super::GpuRenderer::new_offscreen((32, 32)).expect("offscreen renderer");
        let payload = dm1_08_quad_payload(0);
        for index in 1..=crate::render::frame::MAX_FRAMES_IN_FLIGHT as u32 + 1 {
            dm1_08_submit(&mut renderer, index, &payload);
        }
        assert_eq!(
            dm1_08_uploaded_frames(&renderer),
            crate::render::frame::MAX_FRAMES_IN_FLIGHT as u32 + 1,
            "epoch=0（首帧/resync/旧载荷）必须每帧上传"
        );
    }

    fn clear_test_payload() -> crate::render::frame::FramePayload {
        use crate::paint::{
            color::Color,
            instance::InstanceEncoder,
            primitive::{Primitive, Quad, QuadPaint},
            scene::ChunkStore,
        };

        let mut chunks = ChunkStore::empty();
        let chunk = chunks.new_chunk();
        assert!(chunks.push(
            chunk,
            Primitive::Quad(Quad {
                bounds: crate::math::LogicalRect::new(px(8.0), px(8.0), px(32.0), px(32.0)),
                corner_radius: [px(0.0); 4],
                paint: QuadPaint::Solid {
                    fill: Color::srgb(1.0, 0.0, 0.0, 1.0),
                    border: None,
                },
            })
        ));
        assert!(chunks.push(
            chunk,
            Primitive::Quad(Quad {
                bounds: crate::math::LogicalRect::new(px(44.0), px(44.0), px(8.0), px(8.0)),
                corner_radius: [px(0.0); 4],
                paint: QuadPaint::Solid {
                    fill: Color::srgb(0.0, 1.0, 0.0, 1.0),
                    border: None,
                },
            })
        ));
        chunks.set_order(&[chunk]);
        let mut encoder = InstanceEncoder::new();
        let buffer = encoder
            .encode(
                &chunks,
                crate::math::DevicePixelRatio::ONE,
                crate::paint::color::ColorResolver,
                &crate::paint::geometry_store::GeometryStore::new(),
            )
            .expect("encode");
        crate::render::frame::FramePayload::full(buffer, Vec::new(), Vec::new())
    }

    fn submit_clear_frame(
        renderer: &mut super::GpuRenderer,
        index: u32,
        payload: &crate::render::frame::FramePayload,
        plan: Plan,
    ) {
        let mut frame = FramePlan::new(plan, plan == Plan::Full);
        let mut timings = crate::render::timer::FrameTimings::new();
        renderer
            .submit_snapshot(
                crate::window::FrameIndex::from_raw(index),
                payload,
                &mut frame,
                &mut timings,
            )
            .expect("submit snapshot");
    }

    fn clear_test_pixel(image: &super::ReadbackImage, x: u32, y: u32) -> [u8; 4] {
        let offset = ((y as usize) * (image.width as usize) + (x as usize)) * 4;
        image.rgba8[offset..offset + 4]
            .try_into()
            .expect("4 bytes per pixel")
    }

    #[cfg(feature = "test-support")]
    fn damage_rect(x0: i32, y0: i32, x1: i32, y1: i32) -> DeviceRect {
        DeviceRect::new(dp(x0), dp(y0), dp(x1), dp(y1))
    }

    #[cfg(feature = "test-support")]
    fn incremental_clear_reference(clear: [f32; 4]) -> ([u8; 4], [u8; 4], [u8; 4]) {
        let mut reference =
            super::GpuRenderer::new_offscreen((64, 64)).expect("reference renderer");
        reference.set_background_color(clear);
        submit_clear_frame(
            &mut reference,
            1,
            &crate::render::frame::FramePayload::empty(),
            Plan::Full,
        );
        let baseline = reference.readback().expect("reference readback");
        let expected = clear_test_pixel(&baseline, 24, 24);

        let mut renderer = super::GpuRenderer::new_offscreen((64, 64)).expect("subject renderer");
        renderer.set_background_color(clear);
        submit_clear_frame(&mut renderer, 1, &clear_test_payload(), Plan::Full);
        let mut damage = DamageRects::new();
        assert!(damage.push(damage_rect(8, 8, 40, 40)));
        submit_clear_frame(
            &mut renderer,
            2,
            &crate::render::frame::FramePayload::empty(),
            Plan::Partial(damage),
        );
        let image = renderer.readback().expect("subject readback");
        (
            expected,
            clear_test_pixel(&image, 24, 24),
            clear_test_pixel(&image, 48, 48),
        )
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn incremental_frames_clear_the_damage_to_the_clear_color() {
        let (baseline, cleared, sentinel) = incremental_clear_reference([0.0, 0.0, 1.0, 1.0]);
        assert_eq!(
            cleared, baseline,
            "增量帧 damage 内必须清回背景色，不能残留上一帧"
        );
        assert_eq!(
            sentinel,
            [0, 255, 0, 255],
            "damage 外的旧内容必须原样保留：clear 不得误清 damage 之外"
        );
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn incremental_frames_clear_a_dark_intermediate_background_bit_exactly() {
        let background = [0.02, 0.025, 0.03, 1.0];
        let (baseline, cleared, sentinel) = incremental_clear_reference(background);
        assert_eq!(
            cleared, baseline,
            "深色中间背景的 damage 内 clear 必须与 MTLLoadAction::Clear 逐字节一致（含 sRGB 转换）"
        );
        assert!(
            baseline[..3]
                .iter()
                .all(|channel| *channel > 0 && *channel < 255),
            "前置条件：背景必须是非 0/255 的中间色：{baseline:?}"
        );
        assert_eq!(
            sentinel,
            [0, 255, 0, 255],
            "damage 外的旧内容必须原样保留：clear 不得误清 damage 之外"
        );
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn incremental_frames_clear_transparent_damage_to_zero_alpha() {
        let (baseline, cleared, sentinel) = incremental_clear_reference([0.0, 0.0, 0.0, 0.0]);
        assert_eq!(
            cleared, baseline,
            "透明背景下 damage 内必须清回全透明，不能残留上一帧"
        );
        assert_eq!(cleared[3], 0, "透明背景 clear 后 alpha 必须回到 0");
        assert_eq!(
            sentinel,
            [0, 255, 0, 255],
            "damage 外的旧内容必须原样保留：clear 不得误清 damage 之外"
        );
    }
}
