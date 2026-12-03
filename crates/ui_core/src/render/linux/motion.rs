use std::{sync::Arc, time::Instant};

use ash::vk;
use smol_str::SmolStr;

use crate::{
    error::EngineError,
    render::{
        chain::Palettes,
        frame::{FrameSlot, MAX_FRAMES_IN_FLIGHT},
        linux::{
            device::{DeferredHandles, GpuBuffer, SharedGpu, init_error},
            memory::MemoryNeed,
            pipeline::shader_module,
        },
        motion_gpu::{
            GpuMotionPlan, GpuMotionReport, MOTION_REPORT_ENTRY_BYTES, MOTION_REPORT_HEADER_BYTES,
            MotionFrameData, MotionUploadOffsets,
        },
        retire::GpuResourceHandle,
    },
    window::WindowId,
};

const MOTION_CS: &str = concat!(env!("OUT_DIR"), "/shaders/motion.cs.spv");

const MOTION_PALETTE_BYTES: u64 = 16;

const MOTION_ROOT_BYTES: u32 = 64;

const MOTION_PLAN_CAPACITY_MIN: u64 = 1024;

const MOTION_PALETTE_SLOTS_MIN: u32 = 64;

const MOTION_REPORT_CAPACITY_MIN: u64 = 256;

const MOTION_PALETTE_IDENTITY: [f32; 4] = [0.0, 0.0, 1.0, 1.0];

const MOTION_ALPHA_IDENTITY: [f32; 4] = [1.0, 1.0, 1.0, 1.0];

pub(crate) struct MotionInputs<'a> {
    pub data: &'a MotionFrameData,
    pub palette: Option<&'a Palettes>,
    pub base_palette: (vk::Buffer, u64),
    pub base_alpha: (vk::Buffer, u64),
    pub layer_slots: u32,
    pub layers: &'a [crate::render::layer::LayerOp],
    pub scale: f32,
}

pub(crate) struct MotionBinding {
    pub palette: vk::Buffer,
    pub alpha: vk::Buffer,
    pub layer_alpha: vk::Buffer,
    pub layer_transform: vk::Buffer,
}

pub(crate) struct MotionPipeline {
    device: ash::Device,
    set_layout: vk::DescriptorSetLayout,
    layout: vk::PipelineLayout,
    pipeline: vk::Pipeline,
    pool: vk::DescriptorPool,
    sets: [vk::DescriptorSet; MAX_FRAMES_IN_FLIGHT],
    slots: Vec<MotionSlot>,
    cached_plan: Option<(u64, u64, Arc<GpuMotionPlan>)>,
    dispatches: u64,
    readbacks: u64,
    handles: DeferredHandles,
}

