use std::sync::Arc;
#[cfg(feature = "perf-probe")]
use std::sync::atomic::{AtomicU64, Ordering};

use windows::Win32::Graphics::{
    Direct3D12::*,
    Dxgi::Common::{DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC},
};

use super::{
    compositor::upload::{create_upload, map_upload},
    device::{SharedGpu, init_error_from},
    pipeline::Pipeline,
};
use crate::{
    error::EngineError,
    render::{
        frame::{FrameSlot, MAX_FRAMES_IN_FLIGHT},
        motion_gpu::{
            GpuMotionPlan, GpuMotionReport, MOTION_REPORT_ENTRY_BYTES, MOTION_REPORT_HEADER_BYTES,
            MotionFrameData,
        },
        retire::GpuResourceHandle,
    },
};

const PALETTE_BYTES: u64 = 16;

const ALPHA_BYTES: u64 = 16;

const MOTION_REPORT_CAPACITY_MIN: usize = 64;

#[cfg(feature = "perf-probe")]
static PIPELINE_DISPATCHES: AtomicU64 = AtomicU64::new(0);

#[cfg(feature = "perf-probe")]
static PIPELINE_READBACKS: AtomicU64 = AtomicU64::new(0);

#[cfg(feature = "perf-probe")]
pub(crate) fn pipeline_counters() -> (u64, u64) {
    (
        PIPELINE_DISPATCHES.load(Ordering::Acquire),
        PIPELINE_READBACKS.load(Ordering::Acquire),
    )
}

#[cfg(feature = "perf-probe")]
fn note_pipeline_dispatch() {
    PIPELINE_DISPATCHES.fetch_add(1, Ordering::AcqRel);
}

#[cfg(feature = "perf-probe")]
fn note_pipeline_readback() {
    PIPELINE_READBACKS.fetch_add(1, Ordering::AcqRel);
}

const SRV_STATES: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATES(
    D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE.0 | D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE.0,
);

pub(crate) struct MotionInputs<'a> {
    pub data: &'a MotionFrameData,
    pub base_palette: &'a ID3D12Resource,
    pub base_palette_count: u32,
    pub base_alpha: &'a ID3D12Resource,
    pub base_alpha_count: u32,
    pub layer_slots: u32,
    pub layers: &'a [crate::render::layer::LayerOp],
    pub scale: f32,
    pub base_epoch: Option<u32>,
}

pub(crate) struct MotionBinding {
    pub palette: ID3D12Resource,
    pub alpha_va: u64,
    pub layer_alpha_va: u64,
    pub layer_transform_va: u64,
}

pub(crate) struct MotionPipeline {
    slots: Vec<MotionSlot>,
    cached_plan: Option<(u64, u64, Arc<GpuMotionPlan>)>,
    #[cfg(test)]
    dispatches: u64,
    #[cfg(test)]
    readbacks: u64,
}

struct MotionSlot {
    plan_upload: Option<ID3D12Resource>,
    plan_capacity: usize,
    plan_ptr: *mut u8,
    plan_generation: u64,
    palette: Option<DefaultBuffer>,
    palette_capacity: usize,
    alpha: Option<DefaultBuffer>,
    alpha_capacity: usize,
    layer_alpha: Option<DefaultBuffer>,
    layer_alpha_capacity: usize,
    layer_transform: Option<DefaultBuffer>,
    layer_transform_capacity: usize,
    report: Option<DefaultBuffer>,
    report_capacity: usize,
    readback: Option<ID3D12Resource>,
    readback_capacity: usize,
    base_epoch: Option<u32>,
    pending_report: bool,
}

struct DefaultBuffer {
    resource: ID3D12Resource,
    handle: GpuResourceHandle,
    state: D3D12_RESOURCE_STATES,
}

unsafe impl Send for MotionPipeline {}

impl MotionSlot {
    const fn new() -> Self {
        Self {
            plan_upload: None,
            plan_capacity: 0,
            plan_ptr: std::ptr::null_mut(),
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
            pending_report: false,
        }
    }
}

