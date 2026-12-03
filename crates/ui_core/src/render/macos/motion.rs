use std::{ffi::c_void, ptr::NonNull, sync::Arc};

use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_foundation::NSString;
use objc2_metal::{
    MTLBlitCommandEncoder, MTLBuffer, MTLCommandBuffer, MTLCommandEncoder,
    MTLComputeCommandEncoder, MTLComputePipelineState, MTLDevice, MTLResource, MTLResourceOptions,
    MTLSize,
};

use crate::{
    error::EngineError,
    render::{
        frame::{FrameSlot, MAX_FRAMES_IN_FLIGHT},
        macos::device::{Device, GpuObject, init_error},
        motion_gpu::{
            GpuMotionPlan, GpuMotionReport, MOTION_REPORT_ENTRY_BYTES, MOTION_REPORT_HEADER_BYTES,
            MotionFrameData,
        },
        retire::GpuResourceHandle,
    },
    window::WindowId,
};

const MOTION_REPORT_CAPACITY_MIN: usize = 64;

const MOTION_PALETTE_BYTES: usize = 16;

const MOTION_ROOT_BYTES: usize = 64;

pub(crate) struct MotionInputs<'a> {
    pub data: &'a MotionFrameData,
    pub base_palette: &'a ProtocolObject<dyn MTLBuffer>,
    pub base_palette_count: u32,
    pub base_alpha: &'a ProtocolObject<dyn MTLBuffer>,
    pub base_alpha_count: u32,
    pub layer_slots: u32,
    pub layers: &'a [crate::render::layer::LayerOp],
    pub scale: f32,
    pub palette_epoch: Option<u32>,
}

pub(crate) struct MotionBinding {
    pub palette: Retained<ProtocolObject<dyn MTLBuffer>>,
    pub alpha: Retained<ProtocolObject<dyn MTLBuffer>>,
    pub layer_alpha: Retained<ProtocolObject<dyn MTLBuffer>>,
    pub layer_transform: Retained<ProtocolObject<dyn MTLBuffer>>,
}

pub(crate) struct MotionPipeline {
    kernel: Retained<ProtocolObject<dyn MTLComputePipelineState>>,
    slots: Vec<MotionSlot>,
    cached_plan: Option<(u64, u64, Arc<GpuMotionPlan>)>,
    dispatches: u64,
    readbacks: u64,
}

struct MotionSlot {
    plan: Option<MotionBuffer>,
    plan_capacity: usize,
    plan_generation: u64,
    palette: Option<MotionBuffer>,
    palette_capacity: usize,
    alpha: Option<MotionBuffer>,
    alpha_capacity: usize,
    layer_alpha: Option<MotionBuffer>,
    layer_alpha_capacity: usize,
    layer_transform: Option<MotionBuffer>,
    layer_transform_capacity: usize,
    report: Option<MotionBuffer>,
    report_capacity: usize,
    readback: Option<MotionBuffer>,
    readback_capacity: usize,
    base_epoch: Option<u32>,
    window: Option<WindowId>,
    pending_report: bool,
}

struct MotionBuffer {
    buffer: Retained<ProtocolObject<dyn MTLBuffer>>,
    handle: GpuResourceHandle,
}

impl MotionSlot {
    const fn new() -> Self {
        Self {
            plan: None,
            plan_capacity: 0,
            plan_generation: 0,
            palette: None,
            palette_capacity: 0,
            alpha: None,
            alpha_capacity: 0,
            layer_alpha: None,
            layer_alpha_capacity: 0,
            layer_transform: None,
            layer_transform_capacity: 0,
            report: None,
            report_capacity: 0,
            readback: None,
            readback_capacity: 0,
            base_epoch: None,
            window: None,
            pending_report: false,
        }
    }
}

impl MotionPipeline {
    pub(crate) fn new(kernel: Retained<ProtocolObject<dyn MTLComputePipelineState>>) -> Self {
        Self {
            kernel,
            slots: (0..MAX_FRAMES_IN_FLIGHT)
                .map(|_| MotionSlot::new())
                .collect(),
            cached_plan: None,
            dispatches: 0,
            readbacks: 0,
        }
    }

    #[cfg(test)]
    pub(crate) fn counters(&self) -> (u64, u64) {
        (self.dispatches, self.readbacks)
    }

    fn plan_for(
        &mut self,
        data: &MotionFrameData,
        layer_slots: &[crate::render::motion_gpu::LayerTransformSlot],
    ) -> Option<Arc<GpuMotionPlan>> {
        let generation = data.table.generation();
        let signature = layer_slot_signature(layer_slots);
        if let Some((cached_generation, cached_signature, plan)) = &self.cached_plan
            && *cached_generation == generation
            && *cached_signature == signature
        {
            return Some(Arc::clone(plan));
        }
        let plan = Arc::new(GpuMotionPlan::build(
            &data.table,
            data.time_base,
            layer_slots,
        )?);
        self.cached_plan = Some((generation, signature, Arc::clone(&plan)));
        Some(plan)
    }