struct MotionSlot {
    plan: Option<GpuBuffer>,
    plan_capacity: u64,
    plan_generation: u64,
    palette: Option<GpuBuffer>,
    palette_slots: u32,
    alpha: Option<GpuBuffer>,
    alpha_slots: u32,
    layer_alpha: Option<GpuBuffer>,
    layer_alpha_slots: u32,
    layer_transform: Option<GpuBuffer>,
    layer_transform_slots: u32,
    report: Option<GpuBuffer>,
    report_capacity: u64,
    base_token: Option<BaseToken>,
    window: Option<WindowId>,
    pending_report: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct BaseToken {
    palette_epoch: Option<u32>,
    palette_slots: u32,
    alpha_slots: u32,
}

impl MotionSlot {
    const fn new() -> Self {
        Self {
            plan: None,
            plan_capacity: 0,
            plan_generation: 0,
            palette: None,
            palette_slots: 0,
            alpha: None,
            alpha_slots: 0,
            layer_alpha: None,
            layer_alpha_slots: 0,
            layer_transform: None,
            layer_transform_slots: 0,
            report: None,
            report_capacity: 0,
            base_token: None,
            window: None,
            pending_report: false,
        }
    }
}

impl MotionPipeline {
    pub(crate) fn new(shared: &SharedGpu) -> Result<Self, EngineError> {
        let device = shared.raw().clone();
        let bindings = motion_bindings();
        let set_layout = unsafe {
            device.create_descriptor_set_layout(
                &vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings),
                None,
            )
        }
        .map_err(|error| {
            init_error("create_descriptor_set_layout(motion)", format!("{error:?}"))
        })?;
        let push = [vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::COMPUTE)
            .offset(0)
            .size(MOTION_ROOT_BYTES)];
        let set_layouts = [set_layout];
        let layout = match unsafe {
            device.create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default()
                    .set_layouts(&set_layouts)
                    .push_constant_ranges(&push),
                None,
            )
        } {
            Ok(layout) => layout,
            Err(error) => {
                unsafe { device.destroy_descriptor_set_layout(set_layout, None) };
                return Err(init_error(
                    "create_pipeline_layout(motion)",
                    format!("{error:?}"),
                ));
            }
        };
        let pipeline = create_motion_pipeline(&device, layout)?;
        let pool_sizes = [vk::DescriptorPoolSize::default()
            .ty(vk::DescriptorType::STORAGE_BUFFER)
            .descriptor_count(11 * MAX_FRAMES_IN_FLIGHT as u32)];
        let pool = match unsafe {
            device.create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .max_sets(MAX_FRAMES_IN_FLIGHT as u32)
                    .pool_sizes(&pool_sizes),
                None,
            )
        } {
            Ok(pool) => pool,
            Err(error) => {
                unsafe {
                    device.destroy_pipeline(pipeline, None);
                    device.destroy_pipeline_layout(layout, None);
                    device.destroy_descriptor_set_layout(set_layout, None);
                }
                return Err(init_error(
                    "create_descriptor_pool(motion)",
                    format!("{error:?}"),
                ));
            }
        };
        let layouts = [set_layout; MAX_FRAMES_IN_FLIGHT];
        let allocated = match unsafe {
            device.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(pool)
                    .set_layouts(&layouts),
            )
        } {
            Ok(sets) => sets,
            Err(error) => {
                unsafe {
                    device.destroy_descriptor_pool(pool, None);
                    device.destroy_pipeline(pipeline, None);
                    device.destroy_pipeline_layout(layout, None);
                    device.destroy_descriptor_set_layout(set_layout, None);
                }
                return Err(init_error(
                    "allocate_descriptor_sets(motion)",
                    format!("{error:?}"),
                ));
            }
        };
        let mut sets = [vk::DescriptorSet::null(); MAX_FRAMES_IN_FLIGHT];
        sets.copy_from_slice(&allocated);
        Ok(Self {
            device,
            set_layout,
            layout,
            pipeline,
            pool,
            sets,
            slots: (0..MAX_FRAMES_IN_FLIGHT)
                .map(|_| MotionSlot::new())
                .collect(),
            cached_plan: None,
            dispatches: 0,
            readbacks: 0,
            handles: DeferredHandles::default(),
        })
    }

    #[cfg(test)]
    pub(crate) fn counters(&self) -> (u64, u64) {
        (self.dispatches, self.readbacks)
    }

    pub(crate) fn leak(&mut self) {
        self.handles.leak();
    }

    pub(crate) fn release(&self, shared: &SharedGpu) {
        for slot in &self.slots {
            for buffer in [
                slot.plan.as_ref(),
                slot.palette.as_ref(),
                slot.alpha.as_ref(),
                slot.layer_alpha.as_ref(),
                slot.layer_transform.as_ref(),
                slot.report.as_ref(),
            ]
            .into_iter()
            .flatten()
            {
                let _ = shared.release(buffer.handle);
            }
        }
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
        shared: &SharedGpu,
        command: vk::CommandBuffer,
        slot: FrameSlot,
        inputs: MotionInputs<'_>,
        retired: &mut Vec<GpuResourceHandle>,
    ) -> Result<MotionBinding, EngineError> {
        let layer_transform_slots =
            crate::render::layer::layer_transform_slots(inputs.layers, inputs.scale);
        let Some(plan) = self.plan_for(inputs.data, &layer_transform_slots) else {
            return Err(EngineError::AppInit {
                detail: SmolStr::new_static("motion frame carries an empty track plan"),
            });
        };
        let base_palette_slots = inputs
            .palette
            .map_or(1, |palette| palette.device_transforms().len() as u32)
            .max(1);
        let base_alpha_slots = inputs
            .palette
            .map_or(1, |palette| palette.alpha_table_len())
            .max(1);
        let palette_capacity = palette_slots(base_palette_slots);
        let alpha_capacity = palette_slots(base_alpha_slots);
        let offsets = plan.section_offsets();
        let report_bytes = (MOTION_REPORT_HEADER_BYTES
            + plan.track_count() as usize * MOTION_REPORT_ENTRY_BYTES)
            as u64;
        let target = self
            .slots
            .get_mut(slot.index)
            .ok_or_else(|| EngineError::AppInit {
                detail: SmolStr::new_static("motion frame slot out of range"),
            })?;
        let plan_reallocated = ensure_buffer(
            shared,
            &mut target.plan,
            &mut target.plan_capacity,
            offsets.bytes as u64,
            MOTION_PLAN_CAPACITY_MIN,
            retired,
            "motion-plan",
        )?;
        if plan_reallocated {
            target.plan_generation = 0;
        }
        let palette_reallocated = ensure_palette_buffer(
            shared,
            &mut target.palette,
            &mut target.palette_slots,
            palette_capacity,
            retired,
            "motion-palette",
        )?;
        let alpha_reallocated = ensure_palette_buffer(
            shared,
            &mut target.alpha,
            &mut target.alpha_slots,
            alpha_capacity,
            retired,
            "motion-alpha",
        )?;
        ensure_palette_buffer(
            shared,
            &mut target.layer_alpha,
            &mut target.layer_alpha_slots,
            palette_slots(inputs.layer_slots.max(1)),
            retired,
            "motion-layer-alpha",
        )?;
        ensure_palette_buffer(
            shared,
            &mut target.layer_transform,
            &mut target.layer_transform_slots,
            palette_slots(base_palette_slots),
            retired,
            "motion-layer-transform",
        )?;
        let report_reallocated = ensure_buffer(
            shared,
            &mut target.report,
            &mut target.report_capacity,
            report_bytes,
            MOTION_REPORT_CAPACITY_MIN,
            retired,
            "motion-report",
        )?;
        if report_reallocated {
            target.pending_report = false;
        }
        let generation = plan.generation();
        let generation_changed = target.plan_generation != generation;
        if generation_changed || plan_reallocated {
            let plan_buffer = target.plan.as_ref().ok_or_else(missing_motion_resource)?;
            let Some(pointer) = plan_buffer.pointer else {
                return Err(init_error("motion plan", "buffer has no host mapping"));
            };
            let destination =
                unsafe { std::slice::from_raw_parts_mut(pointer, target.plan_capacity as usize) };
            plan.upload(destination);
            target.plan_generation = generation;
        }
        let token = BaseToken {
            palette_epoch: inputs.palette.map(|palette| palette.epoch()),
            palette_slots: base_palette_slots,
            alpha_slots: base_alpha_slots,
        };
        if target.base_token != Some(token) || palette_reallocated || alpha_reallocated {
            write_base(
                target
                    .palette
                    .as_ref()
                    .ok_or_else(missing_motion_resource)?,
                target.alpha.as_ref().ok_or_else(missing_motion_resource)?,
                inputs.palette,
                base_palette_slots,
                base_alpha_slots,
            );
            target.base_token = Some(token);
        }
        let now_ns = nanoseconds(inputs.data.now, inputs.data.time_base);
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
        let plan_buffer = target.plan.as_ref().ok_or_else(missing_motion_resource)?;
        let palette_buffer = target
            .palette
            .as_ref()
            .ok_or_else(missing_motion_resource)?;
        let alpha_buffer = target.alpha.as_ref().ok_or_else(missing_motion_resource)?;
        let layer_alpha_buffer = target
            .layer_alpha
            .as_ref()
            .ok_or_else(missing_motion_resource)?;
        let layer_transform_buffer = target
            .layer_transform
            .as_ref()
            .ok_or_else(missing_motion_resource)?;
        let report_buffer = target.report.as_ref().ok_or_else(missing_motion_resource)?;
        write_descriptors(
            &self.device,
            self.sets[slot.index],
            plan_buffer.buffer,
            offsets,
            inputs.base_palette,
            inputs.base_alpha,
            palette_buffer.buffer,
            alpha_buffer.buffer,
            report_buffer.buffer,
            layer_alpha_buffer.buffer,
            layer_transform_buffer.buffer,
        );
        unsafe {
            let raw = shared.raw();
            raw.cmd_bind_pipeline(command, vk::PipelineBindPoint::COMPUTE, self.pipeline);
            raw.cmd_bind_descriptor_sets(
                command,
                vk::PipelineBindPoint::COMPUTE,
                self.layout,
                0,
                &[self.sets[slot.index]],
                &[],
            );
            raw.cmd_push_constants(
                command,
                self.layout,
                vk::ShaderStageFlags::COMPUTE,
                0,
                bytemuck::cast_slice::<u32, u8>(&constants),
            );
            raw.cmd_dispatch(command, 1, 1, 1);
            let palette_barriers = [
                buffer_barrier(
                    palette_buffer.buffer,
                    vk::AccessFlags::SHADER_WRITE,
                    vk::AccessFlags::SHADER_READ,
                ),
                buffer_barrier(
                    alpha_buffer.buffer,
                    vk::AccessFlags::SHADER_WRITE,
                    vk::AccessFlags::SHADER_READ,
                ),
                buffer_barrier(
                    layer_alpha_buffer.buffer,
                    vk::AccessFlags::SHADER_WRITE,
                    vk::AccessFlags::SHADER_READ,
                ),
                buffer_barrier(
                    layer_transform_buffer.buffer,
                    vk::AccessFlags::SHADER_WRITE,
                    vk::AccessFlags::SHADER_READ,
                ),
            ];
            raw.cmd_pipeline_barrier(
                command,
                vk::PipelineStageFlags::COMPUTE_SHADER,
                vk::PipelineStageFlags::VERTEX_SHADER | vk::PipelineStageFlags::FRAGMENT_SHADER,
                vk::DependencyFlags::empty(),
                &[],
                &palette_barriers,
                &[],
            );
            let report_barriers = [buffer_barrier(
                report_buffer.buffer,
                vk::AccessFlags::SHADER_WRITE,
                vk::AccessFlags::HOST_READ,
            )];
            raw.cmd_pipeline_barrier(
                command,
                vk::PipelineStageFlags::COMPUTE_SHADER,
                vk::PipelineStageFlags::HOST,
                vk::DependencyFlags::empty(),
                &[],
                &report_barriers,
                &[],
            );
        }
        target.pending_report = true;
        target.window = Some(inputs.data.window);
        self.dispatches = self.dispatches.saturating_add(1);
        Ok(MotionBinding {
            palette: palette_buffer.buffer,
            alpha: alpha_buffer.buffer,
            layer_alpha: layer_alpha_buffer.buffer,
            layer_transform: layer_transform_buffer.buffer,
        })
    }

    pub(crate) fn read_report(&mut self, slot: usize) -> Option<GpuMotionReport> {
        let target = self.slots.get_mut(slot)?;
        if !std::mem::take(&mut target.pending_report) {
            return None;
        }
        let buffer = target.report.as_ref()?;
        let pointer = buffer.pointer?;
        let report = GpuMotionReport::decode(unsafe {
            std::slice::from_raw_parts(pointer, target.report_capacity as usize)
        });
        if report.is_some() {
            self.readbacks = self.readbacks.saturating_add(1);
        }
        report
    }

    pub(crate) fn take_window(&mut self, slot: usize) -> Option<WindowId> {
        self.slots.get_mut(slot)?.window.take()
    }
}