impl MotionPipeline {
    pub(crate) fn new() -> Self {
        Self {
            slots: (0..MAX_FRAMES_IN_FLIGHT)
                .map(|_| MotionSlot::new())
                .collect(),
            cached_plan: None,
            #[cfg(test)]
            dispatches: 0,
            #[cfg(test)]
            readbacks: 0,
        }
    }

    pub(crate) fn release(&mut self, shared: &SharedGpu) {
        for slot in &mut self.slots {
            if let Some(upload) = slot.plan_upload.take() {
                release_resource(shared, &upload);
            }
            release_default(shared, slot.palette.take());
            release_default(shared, slot.alpha.take());
            release_default(shared, slot.layer_alpha.take());
            release_default(shared, slot.layer_transform.take());
            release_default(shared, slot.report.take());
            if let Some(readback) = slot.readback.take() {
                release_resource(shared, &readback);
            }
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
        shared: &SharedGpu,
        pipeline: &Pipeline,
        list: &ID3D12GraphicsCommandList,
        slot: FrameSlot,
        inputs: MotionInputs<'_>,
        retired: &mut Vec<GpuResourceHandle>,
    ) -> Result<MotionBinding, EngineError> {
        let layer_slots = crate::render::layer::layer_transform_slots(inputs.layers, inputs.scale);
        let Some(plan) = self.plan_for(inputs.data, &layer_slots) else {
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
        if target.plan_capacity < offsets.bytes {
            let capacity = offsets.bytes.next_power_of_two().max(1024);
            let resource = create_upload(shared.raw(), capacity as u64)?;
            target.plan_ptr = map_upload(&resource)?;
            if let Some(old) = target.plan_upload.take() {
                let handle = shared.allocate(old);
                retired.push(handle);
            }
            target.plan_upload = Some(resource);
            target.plan_capacity = capacity;
            target.plan_generation = 0;
        }
        let generation_changed = target.plan_generation != plan.generation();
        if generation_changed {
            let destination =
                unsafe { std::slice::from_raw_parts_mut(target.plan_ptr, target.plan_capacity) };
            plan.upload(destination);
            target.plan_generation = plan.generation();
        }
        let palette_capacity =
            palette_slots(inputs.base_palette_count) as usize * PALETTE_BYTES as usize;
        ensure_default(
            shared,
            &mut target.palette,
            &mut target.palette_capacity,
            palette_capacity,
            retired,
        )?;
        let alpha_capacity = palette_slots(inputs.base_alpha_count) as usize * ALPHA_BYTES as usize;
        ensure_default(
            shared,
            &mut target.alpha,
            &mut target.alpha_capacity,
            alpha_capacity,
            retired,
        )?;
        let layer_capacity = palette_slots(inputs.layer_slots) as usize * ALPHA_BYTES as usize;
        ensure_default(
            shared,
            &mut target.layer_alpha,
            &mut target.layer_alpha_capacity,
            layer_capacity,
            retired,
        )?;
        let transform_capacity =
            palette_slots(inputs.base_palette_count) as usize * PALETTE_BYTES as usize;
        ensure_default(
            shared,
            &mut target.layer_transform,
            &mut target.layer_transform_capacity,
            transform_capacity,
            retired,
        )?;
        if target.report_capacity < report_bytes || target.report.is_none() {
            let capacity = report_bytes
                .next_power_of_two()
                .max(MOTION_REPORT_CAPACITY_MIN);
            ensure_default(
                shared,
                &mut target.report,
                &mut target.report_capacity,
                capacity,
                retired,
            )?;
        }
        if target.readback_capacity < report_bytes {
            let capacity = report_bytes
                .next_power_of_two()
                .max(MOTION_REPORT_CAPACITY_MIN);
            if let Some(old) = target.readback.take() {
                let handle = shared.allocate(old);
                retired.push(handle);
            }
            target.readback = Some(create_readback(shared, capacity as u64)?);
            target.readback_capacity = capacity;
        }
        let copy_base = target.base_epoch != inputs.base_epoch || generation_changed;
        let Some(palette) = target.palette.as_mut() else {
            return Err(missing_motion_resource());
        };
        let Some(alpha) = target.alpha.as_mut() else {
            return Err(missing_motion_resource());
        };
        if copy_base {
            transition(
                list,
                &palette.resource,
                palette.state,
                D3D12_RESOURCE_STATE_COPY_DEST,
            );
            palette.state = D3D12_RESOURCE_STATE_COPY_DEST;
            transition(
                list,
                &alpha.resource,
                alpha.state,
                D3D12_RESOURCE_STATE_COPY_DEST,
            );
            alpha.state = D3D12_RESOURCE_STATE_COPY_DEST;
            unsafe {
                list.CopyBufferRegion(
                    &palette.resource,
                    0,
                    inputs.base_palette,
                    0,
                    u64::from(inputs.base_palette_count) * PALETTE_BYTES,
                );
                list.CopyBufferRegion(
                    &alpha.resource,
                    0,
                    inputs.base_alpha,
                    0,
                    u64::from(inputs.base_alpha_count) * ALPHA_BYTES,
                );
            }
            target.base_epoch = inputs.base_epoch;
        }
        transition(
            list,
            &palette.resource,
            palette.state,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
        );
        palette.state = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
        transition(
            list,
            &alpha.resource,
            alpha.state,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
        );
        alpha.state = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
        let Some(layer_alpha) = target.layer_alpha.as_mut() else {
            return Err(missing_motion_resource());
        };
        transition(
            list,
            &layer_alpha.resource,
            layer_alpha.state,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
        );
        layer_alpha.state = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
        let Some(layer_transform) = target.layer_transform.as_mut() else {
            return Err(missing_motion_resource());
        };
        transition(
            list,
            &layer_transform.resource,
            layer_transform.state,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
        );
        layer_transform.state = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
        let Some(report) = target.report.as_mut() else {
            return Err(missing_motion_resource());
        };
        transition(
            list,
            &report.resource,
            report.state,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
        );
        report.state = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
        let Some(plan_resource) = target.plan_upload.as_ref() else {
            return Err(missing_motion_resource());
        };
        let Some(readback) = target.readback.as_ref() else {
            return Err(missing_motion_resource());
        };
        let plan_va = unsafe { plan_resource.GetGPUVirtualAddress() };
        let now_ns = nanoseconds(
            inputs
                .data
                .now
                .saturating_duration_since(inputs.data.time_base),
        );
        let generation = plan.generation();
        let constants: [u32; 16] = [
            now_ns as u32,
            (now_ns >> 32) as u32,
            generation as u32,
            (generation >> 32) as u32,
            plan.track_count(),
            plan.transform_slot_count(),
            plan.alpha_pair_count(),
            inputs.data.seq as u32,
            (inputs.data.seq >> 32) as u32,
            inputs.layer_slots.max(1),
            0,
            0,
            0,
            0,
            0,
            0,
        ];
        let report_va = unsafe { report.resource.GetGPUVirtualAddress() };
        unsafe {
            list.SetComputeRootSignature(pipeline.motion_root_signature());
            list.SetPipelineState(pipeline.motion_compute());
            list.SetComputeRoot32BitConstants(0, 16, constants.as_ptr().cast(), 0);
            list.SetComputeRootShaderResourceView(1, plan_va);
            list.SetComputeRootShaderResourceView(2, inputs.base_palette.GetGPUVirtualAddress());
            list.SetComputeRootShaderResourceView(3, inputs.base_alpha.GetGPUVirtualAddress());
            list.SetComputeRootShaderResourceView(4, plan_va + offsets.alpha_pairs as u64);
            list.SetComputeRootShaderResourceView(5, plan_va + offsets.transform_slots as u64);
            list.SetComputeRootUnorderedAccessView(6, palette.resource.GetGPUVirtualAddress());
            list.SetComputeRootUnorderedAccessView(7, alpha.resource.GetGPUVirtualAddress());
            list.SetComputeRootUnorderedAccessView(
                8,
                report_va + MOTION_REPORT_HEADER_BYTES as u64,
            );
            list.SetComputeRootUnorderedAccessView(9, report_va);
            list.SetComputeRootUnorderedAccessView(10, layer_alpha.resource.GetGPUVirtualAddress());
            list.SetComputeRootUnorderedAccessView(
                11,
                layer_transform.resource.GetGPUVirtualAddress(),
            );
            list.Dispatch(1, 1, 1);
            uav_barrier(list);
            transition(
                list,
                &report.resource,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
            );
            report.state = D3D12_RESOURCE_STATE_COPY_SOURCE;
            list.CopyBufferRegion(readback, 0, &report.resource, 0, report_bytes as u64);
            transition(
                list,
                &palette.resource,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                SRV_STATES,
            );
            palette.state = SRV_STATES;
            transition(
                list,
                &alpha.resource,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                SRV_STATES,
            );
            alpha.state = SRV_STATES;
            transition(
                list,
                &layer_alpha.resource,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                SRV_STATES,
            );
            layer_alpha.state = SRV_STATES;
            transition(
                list,
                &layer_transform.resource,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                SRV_STATES,
            );
            layer_transform.state = SRV_STATES;
            target.pending_report = true;
            #[cfg(test)]
            {
                self.dispatches = self.dispatches.saturating_add(1);
            }
            #[cfg(feature = "perf-probe")]
            note_pipeline_dispatch();
            Ok(MotionBinding {
                palette: palette.resource.clone(),
                alpha_va: alpha.resource.GetGPUVirtualAddress(),
                layer_alpha_va: layer_alpha.resource.GetGPUVirtualAddress(),
                layer_transform_va: layer_transform.resource.GetGPUVirtualAddress(),
            })
        }
    }

    pub(crate) fn read_report(&mut self, slot: usize) -> Option<GpuMotionReport> {
        let target = self.slots.get_mut(slot)?;
        if !std::mem::take(&mut target.pending_report) {
            return None;
        }
        let readback = target.readback.as_ref()?;
        let mut pointer: *mut core::ffi::c_void = std::ptr::null_mut();
        if unsafe { readback.Map(0, None, Some(&mut pointer)) }.is_err() {
            return None;
        }
        let bytes =
            unsafe { std::slice::from_raw_parts(pointer.cast::<u8>(), target.readback_capacity) };
        let report = GpuMotionReport::decode(bytes);
        unsafe { readback.Unmap(0, None) };
        if report.is_some() {
            #[cfg(test)]
            {
                self.readbacks = self.readbacks.saturating_add(1);
            }
            #[cfg(feature = "perf-probe")]
            note_pipeline_readback();
        }
        report
    }
}

fn palette_slots(count: u32) -> u32 {
    count.max(1).next_power_of_two()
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

fn missing_motion_resource() -> EngineError {
    EngineError::AppInit {
        detail: smol_str::SmolStr::new_static("d3d12 motion resources missing"),
    }
}

fn nanoseconds(duration: std::time::Duration) -> u64 {
    u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX)
}

fn release_resource(shared: &SharedGpu, resource: &ID3D12Resource) {
    let handle = shared.allocate(resource.clone());
    let _ = shared.release(handle);
}

fn release_default(shared: &SharedGpu, buffer: Option<DefaultBuffer>) {
    if let Some(buffer) = buffer {
        let _ = shared.release(buffer.handle);
    }
}

fn ensure_default(
    shared: &SharedGpu,
    target: &mut Option<DefaultBuffer>,
    capacity: &mut usize,
    bytes: usize,
    retired: &mut Vec<GpuResourceHandle>,
) -> Result<(), EngineError> {
    if target.is_some() && *capacity >= bytes {
        return Ok(());
    }
    let rounded = bytes.next_power_of_two().max(64);
    if let Some(old) = target.take() {
        retired.push(old.handle);
    }
    let resource = create_default(shared, rounded as u64)?;
    let handle = shared.allocate(resource.clone());
    *target = Some(DefaultBuffer {
        resource,
        handle,
        state: D3D12_RESOURCE_STATE_COMMON,
    });
    *capacity = rounded;
    Ok(())
}

fn create_default(shared: &SharedGpu, bytes: u64) -> Result<ID3D12Resource, EngineError> {
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: bytes.max(16),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_UNKNOWN,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..D3D12_RESOURCE_DESC::default()
    };
    let heap = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_DEFAULT,
        CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_UNKNOWN,
        MemoryPoolPreference: D3D12_MEMORY_POOL_UNKNOWN,
        CreationNodeMask: 1,
        VisibleNodeMask: 1,
    };
    let mut out: Option<ID3D12Resource> = None;
    unsafe {
        shared.raw().CreateCommittedResource(
            &heap,
            D3D12_HEAP_FLAG_NONE,
            &desc,
            D3D12_RESOURCE_STATE_COMMON,
            None,
            &mut out,
        )
    }
    .map_err(|error| init_error_from("CreateCommittedResource(motion)", error))?;
    out.ok_or_else(|| EngineError::AppInit {
        detail: smol_str::SmolStr::new_static("d3d12 motion buffer missing"),
    })
}

