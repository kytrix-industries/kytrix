use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_metal::{
    MTLBlitCommandEncoder, MTLBuffer, MTLCommandBuffer, MTLCommandEncoder, MTLDevice,
    MTLResourceOptions,
};

use crate::{
    error::EngineError,
    paint::{
        geometry::{GeometryId, GeometryPipeline, IndexType, Topology},
        instance::GeometryDrawGpu,
    },
    render::{
        geometry_upload::staging_layout,
        macos::device::{Device, GpuObject, init_error},
        retire::GpuResourceHandle,
    },
};

pub(crate) struct GeometryEntry {
    vertex_offset: u32,
    index_offset: u32,
    index_count: u32,
    topology: Topology,
    pipeline: GeometryPipeline,
    index_type: IndexType,
    generation: u32,
}

impl GeometryEntry {
    pub(crate) fn index_count(&self) -> u32 {
        self.index_count
    }
    pub(crate) fn topology(&self) -> Topology {
        self.topology
    }
    pub(crate) fn pipeline(&self) -> GeometryPipeline {
        self.pipeline
    }
    pub(crate) fn index_type(&self) -> IndexType {
        self.index_type
    }
    pub(crate) fn vertex_offset(&self) -> usize {
        self.vertex_offset as usize
    }
    pub(crate) fn index_offset(&self) -> usize {
        self.index_offset as usize
    }
}

struct GeometryArenaBuffer {
    buffer: Retained<ProtocolObject<dyn MTLBuffer>>,
    handle: GpuResourceHandle,
    capacity: u32,
}

pub(crate) struct GeometryRegistry {
    entries: Vec<Option<GeometryEntry>>,
    planner: crate::render::geometry_upload::GeometryArenaPlanner,
    vertex: Option<GeometryArenaBuffer>,
    index: Option<GeometryArenaBuffer>,
}

impl GeometryRegistry {
    pub(crate) fn new() -> Self {
        Self {
            entries: Vec::new(),
            planner: crate::render::geometry_upload::GeometryArenaPlanner::new(),
            vertex: None,
            index: None,
        }
    }
    pub(crate) fn begin_frame(&mut self) {}
    pub(crate) fn get(&self, id: GeometryId) -> Option<&GeometryEntry> {
        self.entries
            .get(id.index() as usize)
            .and_then(Option::as_ref)
            .filter(|entry| entry.generation == id.generation())
    }
    pub(crate) fn touch(&mut self, _id: GeometryId) {}
    pub(crate) fn vertex_buffer(&self) -> &ProtocolObject<dyn MTLBuffer> {
        &self.vertex.as_ref().expect("geometry vertex arena").buffer
    }
    pub(crate) fn index_buffer(&self) -> &ProtocolObject<dyn MTLBuffer> {
        &self.index.as_ref().expect("geometry index arena").buffer
    }
    pub(crate) fn prepare(
        &mut self,
        device: &mut Device,
        command: &ProtocolObject<dyn MTLCommandBuffer>,
        geometry_table: &[GeometryDrawGpu],
        retired: &mut Vec<GpuResourceHandle>,
    ) -> Result<usize, EngineError> {
        let result = self.prepare_inner(device, command, geometry_table, retired);
        if result.is_err() {
            self.planner.reset();
            for buffer in [self.vertex.take(), self.index.take()]
                .into_iter()
                .flatten()
            {
                retired.push(buffer.handle);
            }
        }
        result
    }

