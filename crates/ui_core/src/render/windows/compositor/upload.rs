use windows::Win32::Graphics::{
    Direct3D12::{
        D3D12_CPU_PAGE_PROPERTY_UNKNOWN, D3D12_HEAP_FLAG_NONE, D3D12_HEAP_PROPERTIES,
        D3D12_HEAP_TYPE_UPLOAD, D3D12_MEMORY_POOL_UNKNOWN, D3D12_RESOURCE_DESC,
        D3D12_RESOURCE_DIMENSION_BUFFER, D3D12_RESOURCE_STATE_GENERIC_READ,
        D3D12_TEXTURE_LAYOUT_ROW_MAJOR, ID3D12Device, ID3D12Resource,
    },
    Dxgi::Common::{DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC},
};

use super::{GpuRenderer, UploadArena, UploadSlot, on_gpu_thread};
use crate::{
    error::EngineError,
    paint::{
        atlas::AtlasKind,
        instance::{GLYPH_QUAD_BYTES, GLYPH_RUN_BYTES},
    },
    render::{
        frame::{FramePayload, MAX_FRAMES_IN_FLIGHT},
        retire::GpuResourceHandle,
        stats::InstanceUpload,
        windows::{
            device::{SharedGpu, init_error_from},
            queue::CommandStream,
        },
    },
};

pub(super) fn queue_atlas_upload(
    renderer: &mut GpuRenderer,
    kind: AtlasKind,
    layer: u16,
    spec: crate::render::AtlasArraySpec,
    pixels: Vec<u8>,
    rects: crate::render::atlas::DirtyRects,
) {
    debug_assert!(
        renderer.swapchain.is_none() || on_gpu_thread(),
        "window atlas uploads may only be queued on the kytrix-d3d12 thread"
    );
    let queued_page = renderer.shared.atlas_page(kind);
    renderer
        .atlas_uploads
        .queue_upload(kind, layer, spec, queued_page, pixels, rects);
}

pub(super) fn create_arena(shared: &SharedGpu) -> Result<UploadArena, EngineError> {
    let mut slots = Vec::with_capacity(MAX_FRAMES_IN_FLIGHT);
    for _ in 0..MAX_FRAMES_IN_FLIGHT {
        let instances = create_upload(shared.raw(), 256 * 128)?;
        let instance_handle = shared.allocate(instances.clone());
        let instance_ptr = map_upload(&instances)?;
        let clips = create_upload(shared.raw(), 8 * 48)?;
        let clip_handle = shared.allocate(clips.clone());
        let clip_ptr = map_upload(&clips)?;
        let runs = create_upload(shared.raw(), 16 * GLYPH_RUN_BYTES as u64)?;
        let run_handle = shared.allocate(runs.clone());
        let run_ptr = map_upload(&runs)?;
        let quads = create_upload(shared.raw(), 64 * GLYPH_QUAD_BYTES as u64)?;
        let quad_handle = shared.allocate(quads.clone());
        let quad_ptr = map_upload(&quads)?;
        let palette = create_upload(shared.raw(), 64 * PALETTE_BYTES as u64)?;
        let palette_handle = shared.allocate(palette.clone());
        let palette_ptr = map_upload(&palette)?;
        let alpha = create_upload(shared.raw(), 64 * ALPHA_BYTES as u64)?;
        let alpha_handle = shared.allocate(alpha.clone());
        let alpha_ptr = map_upload(&alpha)?;
        unsafe {
            for index in 0..64 * 4 {
                (alpha_ptr.cast::<f32>()).add(index).write(1.0);
            }
        }
        slots.push(UploadSlot {
            instances,
            instance_handle,
            instance_capacity: 256,
            instance_ptr,
            clips,
            clip_handle,
            clip_capacity: 8,
            clip_ptr,
            runs,
            run_handle,
            run_capacity: 16,
            run_ptr,
            quads,
            quad_handle,
            quad_capacity: 64,
            quad_ptr,
            palette,
            palette_handle,
            palette_capacity: 64,
            palette_ptr,
            palette_epoch: u32::MAX,
            alpha,
            alpha_handle,
            alpha_capacity: 64,
            alpha_ptr,
            alpha_epoch: ALPHA_EPOCH_NONE,
            instance_epoch: u32::MAX,
            #[cfg(test)]
            instance_uploads: 0,
        });
    }
    Ok(UploadArena { slots })
}

pub(crate) struct GeometryUploadArena {
    slots: Vec<GeometryUploadSlot>,
}

