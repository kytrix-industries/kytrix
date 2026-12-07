use ash::vk;

use crate::{
    error::EngineError,
    paint::{
        geometry::{GeometryId, GeometryPipeline, IndexType, Topology},
        instance::GeometryDrawGpu,
    },
    render::{
        geometry_upload::staging_layout,
        linux::{
            device::{GpuBuffer, SharedGpu, init_error},
            memory::MemoryNeed,
        },
        retire::GpuResourceHandle,
    },
};

pub(crate) struct GeometryEntry {
    vertex_offset: u32,
    index_offset: u32,
    index_count: u32,
    pipeline: GeometryPipeline,
    topology: Topology,
    index_type: vk::IndexType,
    generation: u32,
}

impl GeometryEntry {
    pub(crate) fn index_count(&self) -> u32 {
        self.index_count
    }
    pub(crate) fn pipeline(&self) -> GeometryPipeline {
        self.pipeline
    }
    pub(crate) fn topology(&self) -> Topology {
        self.topology
    }
    pub(crate) fn index_type(&self) -> vk::IndexType {
        self.index_type
    }
    pub(crate) fn vertex_offset(&self) -> u64 {
        u64::from(self.vertex_offset)
    }
    pub(crate) fn index_offset(&self) -> u64 {
        u64::from(self.index_offset)
    }
}

struct GeometryArenaBuffer {
    buffer: GpuBuffer,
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
    pub(crate) fn release(&mut self, shared: &SharedGpu) {
        for buffer in [self.vertex.take(), self.index.take()]
            .into_iter()
            .flatten()
        {
            let _ = shared.release(buffer.buffer.handle);
        }
    }
    pub(crate) fn get(&self, id: GeometryId) -> Option<&GeometryEntry> {
        self.entries
            .get(id.index() as usize)
            .and_then(Option::as_ref)
            .filter(|entry| entry.generation == id.generation())
    }
    pub(crate) fn touch(&mut self, _id: GeometryId) {}
    pub(crate) fn vertex_buffer(&self) -> vk::Buffer {
        self.vertex
            .as_ref()
            .map(|buffer| buffer.buffer.buffer)
            .expect("geometry vertex arena")
    }
    pub(crate) fn index_buffer(&self) -> vk::Buffer {
        self.index
            .as_ref()
            .map(|buffer| buffer.buffer.buffer)
            .expect("geometry index arena")
    }
    pub(crate) fn prepare(
        &mut self,
        shared: &SharedGpu,
        command: vk::CommandBuffer,
        geometry_table: &[GeometryDrawGpu],
        retired: &mut Vec<GpuResourceHandle>,
    ) -> Result<usize, EngineError> {
        let result = self.prepare_inner(shared, command, geometry_table, retired);
        if result.is_err() {
            self.planner.reset();
            for buffer in [self.vertex.take(), self.index.take()]
                .into_iter()
                .flatten()
            {
                retired.push(buffer.buffer.handle);
            }
        }
        result
    }

    fn prepare_inner(
        &mut self,
        shared: &SharedGpu,
        command: vk::CommandBuffer,
        geometry_table: &[GeometryDrawGpu],
        retired: &mut Vec<GpuResourceHandle>,
    ) -> Result<usize, EngineError> {
        let plan = self.planner.plan(geometry_table);
        if plan.vertex_capacity == 0 && plan.index_capacity == 0 {
            return Ok(0);
        }
        if plan.vertex_capacity > self.vertex.as_ref().map_or(0, |buffer| buffer.capacity) {
            grow_arena(
                shared,
                command,
                &mut self.vertex,
                plan.vertex_capacity,
                retired,
            )?;
        }
        if plan.index_capacity > self.index.as_ref().map_or(0, |buffer| buffer.capacity) {
            grow_arena(
                shared,
                command,
                &mut self.index,
                plan.index_capacity,
                retired,
            )?;
        }
        let mut uploaded = 0usize;
        if !plan.vertex_uploads.is_empty() {
            upload_pages(
                shared,
                command,
                self.vertex.as_ref().expect("geometry vertex arena"),
                &plan.vertex_uploads,
                retired,
                &mut uploaded,
            )?;
        }
        if !plan.index_uploads.is_empty() {
            upload_pages(
                shared,
                command,
                self.index.as_ref().expect("geometry index arena"),
                &plan.index_uploads,
                retired,
                &mut uploaded,
            )?;
        }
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
                pipeline: placement.pipeline,
                topology: placement.topology,
                index_type: index_type(placement.index_type),
                generation: placement.generation,
            });
        }
        Ok(uploaded)
    }
}