impl Drop for MotionPipeline {
    fn drop(&mut self) {
        if self.handles.leaked() {
            return;
        }
        unsafe {
            self.device.destroy_descriptor_pool(self.pool, None);
            self.device.destroy_pipeline(self.pipeline, None);
            self.device.destroy_pipeline_layout(self.layout, None);
            self.device
                .destroy_descriptor_set_layout(self.set_layout, None);
        }
    }
}

fn motion_bindings() -> [vk::DescriptorSetLayoutBinding<'static>; 11] {
    let storage = |binding: u32| {
        vk::DescriptorSetLayoutBinding::default()
            .binding(binding)
            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
            .descriptor_count(1)
            .stage_flags(vk::ShaderStageFlags::COMPUTE)
    };
    [
        storage(0),
        storage(1),
        storage(2),
        storage(3),
        storage(4),
        storage(5),
        storage(6),
        storage(7),
        storage(8),
        storage(9),
        storage(10),
    ]
}

fn write_descriptors(
    device: &ash::Device,
    set: vk::DescriptorSet,
    plan: vk::Buffer,
    offsets: MotionUploadOffsets,
    base_palette: (vk::Buffer, u64),
    base_alpha: (vk::Buffer, u64),
    palette: vk::Buffer,
    alpha: vk::Buffer,
    report: vk::Buffer,
    layer_alpha: vk::Buffer,
    layer_transform: vk::Buffer,
) {
    let tracks = [vk::DescriptorBufferInfo::default()
        .buffer(plan)
        .offset(0)
        .range(vk::WHOLE_SIZE)];
    let base_palette_info = [vk::DescriptorBufferInfo::default()
        .buffer(base_palette.0)
        .offset(base_palette.1)
        .range(vk::WHOLE_SIZE)];
    let base_alpha_info = [vk::DescriptorBufferInfo::default()
        .buffer(base_alpha.0)
        .offset(base_alpha.1)
        .range(vk::WHOLE_SIZE)];
    let pairs = [vk::DescriptorBufferInfo::default()
        .buffer(plan)
        .offset(offsets.alpha_pairs as u64)
        .range(vk::WHOLE_SIZE)];
    let transform_slots = [vk::DescriptorBufferInfo::default()
        .buffer(plan)
        .offset(offsets.transform_slots as u64)
        .range(vk::WHOLE_SIZE)];
    let motion_palette = [vk::DescriptorBufferInfo::default()
        .buffer(palette)
        .offset(0)
        .range(vk::WHOLE_SIZE)];
    let motion_alpha = [vk::DescriptorBufferInfo::default()
        .buffer(alpha)
        .offset(0)
        .range(vk::WHOLE_SIZE)];
    let report_entries = [vk::DescriptorBufferInfo::default()
        .buffer(report)
        .offset(MOTION_REPORT_HEADER_BYTES as u64)
        .range(vk::WHOLE_SIZE)];
    let report_header = [vk::DescriptorBufferInfo::default()
        .buffer(report)
        .offset(0)
        .range(vk::WHOLE_SIZE)];
    let motion_layer_alpha = [vk::DescriptorBufferInfo::default()
        .buffer(layer_alpha)
        .offset(0)
        .range(vk::WHOLE_SIZE)];
    let motion_layer_transform = [vk::DescriptorBufferInfo::default()
        .buffer(layer_transform)
        .offset(0)
        .range(vk::WHOLE_SIZE)];
    let writes = [
        vk::WriteDescriptorSet::default()
            .dst_set(set)
            .dst_binding(0)
            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
            .buffer_info(&tracks),
        vk::WriteDescriptorSet::default()
            .dst_set(set)
            .dst_binding(1)
            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
            .buffer_info(&base_palette_info),
        vk::WriteDescriptorSet::default()
            .dst_set(set)
            .dst_binding(2)
            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
            .buffer_info(&base_alpha_info),
        vk::WriteDescriptorSet::default()
            .dst_set(set)
            .dst_binding(3)
            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
            .buffer_info(&pairs),
        vk::WriteDescriptorSet::default()
            .dst_set(set)
            .dst_binding(4)
            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
            .buffer_info(&transform_slots),
        vk::WriteDescriptorSet::default()
            .dst_set(set)
            .dst_binding(5)
            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
            .buffer_info(&motion_palette),
        vk::WriteDescriptorSet::default()
            .dst_set(set)
            .dst_binding(6)
            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
            .buffer_info(&motion_alpha),
        vk::WriteDescriptorSet::default()
            .dst_set(set)
            .dst_binding(7)
            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
            .buffer_info(&report_entries),
        vk::WriteDescriptorSet::default()
            .dst_set(set)
            .dst_binding(8)
            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
            .buffer_info(&report_header),
        vk::WriteDescriptorSet::default()
            .dst_set(set)
            .dst_binding(9)
            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
            .buffer_info(&motion_layer_alpha),
        vk::WriteDescriptorSet::default()
            .dst_set(set)
            .dst_binding(10)
            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
            .buffer_info(&motion_layer_transform),
    ];
    unsafe { device.update_descriptor_sets(&writes, &[]) };
}