    fn prepare_inner(
        &mut self,
        device: &mut Device,
        command: &ProtocolObject<dyn MTLCommandBuffer>,
        geometry_table: &[GeometryDrawGpu],
        retired: &mut Vec<GpuResourceHandle>,
    ) -> Result<usize, EngineError> {
        let plan = self.planner.plan(geometry_table);
        if plan.vertex_capacity == 0 && plan.index_capacity == 0 {
            return Ok(0);
        }
        let blit = command
            .blitCommandEncoder()
            .ok_or_else(|| init_error("blitCommandEncoder(geometry)", "returned nil"))?;
        if plan.vertex_capacity > self.vertex.as_ref().map_or(0, |buffer| buffer.capacity) {
            if let Err(error) = grow_buffer(
                device,
                &blit,
                &mut self.vertex,
                plan.vertex_capacity,
                retired,
            ) {
                blit.endEncoding();
                return Err(error);
            }
        }
        if plan.index_capacity > self.index.as_ref().map_or(0, |buffer| buffer.capacity) {
            if let Err(error) =
                grow_buffer(device, &blit, &mut self.index, plan.index_capacity, retired)
            {
                blit.endEncoding();
                return Err(error);
            }
        }
        let mut uploaded = 0usize;
        if !plan.vertex_uploads.is_empty() || !plan.index_uploads.is_empty() {
            let layout = staging_layout(
                plan.vertex_uploads
                    .iter()
                    .chain(plan.index_uploads.iter())
                    .map(|page| page.bytes.len()),
            );
            let Some(staging) = device.raw().newBufferWithLength_options(
                layout.total_bytes.max(4),
                MTLResourceOptions::StorageModeShared,
            ) else {
                blit.endEncoding();
                return Err(init_error(
                    "newBufferWithLength_options(geometry staging)",
                    "nil",
                ));
            };
            let staging_handle = device.allocate(GpuObject::Buffer(staging.clone()));
            retired.push(staging_handle);
            let mut staged = 0usize;
            if let Some(vertex) = &self.vertex {
                for page in &plan.vertex_uploads {
                    if !layout.fits(staged, page.bytes.len()) {
                        blit.endEncoding();
                        return Err(EngineError::GeometryRegister {
                            detail: smol_str::SmolStr::new_static(
                                "geometry staging layout overflow",
                            ),
                        });
                    }
                    copy_page(
                        &blit,
                        &staging,
                        layout.offsets[staged],
                        &page.bytes,
                        &vertex.buffer,
                        page.offset as usize,
                    );
                    staged += 1;
                    uploaded += page.bytes.len();
                }
            }
            if let Some(index) = &self.index {
                for page in &plan.index_uploads {
                    if !layout.fits(staged, page.bytes.len()) {
                        blit.endEncoding();
                        return Err(EngineError::GeometryRegister {
                            detail: smol_str::SmolStr::new_static(
                                "geometry staging layout overflow",
                            ),
                        });
                    }
                    copy_page(
                        &blit,
                        &staging,
                        layout.offsets[staged],
                        &page.bytes,
                        &index.buffer,
                        page.offset as usize,
                    );
                    staged += 1;
                    uploaded += page.bytes.len();
                }
            }
        }
        blit.endEncoding();
        for placement in &plan.placements {
            if placement.vertex_stride == 0 || placement.vertex_len == 0 {
                return Err(EngineError::GeometryRegister {
                    detail: smol_str::SmolStr::new_static(
                        "geometry arena placement has an empty vertex range",
                    ),
                });
            }
            let slot_index = placement.id.index() as usize;
            if self.entries.len() <= slot_index {
                self.entries.resize_with(slot_index + 1, || None);
            }
            self.entries[slot_index] = Some(GeometryEntry {
                vertex_offset: placement.vertex_offset,
                index_offset: placement.index_offset,
                index_count: placement.index_count(),
                topology: placement.topology,
                pipeline: placement.pipeline,
                index_type: placement.index_type,
                generation: placement.generation,
            });
        }
        Ok(uploaded)
    }
}

fn grow_buffer(
    device: &mut Device,
    blit: &ProtocolObject<dyn MTLBlitCommandEncoder>,
    slot: &mut Option<GeometryArenaBuffer>,
    capacity: u32,
    retired: &mut Vec<GpuResourceHandle>,
) -> Result<(), EngineError> {
    let buffer = private_buffer(device, capacity)?;
    if let Some(old) = slot.take() {
        unsafe {
            blit.copyFromBuffer_sourceOffset_toBuffer_destinationOffset_size(
                &old.buffer,
                0,
                &buffer,
                0,
                old.capacity as usize,
            );
        }
        retired.push(old.handle);
    }
    let handle = device.allocate(GpuObject::Buffer(buffer.clone()));
    *slot = Some(GeometryArenaBuffer {
        buffer,
        handle,
        capacity,
    });
    Ok(())
}