fn grow_arena(
    shared: &SharedGpu,
    command: vk::CommandBuffer,
    slot: &mut Option<GeometryArenaBuffer>,
    capacity: u32,
    retired: &mut Vec<GpuResourceHandle>,
) -> Result<(), EngineError> {
    let buffer = create_geometry_buffer(shared, capacity)?;
    if let Some(old) = slot.take() {
        let copy = vk::BufferCopy::default()
            .src_offset(0)
            .dst_offset(0)
            .size(u64::from(old.capacity));
        buffers_to_copy(shared, command, &[copy], buffer.buffer, old.buffer.buffer);
        retired.push(old.buffer.handle);
    }
    *slot = Some(GeometryArenaBuffer { buffer, capacity });
    Ok(())
}

fn upload_pages(
    shared: &SharedGpu,
    command: vk::CommandBuffer,
    destination: &GeometryArenaBuffer,
    pages: &[crate::render::geometry_upload::GeometryPageUpload],
    retired: &mut Vec<GpuResourceHandle>,
    uploaded: &mut usize,
) -> Result<(), EngineError> {
    let layout = staging_layout(pages.iter().map(|page| page.bytes.len()));
    let staging = staging_buffer(shared, layout.total_bytes.max(4) as u64)?;
    let Some(staging_pointer) = staging.pointer else {
        let _ = shared.release(staging.handle);
        return Err(init_error(
            "geometry staging",
            "suballocated staging buffer has no host mapping",
        ));
    };
    let staging_handle = staging.handle;
    let mut copies = Vec::with_capacity(pages.len());
    for (index, page) in pages.iter().enumerate() {
        let offset = layout.offsets[index];
        debug_assert!(layout.fits(index, page.bytes.len()));
        stage_page(&staging_pointer, offset, &page.bytes);
        copies.push(
            vk::BufferCopy::default()
                .src_offset(offset as u64)
                .dst_offset(u64::from(page.offset))
                .size(page.bytes.len() as u64),
        );
        *uploaded += page.bytes.len();
    }
    buffers_to_copy(
        shared,
        command,
        &copies,
        destination.buffer.buffer,
        staging.buffer,
    );
    retired.push(staging_handle);
    Ok(())
}

fn create_geometry_buffer(shared: &SharedGpu, capacity: u32) -> Result<GpuBuffer, EngineError> {
    shared.allocate_buffer(
        u64::from(capacity.max(4)),
        vk::BufferUsageFlags::VERTEX_BUFFER
            | vk::BufferUsageFlags::INDEX_BUFFER
            | vk::BufferUsageFlags::TRANSFER_DST,
        MemoryNeed::HOST_WRITABLE,
    )
}

fn staging_buffer(shared: &SharedGpu, bytes: u64) -> Result<GpuBuffer, EngineError> {
    shared.allocate_buffer(
        bytes.max(4),
        vk::BufferUsageFlags::TRANSFER_SRC,
        MemoryNeed::HOST_WRITABLE,
    )
}

fn stage_page(pointer: &*mut u8, offset: usize, bytes: &[u8]) {
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), pointer.add(offset), bytes.len());
    }
}