    pub(crate) fn prepare(
        &mut self,
        device: &mut Device,
        command: &ProtocolObject<dyn MTLCommandBuffer>,
        slot: FrameSlot,
        inputs: MotionInputs<'_>,
        retired: &mut Vec<GpuResourceHandle>,
    ) -> Result<MotionBinding, EngineError> {
        let layer_transform_slots =
            crate::render::layer::layer_transform_slots(inputs.layers, inputs.scale);
        let Some(plan) = self.plan_for(inputs.data, &layer_transform_slots) else {
            return Err(EngineError::AppInit {
                detail: smol_str::SmolStr::new_static("motion frame carries an empty track plan"),
            });
        };
        let report_bytes = MOTION_REPORT_HEADER_BYTES
            .saturating_add(plan.track_count() as usize * MOTION_REPORT_ENTRY_BYTES);
        let target = self
            .slots
            .get_mut(slot.index)
            .ok_or_else(|| EngineError::AppInit {
                detail: smol_str::SmolStr::new_static("motion frame slot out of range"),
            })?;
        let offsets = plan.section_offsets();
        let previous_plan_capacity = target.plan_capacity;
        ensure_buffer(
            device,
            &mut target.plan,
            &mut target.plan_capacity,
            offsets.bytes,
            1024,
            MTLResourceOptions::StorageModeShared,
            "motion-plan",
            retired,
        )?;
        if target.plan_capacity != previous_plan_capacity {
            target.plan_generation = 0;
        }
        let generation_changed = target.plan_generation != plan.generation();
        if generation_changed {
            let plan_buffer = target.plan.as_ref().ok_or_else(missing_motion_resource)?;
            let destination = unsafe {
                std::slice::from_raw_parts_mut(
                    plan_buffer.buffer.contents().as_ptr().cast::<u8>(),
                    target.plan_capacity,
                )
            };
            plan.upload(destination);
            target.plan_generation = plan.generation();
        }
        let palette_bytes =
            palette_slots(inputs.base_palette_count).saturating_mul(MOTION_PALETTE_BYTES);
        let previous_palette_capacity = target.palette_capacity;
        ensure_buffer(
            device,
            &mut target.palette,
            &mut target.palette_capacity,
            palette_bytes,
            64,
            MTLResourceOptions::StorageModePrivate,
            "motion-palette",
            retired,
        )?;
        if target.palette_capacity != previous_palette_capacity {
            target.base_epoch = None;
        }
        let alpha_bytes =
            palette_slots(inputs.base_alpha_count).saturating_mul(MOTION_PALETTE_BYTES);
        let previous_alpha_capacity = target.alpha_capacity;
        ensure_buffer(
            device,
            &mut target.alpha,
            &mut target.alpha_capacity,
            alpha_bytes,
            64,
            MTLResourceOptions::StorageModePrivate,
            "motion-alpha",
            retired,
        )?;
        if target.alpha_capacity != previous_alpha_capacity {
            target.base_epoch = None;
        }
        ensure_buffer(
            device,
            &mut target.layer_alpha,
            &mut target.layer_alpha_capacity,
            palette_slots(inputs.layer_slots).saturating_mul(MOTION_PALETTE_BYTES),
            64,
            MTLResourceOptions::StorageModePrivate,
            "motion-layer-alpha",
            retired,
        )?;
        ensure_buffer(
            device,
            &mut target.layer_transform,
            &mut target.layer_transform_capacity,
            palette_slots(inputs.base_palette_count).saturating_mul(MOTION_PALETTE_BYTES),
            64,
            MTLResourceOptions::StorageModePrivate,
            "motion-layer-transform",
            retired,
        )?;
        if target.report_capacity < report_bytes || target.report.is_none() {
            let capacity = report_bytes
                .next_power_of_two()
                .max(MOTION_REPORT_CAPACITY_MIN);
            ensure_buffer(
                device,
                &mut target.report,
                &mut target.report_capacity,
                capacity,
                MOTION_REPORT_CAPACITY_MIN,
                MTLResourceOptions::StorageModePrivate,
                "motion-report",
                retired,
            )?;
        }
        if target.readback_capacity < report_bytes {
            let capacity = report_bytes
                .next_power_of_two()
                .max(MOTION_REPORT_CAPACITY_MIN);
            ensure_buffer(
                device,
                &mut target.readback,
                &mut target.readback_capacity,
                capacity,
                MOTION_REPORT_CAPACITY_MIN,
                MTLResourceOptions::StorageModeShared,
                "motion-readback",
                retired,
            )?;
        }
        let plan_buffer = target.plan.as_ref().ok_or_else(missing_motion_resource)?;
        let palette = target
            .palette
            .as_ref()
            .ok_or_else(missing_motion_resource)?;
        let alpha = target.alpha.as_ref().ok_or_else(missing_motion_resource)?;
        let layer_alpha = target
            .layer_alpha
            .as_ref()
            .ok_or_else(missing_motion_resource)?;
        let layer_transform = target
            .layer_transform
            .as_ref()
            .ok_or_else(missing_motion_resource)?;
        let report = target.report.as_ref().ok_or_else(missing_motion_resource)?;
        let readback = target
            .readback
            .as_ref()
            .ok_or_else(missing_motion_resource)?;
        let now_ns = nanoseconds(
            inputs
                .data
                .now
                .saturating_duration_since(inputs.data.time_base),
        );
        let copy_base = target.base_epoch != inputs.palette_epoch || generation_changed;
        if copy_base {
            let blit = command
                .blitCommandEncoder()
                .ok_or_else(|| init_error("blitCommandEncoder(motion base)", "returned nil"))?;
            unsafe {
                if inputs.base_palette_count > 0 {
                    blit.copyFromBuffer_sourceOffset_toBuffer_destinationOffset_size(
                        inputs.base_palette,
                        0,
                        &palette.buffer,
                        0,
                        inputs.base_palette_count as usize * MOTION_PALETTE_BYTES,
                    );
                }
                if inputs.base_alpha_count > 0 {
                    blit.copyFromBuffer_sourceOffset_toBuffer_destinationOffset_size(
                        inputs.base_alpha,
                        0,
                        &alpha.buffer,
                        0,
                        inputs.base_alpha_count as usize * MOTION_PALETTE_BYTES,
                    );
                }
                blit.endEncoding();
            }
            target.base_epoch = inputs.palette_epoch;
        }
        let generation = plan.generation();
        let mut constants = [0u32; 16];
        constants[0] = now_ns as u32;
        constants[1] = (now_ns >> 32) as u32;
        constants[2] = generation as u32;
        constants[3] = (generation >> 32) as u32;
        constants[4] = plan.track_count();
        constants[5] = plan.transform_slot_count();
        constants[6] = plan.alpha_pair_count();
        constants[7] = inputs.data.seq as u32;
        constants[8] = (inputs.data.seq >> 32) as u32;
        constants[9] = inputs.layer_slots.max(1);
        let encoder = command
            .computeCommandEncoder()
            .ok_or_else(|| init_error("computeCommandEncoder(motion)", "returned nil"))?;
        unsafe {
            encoder.setComputePipelineState(&self.kernel);
            encoder.setBuffer_offset_atIndex(Some(&plan_buffer.buffer), 0, 0);
            encoder.setBuffer_offset_atIndex(Some(inputs.base_palette), 0, 1);
            encoder.setBuffer_offset_atIndex(Some(inputs.base_alpha), 0, 2);
            encoder.setBuffer_offset_atIndex(Some(&plan_buffer.buffer), offsets.alpha_pairs, 3);
            encoder.setBuffer_offset_atIndex(Some(&plan_buffer.buffer), offsets.transform_slots, 4);
            encoder.setBuffer_offset_atIndex(Some(&palette.buffer), 0, 5);
            encoder.setBuffer_offset_atIndex(Some(&alpha.buffer), 0, 6);
            encoder.setBuffer_offset_atIndex(Some(&report.buffer), MOTION_REPORT_HEADER_BYTES, 7);
            encoder.setBuffer_offset_atIndex(Some(&report.buffer), 0, 8);
            encoder.setBytes_length_atIndex(
                NonNull::from(&constants).cast::<c_void>(),
                MOTION_ROOT_BYTES,
                9,
            );
            encoder.setBuffer_offset_atIndex(Some(&layer_alpha.buffer), 0, 10);
            encoder.setBuffer_offset_atIndex(Some(&layer_transform.buffer), 0, 11);
            encoder.dispatchThreadgroups_threadsPerThreadgroup(
                MTLSize {
                    width: 1,
                    height: 1,
                    depth: 1,
                },
                MTLSize {
                    width: 1,
                    height: 1,
                    depth: 1,
                },
            );
            encoder.endEncoding();
        }
        let blit = command
            .blitCommandEncoder()
            .ok_or_else(|| init_error("blitCommandEncoder(motion)", "returned nil"))?;
        unsafe {
            blit.copyFromBuffer_sourceOffset_toBuffer_destinationOffset_size(
                &report.buffer,
                0,
                &readback.buffer,
                0,
                report_bytes,
            );
            blit.endEncoding();
        }
        target.pending_report = true;
        target.window = Some(inputs.data.window);
        self.dispatches = self.dispatches.saturating_add(1);
        Ok(MotionBinding {
            palette: palette.buffer.clone(),
            alpha: alpha.buffer.clone(),
            layer_alpha: layer_alpha.buffer.clone(),
            layer_transform: layer_transform.buffer.clone(),
        })
    }