fn private_buffer(
    device: &mut Device,
    capacity: u32,
) -> Result<Retained<ProtocolObject<dyn MTLBuffer>>, EngineError> {
    device
        .raw()
        .newBufferWithLength_options(
            (capacity.max(4)) as usize,
            MTLResourceOptions::StorageModePrivate,
        )
        .ok_or_else(|| {
            init_error(
                "newBufferWithLength_options(geometry private)",
                "returned nil",
            )
        })
}

fn copy_page(
    blit: &ProtocolObject<dyn MTLBlitCommandEncoder>,
    staging: &ProtocolObject<dyn MTLBuffer>,
    staging_offset: usize,
    bytes: &bytes::Bytes,
    target: &ProtocolObject<dyn MTLBuffer>,
    target_offset: usize,
) {
    unsafe {
        std::ptr::copy_nonoverlapping(
            bytes.as_ptr(),
            staging.contents().as_ptr().cast::<u8>().add(staging_offset),
            bytes.len(),
        );
    }
    unsafe {
        blit.copyFromBuffer_sourceOffset_toBuffer_destinationOffset_size(
            staging,
            staging_offset,
            target,
            target_offset,
            bytes.len(),
        );
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn staging_upload_runs_on_a_real_metal_device() {
        use objc2_metal::{MTLCommandBuffer, MTLCommandBufferStatus, MTLCommandQueue, MTLDevice};

        use crate::{
            math::{LogicalRect, Transform, px},
            paint::{
                geometry::{GeometryDesc, GeometryPipeline, IndexType, Topology},
                geometry_store::GeometryStore,
                instance::GeometryDrawGpu,
            },
        };

        let mut device = super::Device::new().expect("metal device");
        let queue = device.raw().newCommandQueue().expect("command queue");
        let mut store = GeometryStore::new();
        let mut vertices = Vec::with_capacity(36);
        for value in [0x11u8, 0x22, 0x33] {
            vertices.extend_from_slice(&[value; 12]);
        }
        let indices = [0u8, 0, 1, 0, 2, 0];
        let id = store
            .insert(GeometryDesc {
                vertex_bytes: bytes::Bytes::from(vertices),
                index_bytes: bytes::Bytes::from(indices.to_vec()),
                vertex_stride: 12,
                index_type: IndexType::U16,
                topology: Topology::TriangleList,
                bounds: LogicalRect::new(px(0.0), px(0.0), px(32.0), px(32.0)),
                pipeline: GeometryPipeline::Ui,
            })
            .expect("注册几何");
        store
            .update_vertices(id, 12..24, &[0xAB; 12])
            .expect("range 更新");
        let mut registry = super::GeometryRegistry::new();
        let mut retired = Vec::new();

        registry.begin_frame();
        let snapshot = store.snapshot_arc(id).expect("快照");
        let command = queue.commandBuffer().expect("command buffer 1");
        let uploaded = registry
            .prepare(
                &mut device,
                &command,
                &[GeometryDrawGpu {
                    id,
                    range: 0..3,
                    transform: Transform::IDENTITY,
                    color: [1.0; 4],
                    snapshot,
                }],
                &mut retired,
            )
            .expect("prepare full");
        command.commit();
        command.waitUntilCompleted();
        assert_eq!(command.status(), MTLCommandBufferStatus::Completed);
        assert!(command.error().is_none(), "Metal 命令缓冲不得失败");
        assert_eq!(uploaded, 36 + 6);

        registry.begin_frame();
        let snapshot = store.snapshot_arc(id).expect("快照");
        let command = queue.commandBuffer().expect("command buffer 2");
        let uploaded = registry
            .prepare(
                &mut device,
                &command,
                &[GeometryDrawGpu {
                    id,
                    range: 0..3,
                    transform: Transform::IDENTITY,
                    color: [1.0; 4],
                    snapshot,
                }],
                &mut retired,
            )
            .expect("prepare same revision");
        command.commit();
        command.waitUntilCompleted();
        assert_eq!(command.status(), MTLCommandBufferStatus::Completed);
        assert_eq!(uploaded, 0, "同版本帧不得重复上传");

        for handle in retired {
            let _ = device.release(handle);
        }
    }
}