fn buffer_barrier(
    buffer: vk::Buffer,
    src: vk::AccessFlags,
    dst: vk::AccessFlags,
) -> vk::BufferMemoryBarrier<'static> {
    vk::BufferMemoryBarrier::default()
        .src_access_mask(src)
        .dst_access_mask(dst)
        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .buffer(buffer)
        .offset(0)
        .size(vk::WHOLE_SIZE)
}

fn create_motion_pipeline(
    device: &ash::Device,
    layout: vk::PipelineLayout,
) -> Result<vk::Pipeline, EngineError> {
    let module = shader_module(
        device,
        include_bytes!(concat!(env!("OUT_DIR"), "/shaders/motion.cs.spv")),
        MOTION_CS,
    )?;
    let stage = vk::PipelineShaderStageCreateInfo::default()
        .stage(vk::ShaderStageFlags::COMPUTE)
        .module(module)
        .name(c"main");
    let create = [vk::ComputePipelineCreateInfo::default()
        .stage(stage)
        .layout(layout)];
    let created =
        unsafe { device.create_compute_pipelines(vk::PipelineCache::null(), &create, None) };
    unsafe { device.destroy_shader_module(module, None) };
    match created {
        Ok(pipelines) => Ok(pipelines[0]),
        Err((_, error)) => Err(init_error(
            "create_compute_pipelines(motion)",
            format!("{error:?}"),
        )),
    }
}