pub(crate) struct GeometryUploadSlot {
    resource: ID3D12Resource,
    handle: GpuResourceHandle,
    capacity: u32,
    used: u32,
    pointer: *mut u8,
}

const GEOMETRY_STAGING_INITIAL: u32 = 64 * 1024;

const PALETTE_BYTES: usize = 16;

const ALPHA_BYTES: usize = 16;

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

const ALPHA_EPOCH_NONE: u64 = 0;

const ALPHA_EPOCH_IDENTITY: u64 = 1;

const ALPHA_EPOCH_PALETTE_BASE: u64 = 2;

fn alpha_token(epoch: u32) -> u64 {
    ALPHA_EPOCH_PALETTE_BASE + u64::from(epoch)
}

impl GeometryUploadArena {
    pub(crate) fn new(shared: &SharedGpu) -> Result<Self, EngineError> {
        let mut slots = Vec::with_capacity(MAX_FRAMES_IN_FLIGHT);
        for _ in 0..MAX_FRAMES_IN_FLIGHT {
            let resource = create_upload(shared.raw(), u64::from(GEOMETRY_STAGING_INITIAL))?;
            let handle = shared.allocate(resource.clone());
            let pointer = map_upload(&resource)?;
            slots.push(GeometryUploadSlot {
                resource,
                handle,
                capacity: GEOMETRY_STAGING_INITIAL,
                used: 0,
                pointer,
            });
        }
        Ok(Self { slots })
    }

    pub(crate) fn release(&self, shared: &SharedGpu) {
        for slot in &self.slots {
            let _ = shared.release(slot.handle);
        }
    }

    pub(crate) fn begin(&mut self, slot: usize) {
        if let Some(target) = self.slots.get_mut(slot) {
            target.used = 0;
        }
    }

    pub(crate) fn stage(
        &mut self,
        shared: &SharedGpu,
        slot: usize,
        bytes: &[u8],
        retired: &mut Vec<GpuResourceHandle>,
    ) -> Result<(&ID3D12Resource, u32), EngineError> {
        let target = self
            .slots
            .get_mut(slot)
            .ok_or_else(|| EngineError::AppInit {
                detail: smol_str::SmolStr::new_static("geometry staging slot out of range"),
            })?;
        let aligned = (bytes.len() as u32).next_multiple_of(512);
        let needed = target
            .used
            .checked_add(aligned)
            .ok_or_else(|| EngineError::AppInit {
                detail: smol_str::SmolStr::new_static("geometry staging size overflow"),
            })?;
        if needed > target.capacity {
            let capacity = needed.max(GEOMETRY_STAGING_INITIAL).next_power_of_two();
            let resource = create_upload(shared.raw(), u64::from(capacity))?;
            let handle = shared.allocate(resource.clone());
            let pointer = map_upload(&resource)?;
            let old = target.handle;
            target.resource = resource;
            target.handle = handle;
            target.pointer = pointer;
            target.capacity = capacity;
            retired.push(old);
        }
        let offset = target.used;
        unsafe {
            std::ptr::copy_nonoverlapping(
                bytes.as_ptr(),
                target.pointer.add(offset as usize),
                bytes.len(),
            );
        }
        target.used += aligned;
        Ok((&target.resource, offset))
    }
}