fn create_readback(shared: &SharedGpu, bytes: u64) -> Result<ID3D12Resource, EngineError> {
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: bytes.max(16),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_UNKNOWN,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..D3D12_RESOURCE_DESC::default()
    };
    let heap = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_READBACK,
        CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_UNKNOWN,
        MemoryPoolPreference: D3D12_MEMORY_POOL_UNKNOWN,
        CreationNodeMask: 1,
        VisibleNodeMask: 1,
    };
    let mut out: Option<ID3D12Resource> = None;
    unsafe {
        shared.raw().CreateCommittedResource(
            &heap,
            D3D12_HEAP_FLAG_NONE,
            &desc,
            D3D12_RESOURCE_STATE_COPY_DEST,
            None,
            &mut out,
        )
    }
    .map_err(|error| init_error_from("CreateCommittedResource(motion readback)", error))?;
    out.ok_or_else(|| EngineError::AppInit {
        detail: smol_str::SmolStr::new_static("d3d12 motion readback buffer missing"),
    })
}

fn transition(
    list: &ID3D12GraphicsCommandList,
    resource: &ID3D12Resource,
    before: D3D12_RESOURCE_STATES,
    after: D3D12_RESOURCE_STATES,
) {
    if before == after {
        return;
    }
    let mut barrier = D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: core::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                pResource: core::mem::ManuallyDrop::new(Some(resource.clone())),
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: before,
                StateAfter: after,
            }),
        },
    };
    unsafe { list.ResourceBarrier(core::slice::from_ref(&barrier)) };
    unsafe {
        let transition: &mut D3D12_RESOURCE_TRANSITION_BARRIER = &mut barrier.Anonymous.Transition;
        core::mem::ManuallyDrop::drop(&mut transition.pResource);
    }
}