fn buffers_to_copy(
    shared: &SharedGpu,
    command: vk::CommandBuffer,
    copies: &[vk::BufferCopy],
    destination: vk::Buffer,
    source: vk::Buffer,
) {
    let barrier_in = vk::BufferMemoryBarrier::default()
        .src_access_mask(vk::AccessFlags::SHADER_READ)
        .dst_access_mask(vk::AccessFlags::TRANSFER_WRITE)
        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .buffer(destination)
        .offset(0)
        .size(vk::WHOLE_SIZE);
    unsafe {
        shared.raw().cmd_pipeline_barrier(
            command,
            vk::PipelineStageFlags::VERTEX_SHADER | vk::PipelineStageFlags::FRAGMENT_SHADER,
            vk::PipelineStageFlags::TRANSFER,
            vk::DependencyFlags::empty(),
            &[],
            std::slice::from_ref(&barrier_in),
            &[],
        );
        shared
            .raw()
            .cmd_copy_buffer(command, source, destination, copies);
    }
    let barrier_out = vk::BufferMemoryBarrier::default()
        .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
        .dst_access_mask(vk::AccessFlags::SHADER_READ)
        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .buffer(destination)
        .offset(0)
        .size(vk::WHOLE_SIZE);
    unsafe {
        shared.raw().cmd_pipeline_barrier(
            command,
            vk::PipelineStageFlags::TRANSFER,
            vk::PipelineStageFlags::VERTEX_SHADER | vk::PipelineStageFlags::FRAGMENT_SHADER,
            vk::DependencyFlags::empty(),
            &[],
            std::slice::from_ref(&barrier_out),
            &[],
        );
    }
}

fn index_type(kind: IndexType) -> vk::IndexType {
    match kind {
        IndexType::U16 => vk::IndexType::UINT16,
        IndexType::U32 => vk::IndexType::UINT32,
    }
}

#[cfg(test)]
mod tests {
    use ash::vk;

    use super::GeometryRegistry;
    use crate::render::linux::device::SharedGpu;

    #[test]
    fn prepare_without_geometry_is_a_noop() {
        let shared = crate::render::linux::device::SharedGpu::new_headless_isolated()
            .expect("headless shared gpu");
        let mut registry = GeometryRegistry::new();
        registry.begin_frame();
        let mut retired = Vec::new();
        let before = shared.memory_stats();
        let uploaded = registry
            .prepare(&shared, vk::CommandBuffer::null(), &[], &mut retired)
            .expect("noop prepare");
        assert_eq!(uploaded, 0);
        assert!(retired.is_empty());
        assert_eq!(shared.memory_stats(), before, "无几何的帧不得分配 GPU 内存");
    }