pub(super) fn write_uploads(
    arena: &mut UploadArena,
    shared: &SharedGpu,
    stream: &mut CommandStream,
    sequence: u64,
    slot: usize,
    payload: &FramePayload,
) -> Result<InstanceUpload, EngineError> {
    let instance_count = payload.instance_count();
    let clip_count = payload
        .clips()
        .len()
        .min(crate::render::frame::MAX_CLIP_ENTRIES) as u32;
    let run_count = payload.run_count();
    let quad_count = payload.quad_count();
    let mut capacity_grew = false;
    let needs_instances = instance_count > arena.slots[slot].instance_capacity;
    if needs_instances {
        let capacity = instance_count.next_power_of_two().max(256);
        let resource = create_upload(shared.raw(), u64::from(capacity) * 128)?;
        let handle = shared.allocate(resource.clone());
        let pointer = map_upload(&resource)?;
        let old = arena.slots[slot].instance_handle;
        arena.slots[slot].instances = resource;
        arena.slots[slot].instance_handle = handle;
        arena.slots[slot].instance_capacity = capacity;
        arena.slots[slot].instance_ptr = pointer;
        stream.retire(sequence, old);
        capacity_grew = true;
    }
    let needs_clips = clip_count > arena.slots[slot].clip_capacity;
    if needs_clips {
        let capacity = clip_count.next_power_of_two().max(8);
        let resource = create_upload(shared.raw(), u64::from(capacity) * 48)?;
        let handle = shared.allocate(resource.clone());
        let pointer = map_upload(&resource)?;
        let old = arena.slots[slot].clip_handle;
        arena.slots[slot].clips = resource;
        arena.slots[slot].clip_handle = handle;
        arena.slots[slot].clip_capacity = capacity;
        arena.slots[slot].clip_ptr = pointer;
        stream.retire(sequence, old);
        capacity_grew = true;
    }
    if run_count > arena.slots[slot].run_capacity {
        let capacity = run_count.next_power_of_two().max(16);
        let resource = create_upload(shared.raw(), u64::from(capacity) * GLYPH_RUN_BYTES as u64)?;
        let handle = shared.allocate(resource.clone());
        let pointer = map_upload(&resource)?;
        let old = arena.slots[slot].run_handle;
        arena.slots[slot].runs = resource;
        arena.slots[slot].run_handle = handle;
        arena.slots[slot].run_capacity = capacity;
        arena.slots[slot].run_ptr = pointer;
        stream.retire(sequence, old);
        capacity_grew = true;
    }
    if quad_count > arena.slots[slot].quad_capacity {
        let capacity = quad_count.next_power_of_two().max(64);
        let resource = create_upload(shared.raw(), u64::from(capacity) * GLYPH_QUAD_BYTES as u64)?;
        let handle = shared.allocate(resource.clone());
        let pointer = map_upload(&resource)?;
        let old = arena.slots[slot].quad_handle;
        arena.slots[slot].quads = resource;
        arena.slots[slot].quad_handle = handle;
        arena.slots[slot].quad_capacity = capacity;
        arena.slots[slot].quad_ptr = pointer;
        stream.retire(sequence, old);
        capacity_grew = true;
    }

    let palette = payload.palette();
    let palette_count = palette.map_or(8, |palette| palette.device_transforms().len() as u32);
    if palette_count > arena.slots[slot].palette_capacity {
        let capacity = palette_count.next_power_of_two().max(64);
        let resource = create_upload(shared.raw(), u64::from(capacity) * PALETTE_BYTES as u64)?;
        let handle = shared.allocate(resource.clone());
        let pointer = map_upload(&resource)?;
        let old = arena.slots[slot].palette_handle;
        arena.slots[slot].palette = resource;
        arena.slots[slot].palette_handle = handle;
        arena.slots[slot].palette_capacity = capacity;
        arena.slots[slot].palette_ptr = pointer;
        arena.slots[slot].palette_epoch = u32::MAX;
        stream.retire(sequence, old);
    }
    if let Some(palette) = palette
        && arena.slots[slot].palette_epoch != palette.epoch()
    {
        unsafe {
            std::ptr::copy_nonoverlapping(
                palette.device_transforms().as_ptr().cast::<u8>(),
                arena.slots[slot].palette_ptr,
                palette.device_transforms().len() * PALETTE_BYTES,
            );
        }
        arena.slots[slot].palette_epoch = palette.epoch();
    } else if palette.is_none() {
        unsafe {
            std::ptr::copy_nonoverlapping(
                PALETTE_IDENTITY.as_ptr().cast::<u8>(),
                arena.slots[slot].palette_ptr,
                PALETTE_IDENTITY.len() * PALETTE_BYTES,
            );
        }
    }

    let alpha_count = palette.map_or(0, |palette| palette.alpha_table_len());
    let alpha_capacity_needed = alpha_count.max(1);
    if alpha_capacity_needed > arena.slots[slot].alpha_capacity {
        let capacity = alpha_capacity_needed.next_power_of_two().max(64);
        let resource = create_upload(shared.raw(), u64::from(capacity) * ALPHA_BYTES as u64)?;
        let handle = shared.allocate(resource.clone());
        let pointer = map_upload(&resource)?;
        let old = arena.slots[slot].alpha_handle;
        arena.slots[slot].alpha = resource;
        arena.slots[slot].alpha_handle = handle;
        arena.slots[slot].alpha_capacity = capacity;
        arena.slots[slot].alpha_ptr = pointer;
        arena.slots[slot].alpha_epoch = ALPHA_EPOCH_NONE;
        stream.retire(sequence, old);
    }
    match palette {
        Some(palette) => {
            let token = alpha_token(palette.epoch());
            if arena.slots[slot].alpha_epoch != token {
                for index in 0..alpha_count {
                    let entry = palette.alpha_table_entry(index);
                    unsafe {
                        std::ptr::copy_nonoverlapping(
                            entry.as_ptr().cast::<u8>(),
                            arena.slots[slot]
                                .alpha_ptr
                                .add(index as usize * ALPHA_BYTES),
                            ALPHA_BYTES,
                        );
                    }
                }
                arena.slots[slot].alpha_epoch = token;
            }
        }
        None => {
            if arena.slots[slot].alpha_epoch != ALPHA_EPOCH_IDENTITY {
                let identity = [1.0f32; 4];
                for index in 0..arena.slots[slot].alpha_capacity {
                    unsafe {
                        std::ptr::copy_nonoverlapping(
                            identity.as_ptr().cast::<u8>(),
                            arena.slots[slot]
                                .alpha_ptr
                                .add(index as usize * ALPHA_BYTES),
                            ALPHA_BYTES,
                        );
                    }
                }
                arena.slots[slot].alpha_epoch = ALPHA_EPOCH_IDENTITY;
            }
        }
    }

    let upload_instances = crate::render::frame::should_upload_instances(
        payload.content_epoch(),
        arena.slots[slot].instance_epoch,
        capacity_grew,
    );
    #[cfg(feature = "perf-probe")]
    let mut uploaded = crate::render::stats::glyph_upload_bytes(0, 0, 0);
    if upload_instances {
        let instances = payload.instance_bytes();
        let runs = payload.run_bytes();
        let quads = payload.quad_bytes();
        let clips = payload.clip_bytes_bounded(crate::render::frame::MAX_CLIP_ENTRIES);
        #[cfg(feature = "perf-probe")]
        {
            uploaded =
                crate::render::stats::glyph_upload_bytes(instances.len(), runs.len(), quads.len());
        }
        unsafe {
            std::ptr::copy_nonoverlapping(
                instances.as_ptr(),
                arena.slots[slot].instance_ptr,
                instances.len(),
            );
            if !runs.is_empty() {
                std::ptr::copy_nonoverlapping(runs.as_ptr(), arena.slots[slot].run_ptr, runs.len());
            }
            if !quads.is_empty() {
                std::ptr::copy_nonoverlapping(
                    quads.as_ptr(),
                    arena.slots[slot].quad_ptr,
                    quads.len(),
                );
            }
            if !clips.is_empty() {
                std::ptr::copy_nonoverlapping(
                    clips.as_ptr(),
                    arena.slots[slot].clip_ptr,
                    clips.len(),
                );
            }
        }
        #[cfg(test)]
        {
            arena.slots[slot].instance_uploads += 1;
        }
        arena.slots[slot].instance_epoch = payload.content_epoch();
    }
    let mut upload = InstanceUpload::new(instance_count, run_count, quad_count, clip_count);
    upload.palette = palette_count;
    #[cfg(feature = "perf-probe")]
    let upload = upload.with_uploaded_bytes(uploaded);
    Ok(upload)
}