    pub(crate) fn read_report(&mut self, slot: usize) -> Option<GpuMotionReport> {
        let target = self.slots.get_mut(slot)?;
        if !std::mem::take(&mut target.pending_report) {
            return None;
        }
        let readback = target.readback.as_ref()?;
        let bytes = unsafe {
            std::slice::from_raw_parts(
                readback.buffer.contents().as_ptr().cast::<u8>(),
                target.readback_capacity,
            )
        };
        let report = GpuMotionReport::decode(bytes);
        if report.is_some() {
            self.readbacks = self.readbacks.saturating_add(1);
        }
        report
    }

    pub(crate) fn take_window(&mut self, slot: usize) -> Option<WindowId> {
        self.slots.get_mut(slot)?.window.take()
    }
}

fn missing_motion_resource() -> EngineError {
    EngineError::AppInit {
        detail: smol_str::SmolStr::new_static("metal motion resources missing"),
    }
}

fn palette_slots(count: u32) -> usize {
    usize::try_from(count.max(1).next_power_of_two()).unwrap_or(usize::MAX)
}

fn layer_slot_signature(slots: &[crate::render::motion_gpu::LayerTransformSlot]) -> u64 {
    use crate::render::layer::{mix_hash, seed_hash};
    let mut hash = seed_hash();
    for entry in slots {
        hash = mix_hash(hash, u64::from(entry.slot));
        hash = mix_hash(hash, u64::from(entry.offset[0].to_bits()));
        hash = mix_hash(hash, u64::from(entry.offset[1].to_bits()));
    }
    hash
}

fn nanoseconds(duration: std::time::Duration) -> u64 {
    u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX)
}