fn uav_barrier(list: &ID3D12GraphicsCommandList) {
    let mut barrier = D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            UAV: core::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                pResource: core::mem::ManuallyDrop::new(None),
            }),
        },
    };
    unsafe { list.ResourceBarrier(core::slice::from_ref(&barrier)) };
    unsafe {
        let uav: &mut D3D12_RESOURCE_UAV_BARRIER = &mut barrier.Anonymous.UAV;
        core::mem::ManuallyDrop::drop(&mut uav.pResource);
    }
}

#[cfg(test)]
mod tests {
    use super::{ALPHA_BYTES, PALETTE_BYTES, palette_slots};
    use crate::render::motion_gpu::{MOTION_REPORT_ENTRY_BYTES, MOTION_REPORT_HEADER_BYTES};

    #[test]
    fn the_motion_buffer_strides_match_the_shader_layout() {
        assert_eq!(PALETTE_BYTES, 16);
        assert_eq!(ALPHA_BYTES, 16);
        assert_eq!(MOTION_REPORT_HEADER_BYTES, 256);
        assert_eq!(MOTION_REPORT_ENTRY_BYTES, 32);
    }

    #[test]
    fn palette_slots_always_cover_the_base_palette() {
        assert_eq!(palette_slots(0), 1);
        assert_eq!(palette_slots(3), 4);
        assert_eq!(palette_slots(64), 64);
        assert_eq!(palette_slots(65), 128);
    }
}