pub(crate) fn map_upload(resource: &ID3D12Resource) -> Result<*mut u8, EngineError> {
    let mut pointer: *mut core::ffi::c_void = std::ptr::null_mut();
    unsafe { resource.Map(0, None, Some(&mut pointer)) }
        .map_err(|error| init_error_from("Map(upload)", error))?;
    Ok(pointer.cast::<u8>())
}

pub(crate) fn create_upload(
    device: &ID3D12Device,
    bytes: u64,
) -> Result<ID3D12Resource, EngineError> {
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: bytes.max(4),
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
        Type: D3D12_HEAP_TYPE_UPLOAD,
        CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_UNKNOWN,
        MemoryPoolPreference: D3D12_MEMORY_POOL_UNKNOWN,
        CreationNodeMask: 1,
        VisibleNodeMask: 1,
    };
    let mut out: Option<ID3D12Resource> = None;
    unsafe {
        device.CreateCommittedResource(
            &heap,
            D3D12_HEAP_FLAG_NONE,
            &desc,
            D3D12_RESOURCE_STATE_GENERIC_READ,
            None,
            &mut out,
        )
    }
    .map_err(|error| init_error_from("CreateCommittedResource(upload)", error))?;
    out.ok_or_else(|| EngineError::AppInit {
        detail: smol_str::SmolStr::new_static("d3d12 upload buffer missing"),
    })
}