fn ensure_buffer(
    device: &mut Device,
    target: &mut Option<MotionBuffer>,
    capacity: &mut usize,
    bytes: usize,
    minimum: usize,
    options: MTLResourceOptions,
    label: &str,
    retired: &mut Vec<GpuResourceHandle>,
) -> Result<(), EngineError> {
    if target.is_some() && *capacity >= bytes.max(1) {
        return Ok(());
    }
    let rounded = bytes.next_power_of_two().max(minimum);
    if let Some(old) = target.take() {
        retired.push(old.handle);
    }
    let name = NSString::from_str(label);
    let buffer = device
        .raw()
        .newBufferWithLength_options(rounded, options)
        .ok_or_else(|| init_error("newBufferWithLength_options(motion)", "returned nil"))?;
    buffer.setLabel(Some(&name));
    let handle = device.allocate(GpuObject::Buffer(buffer.clone()));
    *target = Some(MotionBuffer { buffer, handle });
    *capacity = rounded;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{
        sync::Arc,
        time::{Duration, Instant},
    };

    use super::{MOTION_PALETTE_BYTES, MOTION_REPORT_CAPACITY_MIN, palette_slots};
    use crate::{
        interaction::Easing,
        math::{DevicePixelRatio, DeviceRect, LogicalPoint, LogicalRect, dp, px},
        paint::{
            color::{Color, ColorResolver},
            instance::InstanceEncoder,
            primitive::{Primitive, Quad, QuadPaint},
            scene::ChunkStore,
        },
        render::{
            chain::{ChainStore, EffectId, EffectNode, Palettes, translate_slot},
            compositor::{FramePlan, plan},
            damage::DamageSummary,
            macos::{compositor::GpuRenderer, readback::ReadbackImage},
            motion::{MotionBinding, MotionEvaluation, MotionTable, MotionTrack, MotionValue},
            motion_gpu::{
                GpuMotionReport, MOTION_REPORT_ENTRY_BYTES, MOTION_REPORT_HEADER_BYTES,
                MOTION_TRACK_BYTES, MotionFrameData,
            },
            timer::FrameTimings,
        },
        window::{FrameIndex, WindowId},
    };

    fn resolver() -> ColorResolver {
        ColorResolver
    }

    fn pixel(image: &ReadbackImage, width: u32, x: u32, y: u32) -> [u8; 4] {
        let index = ((y * width + x) * 4) as usize;
        [
            image.rgba8[index],
            image.rgba8[index + 1],
            image.rgba8[index + 2],
            image.rgba8[index + 3],
        ]
    }

    fn full_plan(size: (u32, u32)) -> FramePlan {
        FramePlan::new(
            plan(
                DamageSummary {
                    full: true,
                    rects: 0,
                },
                &[],
                DeviceRect::new(dp(0), dp(0), dp(size.0 as i32), dp(size.1 as i32)),
            ),
            true,
        )
    }

    fn quad(bounds: LogicalRect, fill: Color) -> Primitive {
        Primitive::Quad(Quad {
            bounds,
            corner_radius: [px(0.0); 4],
            paint: QuadPaint::Solid { fill, border: None },
        })
    }

    fn motion_table(
        binding: MotionBinding,
        value: MotionValue,
        start: Instant,
        generation: u64,
    ) -> Arc<MotionTable> {
        Arc::new(MotionTable::new(
            vec![MotionTrack {
                binding,
                value,
                start,
                curve: crate::interaction::MotionCurve::Tween {
                    duration: Duration::from_millis(400),
                    easing: Easing::Linear,
                },
            }],
            generation,
        ))
    }

    fn motion_frame(
        table: Arc<MotionTable>,
        generation: u64,
        seq: u64,
        now: Instant,
        time_base: Instant,
    ) -> Arc<MotionFrameData> {
        Arc::new(MotionFrameData {
            window: WindowId::from_raw(1),
            table,
            generation,
            seq,
            now,
            time_base,
        })
    }

    fn translate_scene(base: LogicalPoint, encoder: &mut InstanceEncoder) -> (Arc<Palettes>, u32) {
        let mut chains = ChainStore::new();
        let transform = chains.alloc_translate(base);
        chains.rebuild_palettes(DevicePixelRatio::ONE);
        let palette = chains.palette_payload();
        let slot = translate_slot(transform.index()).expect("transform slot");
        let mut scene = ChunkStore::empty();
        let chunk = scene.new_chunk();
        assert!(scene.push(
            chunk,
            quad(
                LogicalRect::new(px(0.0), px(0.0), px(8.0), px(8.0)),
                Color::WHITE,
            )
        ));
        assert!(scene.set_chunk_translate(chunk, transform.index()));
        scene.set_order(&[chunk]);
        encoder
            .encode(
                &scene,
                DevicePixelRatio::ONE,
                resolver(),
                &crate::paint::geometry_store::GeometryStore::new(),
            )
            .expect("encode");
        (palette, slot)
    }

    #[test]
    fn the_motion_buffer_strides_match_the_shared_layout() {
        assert_eq!(MOTION_TRACK_BYTES, 96);
        assert_eq!(MOTION_PALETTE_BYTES, 16);
        assert_eq!(MOTION_REPORT_HEADER_BYTES, 256);
        assert_eq!(MOTION_REPORT_ENTRY_BYTES, 32);
        assert_eq!(MOTION_REPORT_CAPACITY_MIN, 64);
    }

    #[test]
    fn palette_slots_always_cover_the_base_tables() {
        assert_eq!(palette_slots(0), 1);
        assert_eq!(palette_slots(3), 4);
        assert_eq!(palette_slots(64), 64);
        assert_eq!(palette_slots(65), 128);
    }

    #[test]
    fn gpu_motion_translate_palette_matches_the_cpu_authoritative_palette() {
        let mut renderer = GpuRenderer::new_offscreen((32, 32)).expect("metal offscreen renderer");
        let mut encoder = InstanceEncoder::new();
        let (palette, slot) = translate_scene(LogicalPoint::new(px(4.0), px(4.0)), &mut encoder);
        let buffer = encoder.buffer();
        let start = Instant::now();
        let table = motion_table(
            MotionBinding::Translate { slot },
            MotionValue::DevicePair {
                from: [0.0, 0.0],
                to: [16.0, 0.0],
            },
            start,
            11,
        );
        let now = start + Duration::from_millis(200);
        let motion = motion_frame(table, 11, 1, now, start);
        let image = renderer
            .render_motion_snapshot(buffer, Some(Arc::clone(&palette)), None, motion)
            .expect("motion snapshot");
        let report = renderer.take_motion_report().expect("motion report");
        assert!(!report.done, "半程不得报告完成");
        assert_eq!(report.generation, 11);
        assert_eq!(report.seq, 1);
        assert_eq!(report.translate_for(slot), Some([8.0, 0.0]));
        assert_eq!(
            renderer.motion_counters(),
            (1, 1),
            "一帧一次 dispatch + 一次回读"
        );
        let mut evaluation = MotionEvaluation::default();
        evaluation.translates.push((slot, [8.0, 0.0]));
        let patched = palette
            .with_motion(&evaluation, 77)
            .expect("patched palette");
        let reference = renderer
            .render_snapshot(buffer, Some(patched), None)
            .expect("reference snapshot");
        assert_eq!(
            image.rgba8, reference.rgba8,
            "GPU 平移求值调色板与 CPU 权威调色板像素必须 0 diff"
        );
        assert_eq!(pixel(&image, 32, 9, 4), [255, 255, 255, 255]);
        assert_eq!(
            pixel(&image, 32, 2, 2),
            [0, 0, 0, 0],
            "旧位置必须被整帧覆盖"
        );
        assert_eq!(
            pixel(&image, 32, 9, 9),
            [0, 0, 0, 0],
            "切片位移是绝对设备位移"
        );
    }

    #[test]
    fn gpu_motion_translate_reports_done_at_the_end_of_the_curve() {
        let mut renderer = GpuRenderer::new_offscreen((32, 32)).expect("metal offscreen renderer");
        let mut encoder = InstanceEncoder::new();
        let (palette, slot) = translate_scene(LogicalPoint::new(px(4.0), px(4.0)), &mut encoder);
        let buffer = encoder.buffer();
        let start = Instant::now();
        let table = motion_table(
            MotionBinding::Translate { slot },
            MotionValue::DevicePair {
                from: [0.0, 0.0],
                to: [16.0, 0.0],
            },
            start,
            12,
        );
        let now = start + Duration::from_millis(400);
        let motion = motion_frame(table, 12, 2, now, start);
        let image = renderer
            .render_motion_snapshot(buffer, Some(Arc::clone(&palette)), None, motion)
            .expect("motion snapshot");
        let report = renderer.take_motion_report().expect("motion report");
        assert!(report.done, "到达终点必须报告 done");
        assert_eq!(report.translate_for(slot), Some([16.0, 0.0]));
        let mut evaluation = MotionEvaluation::default();
        evaluation.translates.push((slot, [16.0, 0.0]));
        let patched = palette
            .with_motion(&evaluation, 78)
            .expect("patched palette");
        let reference = renderer
            .render_snapshot(buffer, Some(patched), None)
            .expect("reference snapshot");
        assert_eq!(image.rgba8, reference.rgba8, "终点帧像素必须 0 diff");
        assert_eq!(pixel(&image, 32, 17, 4), [255, 255, 255, 255]);
    }

    #[test]
    fn gpu_motion_scale_palette_matches_the_cpu_authoritative_palette() {
        let mut renderer = GpuRenderer::new_offscreen((48, 48)).expect("metal offscreen renderer");
        let mut encoder = InstanceEncoder::new();
        let (palette, slot) = translate_scene(LogicalPoint::new(px(4.0), px(4.0)), &mut encoder);
        let buffer = encoder.buffer();
        let start = Instant::now();
        let table = motion_table(
            MotionBinding::Scale { slot },
            MotionValue::ScalePair {
                from: [1.0, 1.0],
                to: [1.5, 2.5],
            },
            start,
            13,
        );
        let now = start + Duration::from_millis(200);
        let motion = motion_frame(table, 13, 3, now, start);
        let image = renderer
            .render_motion_snapshot(buffer, Some(Arc::clone(&palette)), None, motion)
            .expect("motion snapshot");
        let report = renderer.take_motion_report().expect("motion report");
        assert_eq!(report.scale_for(slot), Some([1.25, 1.75]));
        let mut evaluation = MotionEvaluation::default();
        evaluation.scales.push((slot, [1.25, 1.75]));
        let patched = palette
            .with_motion(&evaluation, 79)
            .expect("patched palette");
        let reference = renderer
            .render_snapshot(buffer, Some(patched), None)
            .expect("reference snapshot");
        assert_eq!(
            image.rgba8, reference.rgba8,
            "GPU 缩放求值调色板像素必须 0 diff"
        );
    }

    #[test]
    fn gpu_motion_opacity_palette_matches_the_cpu_authoritative_palette() {
        let mut renderer = GpuRenderer::new_offscreen((32, 32)).expect("metal offscreen renderer");
        let mut chains = ChainStore::new();
        let effect = chains.alloc_effect(EffectNode::new(EffectId::NONE, 0.5, 0));
        chains.rebuild_palettes(DevicePixelRatio::ONE);
        let palette = chains.palette_payload();
        let effect_index = effect.index();
        assert_eq!(palette.alpha(effect_index), 0.5);
        let mut scene = ChunkStore::empty();
        let chunk = scene.new_chunk();
        assert!(scene.push(
            chunk,
            quad(
                LogicalRect::new(px(0.0), px(0.0), px(8.0), px(8.0)),
                Color::WHITE,
            )
        ));
        assert!(scene.set_chunk_effect(chunk, effect_index));
        scene.set_order(&[chunk]);
        let mut encoder = InstanceEncoder::new();
        let buffer = encoder
            .encode(
                &scene,
                DevicePixelRatio::ONE,
                resolver(),
                &crate::paint::geometry_store::GeometryStore::new(),
            )
            .expect("encode");
        let start = Instant::now();
        let table = motion_table(
            MotionBinding::Alpha {
                effect: effect_index,
                local: 0.5,
                divisor: 1.0,
                alpha: Arc::from([effect_index]),
                linear_up: Arc::from([]),
            },
            MotionValue::Scalar { from: 1.0, to: 0.0 },
            start,
            14,
        );
        let now = start + Duration::from_millis(200);
        let motion = motion_frame(table, 14, 4, now, start);
        let image = renderer
            .render_motion_snapshot(buffer, Some(Arc::clone(&palette)), None, motion)
            .expect("motion snapshot");
        let report = renderer.take_motion_report().expect("motion report");
        assert_eq!(report.value_for(effect_index), Some(0.5));
        let mut evaluation = MotionEvaluation::default();
        evaluation.values.push((effect_index, 0.5));
        evaluation.local.push((effect_index, 0.25));
        evaluation.alpha_factor.push((effect_index, 0.5));
        let patched = palette
            .with_motion(&evaluation, 80)
            .expect("patched palette");
        let reference = renderer
            .render_snapshot(buffer, Some(patched), None)
            .expect("reference snapshot");
        assert_eq!(
            image.rgba8, reference.rgba8,
            "GPU 不透明度求值调色板像素必须 0 diff"
        );
        let sample = pixel(&image, 32, 4, 4);
        assert_eq!(sample[3], 64, "0.5 基础 α × 0.5 曲线 = 0.25（8 bit 舍入）");
    }

    fn nested_opacity_palette() -> (Arc<Palettes>, u32, u32) {
        let mut chains = ChainStore::new();
        let outer = chains.alloc_effect(EffectNode::new(EffectId::NONE, 0.5, 0));
        let inner = chains.alloc_effect(EffectNode::new(outer, 0.5, 0));
        chains.rebuild_palettes(DevicePixelRatio::ONE);
        (chains.palette_payload(), outer.index(), inner.index())
    }

    #[test]
    fn gpu_motion_nested_opacity_matches_the_cpu_authoritative_palette() {
        let mut renderer = GpuRenderer::new_offscreen((32, 32)).expect("metal offscreen renderer");
        let (palette, outer, inner) = nested_opacity_palette();
        assert_eq!(palette.alpha(outer), 0.5);
        assert_eq!(palette.alpha(inner), 0.25, "嵌套组 α 必须先乘父级");
        let mut scene = ChunkStore::empty();
        let first = scene.new_chunk();
        assert!(scene.push(
            first,
            quad(
                LogicalRect::new(px(0.0), px(0.0), px(8.0), px(8.0)),
                Color::WHITE,
            )
        ));
        assert!(scene.set_chunk_effect(first, outer));
        let second = scene.new_chunk();
        assert!(scene.push(
            second,
            quad(
                LogicalRect::new(px(16.0), px(0.0), px(24.0), px(8.0)),
                Color::WHITE,
            )
        ));
        assert!(scene.set_chunk_effect(second, inner));
        scene.set_order(&[first, second]);
        let mut encoder = InstanceEncoder::new();
        let buffer = encoder
            .encode(
                &scene,
                DevicePixelRatio::ONE,
                resolver(),
                &crate::paint::geometry_store::GeometryStore::new(),
            )
            .expect("encode");
        let start = Instant::now();
        let table = Arc::new(MotionTable::new(
            vec![
                MotionTrack {
                    binding: MotionBinding::Alpha {
                        effect: outer,
                        local: 0.5,
                        divisor: 1.0,
                        alpha: Arc::from([outer, inner]),
                        linear_up: Arc::from([inner]),
                    },
                    value: MotionValue::Scalar { from: 1.0, to: 0.0 },
                    start,
                    curve: crate::interaction::MotionCurve::Tween {
                        duration: Duration::from_millis(400),
                        easing: Easing::Linear,
                    },
                },
                MotionTrack {
                    binding: MotionBinding::Alpha {
                        effect: inner,
                        local: 0.5,
                        divisor: 1.0,
                        alpha: Arc::from([inner]),
                        linear_up: Arc::from([]),
                    },
                    value: MotionValue::Scalar { from: 1.0, to: 0.0 },
                    start,
                    curve: crate::interaction::MotionCurve::Tween {
                        duration: Duration::from_millis(400),
                        easing: Easing::Linear,
                    },
                },
            ],
            15,
        ));
        let now = start + Duration::from_millis(200);
        let motion = motion_frame(table, 15, 5, now, start);
        let image = renderer
            .render_motion_snapshot(buffer, Some(Arc::clone(&palette)), None, motion)
            .expect("motion snapshot");
        let report: GpuMotionReport = renderer.take_motion_report().expect("motion report");
        assert_eq!(report.value_for(outer), Some(0.5));
        assert_eq!(report.value_for(inner), Some(0.5));
        let mut evaluation = MotionEvaluation::default();
        evaluation.values.push((outer, 0.5));
        evaluation.values.push((inner, 0.5));
        evaluation.local.push((outer, 0.25));
        evaluation.local.push((inner, 0.25));
        evaluation.alpha_factor.push((outer, 0.5));
        evaluation.alpha_factor.push((inner, 0.5));
        evaluation.alpha_factor.push((inner, 0.5));
        evaluation.linear_up_factor.push((inner, 0.5));
        let patched = palette
            .with_motion(&evaluation, 81)
            .expect("patched palette");
        let reference = renderer
            .render_snapshot(buffer, Some(patched), None)
            .expect("reference snapshot");
        assert_eq!(
            image.rgba8, reference.rgba8,
            "嵌套 GPU 求值调色板像素必须 0 diff"
        );
    }

    #[test]
    fn gpu_motion_palette_upload_skips_the_second_dispatch_for_the_same_generation() {
        let mut renderer = GpuRenderer::new_offscreen((24, 24)).expect("metal offscreen renderer");
        let mut encoder = InstanceEncoder::new();
        let (palette, slot) = translate_scene(LogicalPoint::new(px(0.0), px(0.0)), &mut encoder);
        let buffer = encoder.buffer();
        let start = Instant::now();
        let table = motion_table(
            MotionBinding::Translate { slot },
            MotionValue::DevicePair {
                from: [0.0, 0.0],
                to: [0.0, 8.0],
            },
            start,
            21,
        );
        let motion = motion_frame(Arc::clone(&table), 21, 1, start, start);
        let mut frame = full_plan((24, 24));
        let mut timings = FrameTimings::new();
        let mut payload = crate::render::frame::FramePayload::full(buffer, Vec::new(), Vec::new());
        payload.set_palette(Some(Arc::clone(&palette)));
        payload.set_motion(Some(motion));
        renderer
            .submit_snapshot(FrameIndex::from_raw(1), &payload, &mut frame, &mut timings)
            .expect("first motion frame");
        let first = renderer.take_motion_report().expect("first report");
        assert_eq!(first.translate_for(slot), Some([0.0, 0.0]));
        let motion = motion_frame(table, 21, 2, start + Duration::from_millis(400), start);
        payload.set_motion(Some(motion));
        let mut frame = full_plan((24, 24));
        renderer
            .submit_snapshot(FrameIndex::from_raw(2), &payload, &mut frame, &mut timings)
            .expect("second motion frame");
        let second = renderer.take_motion_report().expect("second report");
        assert!(second.done, "终点帧必须 done");
        assert_eq!(second.generation, 21);
        assert_eq!(second.seq, 2);
        assert_eq!(
            renderer.motion_counters(),
            (2, 2),
            "每帧一次 dispatch + 一次回读"
        );
    }

    #[test]
    fn gpu_motion_layer_transform_track_writes_and_reports_through_the_layer_table() {
        let mut renderer = GpuRenderer::new_offscreen((32, 32)).expect("metal offscreen renderer");
        let mut encoder = InstanceEncoder::new();
        let (palette, slot) = translate_scene(LogicalPoint::new(px(0.0), px(0.0)), &mut encoder);
        let buffer = encoder.buffer();
        let bounds = LogicalRect::new(px(0.0), px(0.0), px(32.0), px(32.0));
        let layer = crate::render::layer::LayerOp {
            effect: EffectId::new(0, 1),
            base: crate::paint::scene::ChainId::NONE,
            transform: crate::render::chain::TransformId::new(slot.saturating_sub(1), 1),
            pivot: [10.0, 20.0],
            clip: crate::render::chain::ClipId::NONE,
            target: crate::render::layer::LayerTarget::bucket(bounds, DevicePixelRatio::ONE),
            composite: 1.0,
            alpha_animated: false,
            transform_animated: true,
            depth: 0,
            nested: 0,
            parent: 0,
            bounds,
            origin: [0.0, 0.0],
            content_epoch: 0,
            structure_epoch: 0,
            cache: false,
            content: smallvec::SmallVec::new(),
        };
        let start = Instant::now();
        let table = Arc::new(MotionTable::new(
            vec![
                MotionTrack {
                    binding: MotionBinding::LayerTranslate { slot },
                    value: MotionValue::DevicePair {
                        from: [0.0, 0.0],
                        to: [16.0, 0.0],
                    },
                    start,
                    curve: crate::interaction::MotionCurve::Tween {
                        duration: Duration::from_millis(400),
                        easing: Easing::Linear,
                    },
                },
                MotionTrack {
                    binding: MotionBinding::LayerScale { slot },
                    value: MotionValue::ScalePair {
                        from: [1.0, 1.0],
                        to: [1.5, 2.5],
                    },
                    start,
                    curve: crate::interaction::MotionCurve::Tween {
                        duration: Duration::from_millis(400),
                        easing: Easing::Linear,
                    },
                },
            ],
            61,
        ));
        let now = start + Duration::from_millis(200);
        let motion = motion_frame(table, 61, 5, now, start);
        renderer
            .render_motion_snapshot(
                buffer,
                Some(palette),
                Some(Arc::from(vec![layer].as_slice())),
                motion,
            )
            .expect("layer transform motion snapshot");
        let report = renderer.take_motion_report().expect("motion report");
        assert_eq!(
            report.translate_for(slot),
            Some([8.0, 0.0]),
            "半程平移曲线值"
        );
        assert_eq!(
            report.scale_for(slot),
            Some([1.25, 1.75]),
            "半程缩放曲线值必须逐轴"
        );
        assert!(!report.done, "半程不得报告完成");
        assert_eq!(
            renderer.motion_counters(),
            (1, 1),
            "一帧一次 dispatch + 一次回读（层变换表走同一 compute）"
        );
    }

    fn spring_spec(stiffness: f32, damping: f32, mass: f32) -> crate::interaction::AnimationSpec {
        crate::interaction::AnimationSpec::spring(
            crate::interaction::Spring::new(stiffness, damping, mass).expect("合法 spring 参数"),
        )
    }

    fn spring_regimes() -> [crate::interaction::AnimationSpec; 3] {
        [
            spring_spec(220.0, 26.0, 1.0),
            spring_spec(100.0, 20.0, 1.0),
            spring_spec(100.0, 40.0, 1.0),
        ]
    }

    const SPRING_PHASES: [f32; 5] = [0.0, 0.25, 0.5, 0.75, 1.0];

    fn assert_report_matches(expected: f32, actual: Option<f32>, tolerance: f32, label: &str) {
        let actual = actual.unwrap_or_else(|| panic!("{label}: 报告缺少该槽位"));
        assert!(
            (expected - actual).abs() <= tolerance,
            "{label}: CPU 权威 {expected:?} 与 GPU 报告 {actual:?} 必须在 {tolerance} 内（硬件超越函数库与 libm 可差数个 ULP）"
        );
    }

    #[test]
    fn gpu_spring_curves_match_the_cpu_authority() {
        let mut renderer = GpuRenderer::new_offscreen((32, 32)).expect("offscreen renderer");
        let mut encoder = InstanceEncoder::new();
        let (palette, slot) = translate_scene(LogicalPoint::new(px(4.0), px(4.0)), &mut encoder);
        let buffer = encoder.buffer();
        let mut generation = 120u64;
        for spec in spring_regimes() {
            let settle = spec.duration();
            for phase in SPRING_PHASES {
                let start = Instant::now();
                let now = start + settle.mul_f64(f64::from(phase));
                for (binding, value) in [
                    (
                        MotionBinding::Translate { slot },
                        MotionValue::DevicePair {
                            from: [0.0, 0.0],
                            to: [16.0, 12.0],
                        },
                    ),
                    (
                        MotionBinding::Scale { slot },
                        MotionValue::ScalePair {
                            from: [1.0, 1.0],
                            to: [1.5, 2.5],
                        },
                    ),
                ] {
                    generation += 1;
                    let translate = matches!(binding, MotionBinding::Translate { .. });
                    let table = Arc::new(MotionTable::new(
                        vec![MotionTrack {
                            binding,
                            value,
                            start,
                            curve: spec.curve(),
                        }],
                        generation,
                    ));
                    let motion = motion_frame(Arc::clone(&table), generation, 1, now, start);
                    let image = renderer
                        .render_motion_snapshot(buffer, Some(Arc::clone(&palette)), None, motion)
                        .expect("spring motion snapshot");
                    let report = renderer.take_motion_report().expect("motion report");
                    let evaluation = table.evaluate(now);
                    if translate {
                        let cpu = evaluation.translate_for(slot).expect("cpu translate");
                        assert_report_matches(
                            cpu[0],
                            report.translate_for(slot).map(|value| value[0]),
                            1.0,
                            "spring translate x",
                        );
                        assert_report_matches(
                            cpu[1],
                            report.translate_for(slot).map(|value| value[1]),
                            1.0,
                            "spring translate y",
                        );
                    } else {
                        let cpu = evaluation.scale_for(slot).expect("cpu scale");
                        let gpu = report.scale_for(slot).expect("gpu scale");
                        assert_report_matches(cpu[0], Some(gpu[0]), 1e-4, "spring scale sx");
                        assert_report_matches(cpu[1], Some(gpu[1]), 1e-4, "spring scale sy");
                    }
                    let patched = palette
                        .with_motion(&evaluation, 200 + generation as u32)
                        .expect("patched palette");
                    let reference = renderer
                        .render_snapshot(buffer, Some(patched), None)
                        .expect("authority snapshot");
                    assert_eq!(
                        image.rgba8, reference.rgba8,
                        "spring 曲线 GPU 求值帧与 CPU 权威调色板帧必须 0 diff（phase={phase}）"
                    );
                }
            }
        }
    }

    #[test]
    fn gpu_spring_endpoints_hit_the_exact_from_and_to_values() {
        let mut renderer = GpuRenderer::new_offscreen((24, 24)).expect("offscreen renderer");
        let mut encoder = InstanceEncoder::new();
        let (palette, slot) = translate_scene(LogicalPoint::new(px(0.0), px(0.0)), &mut encoder);
        let buffer = encoder.buffer();
        for (generation, spec) in spring_regimes().into_iter().enumerate() {
            let start = Instant::now();
            let table = Arc::new(MotionTable::new(
                vec![MotionTrack {
                    binding: MotionBinding::Translate { slot },
                    value: MotionValue::DevicePair {
                        from: [0.0, 0.0],
                        to: [8.0, 8.0],
                    },
                    start,
                    curve: spec.curve(),
                }],
                300 + generation as u64,
            ));
            let settle = spec.duration();
            let motion = motion_frame(Arc::clone(&table), 300 + generation as u64, 1, start, start);
            renderer
                .render_motion_snapshot(buffer, Some(Arc::clone(&palette)), None, motion)
                .expect("spring start snapshot");
            let report = renderer.take_motion_report().expect("motion report");
            assert_eq!(
                report.translate_for(slot),
                Some([0.0, 0.0]),
                "0% 必须精确等于 from（零初速）"
            );
            let motion = motion_frame(
                Arc::clone(&table),
                300 + generation as u64,
                2,
                start + settle,
                start,
            );
            renderer
                .render_motion_snapshot(buffer, Some(Arc::clone(&palette)), None, motion)
                .expect("spring settle snapshot");
            let report = renderer.take_motion_report().expect("motion report");
            assert_eq!(
                report.translate_for(slot),
                Some([8.0, 8.0]),
                "100% 必须精确等于 to（settle clamp）"
            );
            assert!(report.done, "settle 之后必须报告完成");
        }
    }
}