    fn command_pool(gpu: &SharedGpu) -> vk::CommandPool {
        unsafe {
            gpu.raw()
                .create_command_pool(
                    &vk::CommandPoolCreateInfo::default()
                        .queue_family_index(gpu.queue_family())
                        .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER),
                    None,
                )
                .expect("command pool")
        }
    }

    fn allocate(gpu: &SharedGpu, pool: vk::CommandPool) -> vk::CommandBuffer {
        unsafe {
            gpu.raw()
                .allocate_command_buffers(
                    &vk::CommandBufferAllocateInfo::default()
                        .command_pool(pool)
                        .level(vk::CommandBufferLevel::PRIMARY)
                        .command_buffer_count(1),
                )
                .expect("command buffer")[0]
        }
    }

    fn begin(gpu: &SharedGpu, command: vk::CommandBuffer) {
        unsafe {
            gpu.raw()
                .reset_command_buffer(command, vk::CommandBufferResetFlags::empty())
                .expect("reset command buffer");
            gpu.raw()
                .begin_command_buffer(
                    command,
                    &vk::CommandBufferBeginInfo::default()
                        .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
                )
                .expect("begin command buffer");
        }
    }

    fn submit_and_wait(gpu: &SharedGpu, command: vk::CommandBuffer) {
        unsafe { gpu.raw().end_command_buffer(command) }.expect("end command buffer");
        let commands = [command];
        gpu.with_queue(|queue| unsafe {
            gpu.raw()
                .queue_submit(
                    queue,
                    &[vk::SubmitInfo::default().command_buffers(&commands)],
                    vk::Fence::null(),
                )
                .expect("queue submit");
        });
        gpu.wait_queue_idle().expect("queue idle");
    }

    #[test]
    fn staging_upload_copies_real_page_lengths_on_a_real_device() {
        use crate::{
            math::{LogicalRect, Transform, px},
            paint::{
                geometry::{
                    GEOMETRY_PAGE_BYTES, GeometryDesc, GeometryPipeline, IndexType, Topology,
                },
                geometry_store::GeometryStore,
                instance::GeometryDrawGpu,
            },
        };
        let shared = SharedGpu::new_headless_isolated().expect("headless shared gpu");
        let pool = command_pool(&shared);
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
        let snapshot = store.snapshot_arc(id).expect("快照");
        let snapshot_vertex_len = snapshot.vertex_len();
        let draw = GeometryDrawGpu {
            id,
            range: 0..3,
            transform: Transform::IDENTITY,
            color: [1.0; 4],
            snapshot,
        };
        let mut registry = GeometryRegistry::new();
        registry.begin_frame();
        let mut retired = Vec::new();
        let command = allocate(&shared, pool);
        begin(&shared, command);
        let uploaded = registry
            .prepare(&shared, command, &[draw], &mut retired)
            .expect("prepare");
        submit_and_wait(&shared, command);
        assert_eq!(uploaded, 36 + 6, "首帧整份上传（真实长度，不含对齐填充）");
        let entry = registry.get(id).expect("几何条目");
        let vertex_buffer = registry.vertex.as_ref().expect("顶点 arena");
        let vertex_pointer = unsafe {
            vertex_buffer
                .buffer
                .pointer
                .expect("几何缓冲必须可读回")
                .add(entry.vertex_offset() as usize)
        };
        let vertex_bytes = unsafe { std::slice::from_raw_parts(vertex_pointer, 36) };
        assert_eq!(&vertex_bytes[0..12], &[0x11; 12]);
        assert_eq!(&vertex_bytes[12..24], &[0xAB; 12], "增量页必须落到页内偏移");
        assert_eq!(&vertex_bytes[24..36], &[0x33; 12]);
        let index_buffer = registry.index.as_ref().expect("索引 arena");
        let index_pointer = unsafe {
            index_buffer
                .buffer
                .pointer
                .expect("索引缓冲必须可读回")
                .add(entry.index_offset() as usize)
        };
        let index_bytes = unsafe { std::slice::from_raw_parts(index_pointer, 6) };
        assert_eq!(index_bytes, &[0u8, 0, 1, 0, 2, 0]);
        assert!(
            snapshot_vertex_len as usize <= GEOMETRY_PAGE_BYTES,
            "最小反例应落在单页内（本测试的目标是页内偏移而不是跨页）"
        );

        let snapshot = store.snapshot_arc(id).expect("快照");
        let draw = GeometryDrawGpu {
            id,
            range: 0..3,
            transform: Transform::IDENTITY,
            color: [1.0; 4],
            snapshot,
        };
        registry.begin_frame();
        let command = allocate(&shared, pool);
        begin(&shared, command);
        let uploaded = registry
            .prepare(&shared, command, &[draw], &mut retired)
            .expect("prepare same revision");
        submit_and_wait(&shared, command);
        assert_eq!(uploaded, 0, "同版本帧不得重复上传");

        for handle in retired {
            let _ = shared.release(handle);
        }
        registry.release(&shared);
        unsafe { shared.raw().destroy_command_pool(pool, None) };
    }
}