fn missing_motion_resource() -> EngineError {
    EngineError::AppInit {
        detail: SmolStr::new_static("vulkan motion resources missing"),
    }
}

fn palette_slots(count: u32) -> u32 {
    count
        .max(1)
        .next_power_of_two()
        .max(MOTION_PALETTE_SLOTS_MIN)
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

fn nanoseconds(now: Instant, base: Instant) -> u64 {
    u64::try_from(now.saturating_duration_since(base).as_nanos()).unwrap_or(u64::MAX)
}

fn write_base(
    palette: &GpuBuffer,
    alpha: &GpuBuffer,
    source: Option<&Palettes>,
    palette_slots: u32,
    alpha_slots: u32,
) {
    let (Some(palette_pointer), Some(alpha_pointer)) = (palette.pointer, alpha.pointer) else {
        return;
    };
    unsafe {
        match source {
            Some(source) => {
                let transforms = source.device_transforms();
                let filled = transforms.len().min(palette_slots as usize);
                if filled > 0 {
                    std::ptr::copy_nonoverlapping(
                        transforms.as_ptr().cast::<u8>(),
                        palette_pointer,
                        filled * MOTION_PALETTE_BYTES as usize,
                    );
                }
                for index in 0..alpha_slots {
                    let entry = source.alpha_table_entry(index);
                    std::ptr::copy_nonoverlapping(
                        entry.as_ptr().cast::<u8>(),
                        alpha_pointer.add(index as usize * MOTION_PALETTE_BYTES as usize),
                        MOTION_PALETTE_BYTES as usize,
                    );
                }
            }
            None => {
                std::ptr::copy_nonoverlapping(
                    MOTION_PALETTE_IDENTITY.as_ptr().cast::<u8>(),
                    palette_pointer,
                    MOTION_PALETTE_BYTES as usize,
                );
                for index in 0..alpha_slots {
                    std::ptr::copy_nonoverlapping(
                        MOTION_ALPHA_IDENTITY.as_ptr().cast::<u8>(),
                        alpha_pointer.add(index as usize * MOTION_PALETTE_BYTES as usize),
                        MOTION_PALETTE_BYTES as usize,
                    );
                }
            }
        }
    }
}

fn ensure_buffer(
    shared: &SharedGpu,
    target: &mut Option<GpuBuffer>,
    capacity: &mut u64,
    bytes: u64,
    minimum: u64,
    retired: &mut Vec<GpuResourceHandle>,
    context: &'static str,
) -> Result<bool, EngineError> {
    if target.is_some() && *capacity >= bytes.max(1) {
        return Ok(false);
    }
    let rounded = bytes.max(1).next_power_of_two().max(minimum);
    if let Some(old) = target.take() {
        retired.push(old.handle);
    }
    let buffer = shared.allocate_buffer(
        rounded,
        vk::BufferUsageFlags::STORAGE_BUFFER,
        MemoryNeed::HOST_WRITABLE,
    )?;
    if buffer.pointer.is_none() {
        let _ = shared.release(buffer.handle);
        return Err(init_error(context, "buffer has no host mapping"));
    }
    *target = Some(buffer);
    *capacity = rounded;
    Ok(true)
}

fn ensure_palette_buffer(
    shared: &SharedGpu,
    target: &mut Option<GpuBuffer>,
    slots: &mut u32,
    wanted: u32,
    retired: &mut Vec<GpuResourceHandle>,
    context: &'static str,
) -> Result<bool, EngineError> {
    if target.is_some() && *slots >= wanted {
        return Ok(false);
    }
    if let Some(old) = target.take() {
        retired.push(old.handle);
    }
    let buffer = shared.allocate_buffer(
        u64::from(wanted) * MOTION_PALETTE_BYTES,
        vk::BufferUsageFlags::STORAGE_BUFFER,
        MemoryNeed::HOST_WRITABLE,
    )?;
    if buffer.pointer.is_none() {
        let _ = shared.release(buffer.handle);
        return Err(init_error(context, "buffer has no host mapping"));
    }
    *target = Some(buffer);
    *slots = wanted;
    Ok(true)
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
            linux::{compositor::GpuRenderer, device::gpu_test_lock, readback::ReadbackImage},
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
        assert_eq!(MOTION_REPORT_CAPACITY_MIN, 256);
    }

    #[test]
    fn palette_slots_always_cover_the_base_tables() {
        assert_eq!(palette_slots(0), 64);
        assert_eq!(palette_slots(3), 64);
        assert_eq!(palette_slots(64), 64);
        assert_eq!(palette_slots(65), 128);
    }

    #[test]
    fn gpu_motion_translate_palette_matches_the_cpu_authoritative_palette() {
        let _guard = gpu_test_lock();
        let mut renderer = GpuRenderer::new_offscreen((32, 32)).expect("vulkan offscreen renderer");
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
        let _guard = gpu_test_lock();
        let mut renderer = GpuRenderer::new_offscreen((32, 32)).expect("vulkan offscreen renderer");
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
        let _guard = gpu_test_lock();
        let mut renderer = GpuRenderer::new_offscreen((48, 48)).expect("vulkan offscreen renderer");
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
        let _guard = gpu_test_lock();
        let mut renderer = GpuRenderer::new_offscreen((32, 32)).expect("vulkan offscreen renderer");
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
        let _guard = gpu_test_lock();
        let mut renderer = GpuRenderer::new_offscreen((32, 32)).expect("vulkan offscreen renderer");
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
        let _guard = gpu_test_lock();
        let mut renderer = GpuRenderer::new_offscreen((24, 24)).expect("vulkan offscreen renderer");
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
    fn a_gpu_motion_frame_produces_no_validation_errors() {
        let _guard = gpu_test_lock();
        let mut renderer = GpuRenderer::new_offscreen((32, 32)).expect("vulkan offscreen renderer");
        if !renderer.validation_enabled() {
            eprintln!("skip: Vulkan validation layer is not enabled");
            return;
        }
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
            31,
        );
        let motion = motion_frame(table, 31, 1, start + Duration::from_millis(200), start);
        let (errors_before, _) = crate::render::linux::instance::validation_counts();
        let image = renderer
            .render_motion_snapshot(buffer, Some(Arc::clone(&palette)), None, motion)
            .expect("motion snapshot");
        let (errors_after, _) = crate::render::linux::instance::validation_counts();
        assert_eq!(
            errors_after, errors_before,
            "GPU 动画帧不得触发 Vulkan 验证层 ERROR（compute/descriptor/barrier）"
        );
        assert_eq!(pixel(&image, 32, 9, 4), [255, 255, 255, 255]);
    }

    #[test]
    fn gpu_motion_layer_transform_track_writes_and_reports_through_the_layer_table() {
        let mut renderer = GpuRenderer::new_offscreen((32, 32)).expect("vulkan offscreen renderer");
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
        let _guard = crate::render::linux::device::gpu_test_lock();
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
