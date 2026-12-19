use std::{
    mem::size_of,
    ptr::NonNull,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use block2::RcBlock;
use bytemuck::Pod;
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_metal::{
    MTLBlitCommandEncoder, MTLBuffer, MTLCommandBuffer, MTLCommandQueue, MTLDevice, MTLEvent,
    MTLOrigin, MTLPixelFormat, MTLResource, MTLResourceOptions, MTLSharedEvent, MTLSize,
    MTLStorageMode, MTLTexture, MTLTextureDescriptor, MTLTextureUsage,
};

use crate::{
    capacity::surface_err,
    error::RenderError,
    packet::{EffectQuad, GpuBrandLoader, GpuChartGlow, GpuChartVertex, GpuClipEntry, TexQuad},
};

pub(crate) const MAX_IN_FLIGHT_FRAMES: usize = 3;
pub(crate) const FRAME_RING_SLOTS: usize = MAX_IN_FLIGHT_FRAMES;
pub(crate) const INITIAL_UPLOAD_ARENA_BYTES: u64 = 2 * 1024 * 1024;
pub(crate) const MAX_SURFACE_DIM: u32 = 16384;
pub(crate) const TEXTURE_UPLOAD_ROW_ALIGNMENT: u64 = 256;
const SHARED_EVENT_WAIT_TIMEOUT_MS: u64 = 5000;

#[derive(Default)]
pub(crate) struct GpuMemoryTracker {
    committed_bytes: AtomicU64,
    alloc_count: AtomicU64,
    fail_on_op: AtomicU64,
}

impl GpuMemoryTracker {
    pub(crate) fn committed_bytes(&self) -> u64 {
        self.committed_bytes.load(Ordering::Relaxed)
    }

    pub(crate) fn alloc_count(&self) -> u64 {
        self.alloc_count.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    pub(crate) fn set_fail_on_op(&self, n: u64) {
        self.fail_on_op.store(n, Ordering::Relaxed);
    }

    pub(crate) fn maybe_fail(&self, msg: &'static str) -> Result<(), RenderError> {
        let cur = self.fail_on_op.load(Ordering::Relaxed);
        if cur > 0 {
            let next = cur - 1;
            self.fail_on_op.store(next, Ordering::Relaxed);
            if next == 0 {
                return Err(surface_err(msg));
            }
        }
        Ok(())
    }

    fn record_alloc(&self, bytes: u64) {
        self.committed_bytes.fetch_add(bytes, Ordering::Relaxed);
        self.alloc_count.fetch_add(1, Ordering::Relaxed);
    }

    fn record_free(&self, bytes: u64) {
        self.committed_bytes.fetch_sub(bytes, Ordering::Relaxed);
    }
}

pub(crate) struct TrackedBuffer {
    pub buffer: Retained<ProtocolObject<dyn MTLBuffer>>,
    bytes: u64,
    tracker: Arc<GpuMemoryTracker>,
}

unsafe impl Send for TrackedBuffer {}
unsafe impl Sync for TrackedBuffer {}

impl Drop for TrackedBuffer {
    fn drop(&mut self) {
        self.tracker.record_free(self.bytes);
    }
}

pub(crate) struct TrackedTexture {
    pub texture: Retained<ProtocolObject<dyn MTLTexture>>,
    bytes: u64,
    tracker: Arc<GpuMemoryTracker>,
}

unsafe impl Send for TrackedTexture {}
unsafe impl Sync for TrackedTexture {}

impl Drop for TrackedTexture {
    fn drop(&mut self) {
        self.tracker.record_free(self.bytes);
    }
}

pub(crate) fn create_buffer_with(
    tracker: &Arc<GpuMemoryTracker>,
    size: u64,
    make_buf: &mut dyn FnMut(u64) -> Option<Retained<ProtocolObject<dyn MTLBuffer>>>,
) -> Result<TrackedBuffer, RenderError> {
    tracker.maybe_fail("injected metal buffer allocation fault")?;
    let cap = size.max(256);
    let buffer = make_buf(cap).ok_or_else(|| surface_err("metal buffer allocation failed"))?;
    let bytes = (buffer.allocatedSize() as u64).max(cap);
    tracker.record_alloc(bytes);
    Ok(TrackedBuffer {
        buffer,
        bytes,
        tracker: Arc::clone(tracker),
    })
}

pub(crate) fn create_buffer(
    device: &ProtocolObject<dyn MTLDevice>,
    tracker: &Arc<GpuMemoryTracker>,
    size: u64,
    options: MTLResourceOptions,
) -> Result<TrackedBuffer, RenderError> {
    create_buffer_with(tracker, size, &mut |cap| {
        device.newBufferWithLength_options(cap as usize, options)
    })
}

pub(crate) fn create_texture2d_with(
    tracker: &Arc<GpuMemoryTracker>,
    make_tex: &mut dyn FnMut() -> Option<Retained<ProtocolObject<dyn MTLTexture>>>,
) -> Result<TrackedTexture, RenderError> {
    tracker.maybe_fail("injected metal texture allocation fault")?;
    let texture = make_tex().ok_or_else(|| surface_err("metal texture allocation failed"))?;
    let bytes = texture.allocatedSize() as u64;
    tracker.record_alloc(bytes);
    Ok(TrackedTexture {
        texture,
        bytes,
        tracker: Arc::clone(tracker),
    })
}

pub(crate) fn create_private_texture2d(
    device: &ProtocolObject<dyn MTLDevice>,
    tracker: &Arc<GpuMemoryTracker>,
    width: u32,
    height: u32,
    format: MTLPixelFormat,
    usage: MTLTextureUsage,
) -> Result<TrackedTexture, RenderError> {
    let (w, h) = (
        width.clamp(1, MAX_SURFACE_DIM),
        height.clamp(1, MAX_SURFACE_DIM),
    );
    let desc = unsafe {
        MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
            format, w as usize, h as usize, false,
        )
    };
    desc.setStorageMode(MTLStorageMode::Private);
    desc.setUsage(usage);
    create_texture2d_with(tracker, &mut || device.newTextureWithDescriptor(&desc))
}

pub(crate) fn checked_tex_upload_layout(
    width: u32,
    height: u32,
    bytes_per_pixel: usize,
    pixel_len: usize,
) -> Result<(u64, u32, u64), RenderError> {
    if width == 0 || height == 0 || bytes_per_pixel == 0 {
        return Err(surface_err("zero texture upload dimensions"));
    }
    if width > MAX_SURFACE_DIM || height > MAX_SURFACE_DIM {
        return Err(surface_err("texture upload exceeds max surface dimension"));
    }
    let row_bytes = u64::from(width)
        .checked_mul(bytes_per_pixel as u64)
        .ok_or_else(|| surface_err("texture upload row bytes overflow"))?;
    let align = TEXTURE_UPLOAD_ROW_ALIGNMENT;
    let row_pitch = row_bytes
        .div_ceil(align)
        .checked_mul(align)
        .and_then(|v| u32::try_from(v).ok())
        .ok_or_else(|| surface_err("texture upload row pitch overflow"))?;
    let total = u64::from(row_pitch) * u64::from(height);
    let expected_len = row_bytes * u64::from(height);
    if (pixel_len as u64) != expected_len {
        return Err(surface_err("texture upload buffer length mismatch"));
    }
    Ok((row_bytes, row_pitch, total))
}

pub(crate) fn upload_options_shared_wc() -> MTLResourceOptions {
    MTLResourceOptions::StorageModeShared | MTLResourceOptions::CPUCacheModeWriteCombined
}

pub(crate) struct FrameUploadArena {
    buf: TrackedBuffer,
    ptr: *mut u8,
    cap: u64,
    cursor: u64,
    realloc_count: u64,
}

unsafe impl Send for FrameUploadArena {}

impl FrameUploadArena {
    pub(crate) fn new(
        device: &ProtocolObject<dyn MTLDevice>,
        tracker: &Arc<GpuMemoryTracker>,
        cap: u64,
    ) -> Result<Self, RenderError> {
        let cap = cap.max(INITIAL_UPLOAD_ARENA_BYTES);
        let buf = create_buffer(device, tracker, cap, upload_options_shared_wc())?;
        let ptr = buf.buffer.contents().as_ptr().cast::<u8>();
        Ok(Self {
            buf,
            ptr,
            cap,
            cursor: 0,
            realloc_count: 0,
        })
    }

    pub(crate) fn realloc_count(&self) -> u64 {
        self.realloc_count
    }

    pub(crate) fn reset(&mut self) {
        self.cursor = 0;
    }

    fn ensure_space(
        &mut self,
        device: &ProtocolObject<dyn MTLDevice>,
        tracker: &Arc<GpuMemoryTracker>,
        retired: &mut Vec<TrackedBuffer>,
        align: u64,
        bytes: u64,
    ) -> Result<u64, RenderError> {
        tracker.maybe_fail("injected metal upload arena fault")?;
        let align = align.max(1);
        let off = self.cursor.div_ceil(align) * align;
        if off.checked_add(bytes).is_some_and(|end| end <= self.cap) {
            self.cursor = off + bytes;
            return Ok(off);
        }
        let next_cap = bytes
            .max(self.cap.saturating_mul(2))
            .checked_next_power_of_two()
            .unwrap_or(bytes);
        let next_buf = create_buffer(device, tracker, next_cap, upload_options_shared_wc())?;
        let next_ptr = next_buf.buffer.contents().as_ptr().cast::<u8>();
        let old = std::mem::replace(&mut self.buf, next_buf);
        retired.push(old);
        self.ptr = next_ptr;
        self.cap = next_cap;
        self.cursor = bytes;
        self.realloc_count += 1;
        Ok(0)
    }

    pub(crate) fn write_bytes(
        &mut self,
        device: &ProtocolObject<dyn MTLDevice>,
        tracker: &Arc<GpuMemoryTracker>,
        retired: &mut Vec<TrackedBuffer>,
        align: u64,
        bytes: &[u8],
    ) -> Result<(Retained<ProtocolObject<dyn MTLBuffer>>, u64), RenderError> {
        let len = bytes.len() as u64;
        let off = self.ensure_space(device, tracker, retired, align, len.max(1))?;
        if !bytes.is_empty() {
            unsafe {
                std::ptr::copy_nonoverlapping(
                    bytes.as_ptr(),
                    self.ptr.add(off as usize),
                    bytes.len(),
                );
            }
        }
        Ok((Retained::clone(&self.buf.buffer), off))
    }

    pub(crate) fn reserve_structured<T: Pod>(
        &mut self,
        device: &ProtocolObject<dyn MTLDevice>,
        tracker: &Arc<GpuMemoryTracker>,
        retired: &mut Vec<TrackedBuffer>,
        count: usize,
    ) -> Result<(Retained<ProtocolObject<dyn MTLBuffer>>, u64, *mut T), RenderError> {
        let stride = size_of::<T>() as u64;
        let bytes = (count.max(1) as u64) * stride;
        let off = self.ensure_space(device, tracker, retired, stride.max(16), bytes)?;
        let typed = unsafe { self.ptr.add(off as usize).cast::<T>() };
        Ok((Retained::clone(&self.buf.buffer), off, typed))
    }

    pub(crate) fn alloc_tex_upload(
        &mut self,
        device: &ProtocolObject<dyn MTLDevice>,
        tracker: &Arc<GpuMemoryTracker>,
        retired: &mut Vec<TrackedBuffer>,
        width: u32,
        height: u32,
        bytes_per_pixel: usize,
        pixels: &[u8],
    ) -> Result<(Retained<ProtocolObject<dyn MTLBuffer>>, u64, u32, u64), RenderError> {
        let (row_bytes, row_pitch, total) =
            checked_tex_upload_layout(width, height, bytes_per_pixel, pixels.len())?;
        let off = self.ensure_space(
            device,
            tracker,
            retired,
            TEXTURE_UPLOAD_ROW_ALIGNMENT,
            total,
        )?;
        let (u, p) = (row_bytes as usize, row_pitch as usize);
        unsafe {
            let dst_base = self.ptr.add(off as usize);
            for row in 0..height as usize {
                std::ptr::copy_nonoverlapping(
                    pixels.as_ptr().add(row * u),
                    dst_base.add(row * p),
                    u,
                );
            }
        }
        Ok((Retained::clone(&self.buf.buffer), off, row_pitch, total))
    }
}

pub(crate) fn encode_upload_to_texture(
    blit: &ProtocolObject<dyn MTLBlitCommandEncoder>,
    dst: &ProtocolObject<dyn MTLTexture>,
    dst_x: u32,
    dst_y: u32,
    width: u32,
    height: u32,
    src_buf: &ProtocolObject<dyn MTLBuffer>,
    src_offset: u64,
    bytes_per_row: u32,
    bytes_per_image: u64,
) {
    unsafe {
        blit.copyFromBuffer_sourceOffset_sourceBytesPerRow_sourceBytesPerImage_sourceSize_toTexture_destinationSlice_destinationLevel_destinationOrigin(
            src_buf,
            src_offset as usize,
            bytes_per_row as usize,
            bytes_per_image as usize,
            MTLSize {
                width: width.max(1) as usize,
                height: height.max(1) as usize,
                depth: 1,
            },
            dst,
            0,
            0,
            MTLOrigin {
                x: dst_x as usize,
                y: dst_y as usize,
                z: 0,
            },
        );
    }
}

pub(crate) fn encode_texture_subrect_copy(
    blit: &ProtocolObject<dyn MTLBlitCommandEncoder>,
    dst: &ProtocolObject<dyn MTLTexture>,
    src: &ProtocolObject<dyn MTLTexture>,
    width: u32,
    height: u32,
) {
    unsafe {
        blit.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toTexture_destinationSlice_destinationLevel_destinationOrigin(
            src,
            0,
            0,
            MTLOrigin { x: 0, y: 0, z: 0 },
            MTLSize {
                width: width.max(1) as usize,
                height: height.max(1) as usize,
                depth: 1,
            },
            dst,
            0,
            0,
            MTLOrigin { x: 0, y: 0, z: 0 },
        );
    }
}

pub(crate) fn encode_texture_to_readback(
    blit: &ProtocolObject<dyn MTLBlitCommandEncoder>,
    dst_buf: &ProtocolObject<dyn MTLBuffer>,
    src: &ProtocolObject<dyn MTLTexture>,
    width: u32,
    height: u32,
    bytes_per_row: u32,
    bytes_per_image: u64,
) {
    unsafe {
        blit.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toBuffer_destinationOffset_destinationBytesPerRow_destinationBytesPerImage(
            src,
            0,
            0,
            MTLOrigin { x: 0, y: 0, z: 0 },
            MTLSize {
                width: width.max(1) as usize,
                height: height.max(1) as usize,
                depth: 1,
            },
            dst_buf,
            0,
            bytes_per_row as usize,
            bytes_per_image as usize,
        );
    }
}

pub(crate) struct PendingBufferCopy {
    pub src: Retained<ProtocolObject<dyn MTLBuffer>>,
    pub src_offset: u64,
    pub dst: Retained<ProtocolObject<dyn MTLBuffer>>,
    pub size: u64,
}

pub(crate) enum SceneBufferStorage {
    Uma {
        bufs: [TrackedBuffer; FRAME_RING_SLOTS],
        caps: [u64; FRAME_RING_SLOTS],
        active_slot: usize,
    },
    Discrete {
        buf: TrackedBuffer,
        cap: u64,
    },
}

pub(crate) struct SceneBuffer {
    storage: SceneBufferStorage,
}

impl SceneBuffer {
    pub(crate) fn new(
        device: &ProtocolObject<dyn MTLDevice>,
        tracker: &Arc<GpuMemoryTracker>,
        min_bytes: u64,
        has_unified_memory: bool,
    ) -> Result<Self, RenderError> {
        let cap = min_bytes.max(256).next_power_of_two();
        if has_unified_memory {
            let opts = upload_options_shared_wc();
            let mut vec = Vec::with_capacity(FRAME_RING_SLOTS);
            for _ in 0..FRAME_RING_SLOTS {
                vec.push(create_buffer(device, tracker, cap, opts)?);
            }
            let mut iter = vec.into_iter();
            let bufs: [TrackedBuffer; FRAME_RING_SLOTS] =
                std::array::from_fn(|_| iter.next().expect("uma scene buffer slot"));
            Ok(Self {
                storage: SceneBufferStorage::Uma {
                    bufs,
                    caps: [cap; FRAME_RING_SLOTS],
                    active_slot: 0,
                },
            })
        } else {
            let buf = create_buffer(device, tracker, cap, MTLResourceOptions::StorageModePrivate)?;
            Ok(Self {
                storage: SceneBufferStorage::Discrete { buf, cap },
            })
        }
    }

    pub(crate) fn active_buffer(&self) -> &ProtocolObject<dyn MTLBuffer> {
        match &self.storage {
            SceneBufferStorage::Uma {
                bufs, active_slot, ..
            } => &bufs[*active_slot].buffer,
            SceneBufferStorage::Discrete { buf, .. } => &buf.buffer,
        }
    }

    pub(crate) fn upload_bytes(
        &mut self,
        device: &ProtocolObject<dyn MTLDevice>,
        tracker: &Arc<GpuMemoryTracker>,
        frame_slot: usize,
        arena: &mut FrameUploadArena,
        retired: &mut Vec<TrackedBuffer>,
        pending_copies: &mut Vec<PendingBufferCopy>,
        bytes: &[u8],
    ) -> Result<(), RenderError> {
        if bytes.is_empty() {
            return Ok(());
        }
        let len = bytes.len() as u64;
        match &mut self.storage {
            SceneBufferStorage::Uma {
                bufs,
                caps,
                active_slot,
            } => {
                if len > caps[frame_slot] {
                    let next_cap = len.next_power_of_two();
                    let next_buf =
                        create_buffer(device, tracker, next_cap, upload_options_shared_wc())?;
                    let old = std::mem::replace(&mut bufs[frame_slot], next_buf);
                    retired.push(old);
                    caps[frame_slot] = next_cap;
                }
                let ptr = bufs[frame_slot].buffer.contents().as_ptr().cast::<u8>();
                unsafe {
                    std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
                }
                *active_slot = frame_slot;
                Ok(())
            }
            SceneBufferStorage::Discrete { buf, cap } => {
                if len > *cap {
                    let next_cap = len.next_power_of_two();
                    let next_buf = create_buffer(
                        device,
                        tracker,
                        next_cap,
                        MTLResourceOptions::StorageModePrivate,
                    )?;
                    let old = std::mem::replace(buf, next_buf);
                    retired.push(old);
                    *cap = next_cap;
                }
                let (src, src_offset) = arena.write_bytes(device, tracker, retired, 16, bytes)?;
                pending_copies.push(PendingBufferCopy {
                    src,
                    src_offset,
                    dst: Retained::clone(&buf.buffer),
                    size: len,
                });
                Ok(())
            }
        }
    }
}

pub(crate) struct SceneGpuBuffers {
    pub clips: SceneBuffer,
    pub quads: SceneBuffer,
    pub tex_quads: SceneBuffer,
    pub chart_vb: SceneBuffer,
    pub chart_ib: SceneBuffer,
    pub chart_metas: SceneBuffer,
    pub chart_glows: SceneBuffer,
    pub brand_loaders: SceneBuffer,
}

impl SceneGpuBuffers {
    pub(crate) fn new(
        device: &ProtocolObject<dyn MTLDevice>,
        tracker: &Arc<GpuMemoryTracker>,
        has_unified_memory: bool,
    ) -> Result<Self, RenderError> {
        let specs = [
            64 * size_of::<GpuClipEntry>() as u64,
            256 * size_of::<EffectQuad>() as u64,
            1024 * size_of::<TexQuad>() as u64,
            256 * size_of::<GpuChartVertex>() as u64,
            512 * 4,
            16 * 16,
            16 * size_of::<GpuChartGlow>() as u64,
            16 * size_of::<GpuBrandLoader>() as u64,
        ];
        let mut bufs = Vec::with_capacity(specs.len());
        for min_bytes in specs {
            bufs.push(SceneBuffer::new(
                device,
                tracker,
                min_bytes,
                has_unified_memory,
            )?);
        }
        let mut iter = bufs.into_iter();
        let mut next = || iter.next().expect("metal scene buffer");
        Ok(Self {
            clips: next(),
            quads: next(),
            tex_quads: next(),
            chart_vb: next(),
            chart_ib: next(),
            chart_metas: next(),
            chart_glows: next(),
            brand_loaders: next(),
        })
    }
}

pub(crate) struct FrameSlot {
    pub fence_value: u64,
    pub upload: FrameUploadArena,
    pub retired_buffers: Vec<TrackedBuffer>,
    pub retired_textures: Vec<TrackedTexture>,
}

pub(crate) fn create_shared_event_with(
    make_event: &mut dyn FnMut() -> Option<Retained<ProtocolObject<dyn MTLSharedEvent>>>,
) -> Result<Retained<ProtocolObject<dyn MTLSharedEvent>>, RenderError> {
    make_event().ok_or_else(|| surface_err("failed to create metal shared event"))
}

pub(crate) struct FrameRing {
    pub slots: [FrameSlot; FRAME_RING_SLOTS],
    event: Retained<ProtocolObject<dyn MTLSharedEvent>>,
    next_fence: u64,
    current_slot: usize,
    max_observed_in_flight: usize,
    last_gpu_time_ns: Arc<AtomicU64>,
    completed_block: RcBlock<dyn Fn(NonNull<ProtocolObject<dyn MTLCommandBuffer>>)>,
    fail_begin: bool,
    fail_submit: bool,
}

unsafe impl Send for FrameRing {}

impl FrameRing {
    pub(crate) fn new(
        device: &ProtocolObject<dyn MTLDevice>,
        tracker: &Arc<GpuMemoryTracker>,
    ) -> Result<Self, RenderError> {
        Self::new_with(device, tracker, &mut || {
            create_shared_event_with(&mut || device.newSharedEvent())
        })
    }

    pub(crate) fn new_with(
        device: &ProtocolObject<dyn MTLDevice>,
        tracker: &Arc<GpuMemoryTracker>,
        make_event: &mut dyn FnMut() -> Result<
            Retained<ProtocolObject<dyn MTLSharedEvent>>,
            RenderError,
        >,
    ) -> Result<Self, RenderError> {
        let mut slot_vec = Vec::with_capacity(FRAME_RING_SLOTS);
        for _ in 0..FRAME_RING_SLOTS {
            let upload = FrameUploadArena::new(device, tracker, INITIAL_UPLOAD_ARENA_BYTES)?;
            slot_vec.push(FrameSlot {
                fence_value: 0,
                upload,
                retired_buffers: Vec::new(),
                retired_textures: Vec::new(),
            });
        }
        let mut iter = slot_vec.into_iter();
        let slots: [FrameSlot; FRAME_RING_SLOTS] =
            std::array::from_fn(|_| iter.next().expect("frame slots"));
        let event = make_event()?;
        let last_gpu_time_ns = Arc::new(AtomicU64::new(0));
        let gpu_time_ns = Arc::clone(&last_gpu_time_ns);
        let completed_block =
            RcBlock::new(move |cb: NonNull<ProtocolObject<dyn MTLCommandBuffer>>| {
                let cb_ref = unsafe { cb.as_ref() };
                let start = cb_ref.GPUStartTime();
                let end = cb_ref.GPUEndTime();
                if end > start && start > 0.0 {
                    let ns = ((end - start) * 1_000_000_000.0).round() as u64;
                    gpu_time_ns.store(ns, Ordering::Relaxed);
                }
            });
        Ok(Self {
            slots,
            event,
            next_fence: 1,
            current_slot: 0,
            max_observed_in_flight: 0,
            last_gpu_time_ns,
            completed_block,
            fail_begin: false,
            fail_submit: false,
        })
    }

    #[cfg(test)]
    pub(crate) fn set_test_faults(&mut self, begin: bool, submit: bool) {
        self.fail_begin = begin;
        self.fail_submit = submit;
    }

    pub(crate) fn allocator_count(&self) -> usize {
        self.slots.len()
    }

    pub(crate) fn max_observed_in_flight(&self) -> usize {
        self.max_observed_in_flight
    }

    pub(crate) fn last_gpu_time_us(&self) -> f64 {
        self.last_gpu_time_ns.load(Ordering::Relaxed) as f64 / 1000.0
    }

    pub(crate) fn upload_arena_realloc_count(&self) -> u64 {
        self.slots.iter().map(|s| s.upload.realloc_count()).sum()
    }

    pub(crate) fn completed_fence(&self) -> u64 {
        self.event.signaledValue()
    }

    fn wait_for_fence(&self, target: u64) {
        if target > 0 && self.event.signaledValue() < target {
            let _ = self
                .event
                .waitUntilSignaledValue_timeoutMS(target, SHARED_EVENT_WAIT_TIMEOUT_MS);
        }
    }

    pub(crate) fn begin_frame_with(
        &mut self,
        make_cmd: &mut dyn FnMut() -> Option<Retained<ProtocolObject<dyn MTLCommandBuffer>>>,
    ) -> Result<(usize, Retained<ProtocolObject<dyn MTLCommandBuffer>>), RenderError> {
        let slot = self.current_slot;
        let fv = self.slots[slot].fence_value;
        self.wait_for_fence(fv);
        self.slots[slot].retired_buffers.clear();
        self.slots[slot].retired_textures.clear();
        self.slots[slot].upload.reset();
        let fail_begin = self.fail_begin;
        let cmd_buf = begin_frame_cmd_with(&mut || {
            if fail_begin {
                return Err(surface_err("injected begin fault"));
            }
            make_cmd().ok_or_else(|| surface_err("failed to create metal command buffer"))
        })?;
        Ok((slot, cmd_buf))
    }

    pub(crate) fn begin_frame(
        &mut self,
        queue: &ProtocolObject<dyn MTLCommandQueue>,
    ) -> Result<(usize, Retained<ProtocolObject<dyn MTLCommandBuffer>>), RenderError> {
        self.begin_frame_with(&mut || queue.commandBuffer())
    }

    pub(crate) fn end_and_submit(
        &mut self,
        cmd_buf: &ProtocolObject<dyn MTLCommandBuffer>,
        commit_fn: &mut dyn FnMut(&ProtocolObject<dyn MTLCommandBuffer>),
    ) -> Result<u64, RenderError> {
        let slot = self.current_slot;
        let fv = self.next_fence;
        let fail_submit = self.fail_submit;
        let event = &*self.event;
        let completed_ptr = RcBlock::as_ptr(&self.completed_block);
        submit_cmd_buf_with(&mut || {
            if fail_submit {
                return Err(surface_err("injected submit fault"));
            }
            unsafe {
                cmd_buf.addCompletedHandler(completed_ptr);
            }
            let mtl_event: &ProtocolObject<dyn MTLEvent> = ProtocolObject::from_ref(event);
            cmd_buf.encodeSignalEvent_value(mtl_event, fv);
            commit_fn(cmd_buf);
            Ok(())
        })?;
        self.next_fence += 1;
        self.slots[slot].fence_value = fv;
        let completed = self.completed_fence();
        let in_flight = self
            .slots
            .iter()
            .filter(|s| s.fence_value > completed)
            .count();
        self.max_observed_in_flight = self.max_observed_in_flight.max(in_flight);
        self.current_slot = (slot + 1) % FRAME_RING_SLOTS;
        Ok(fv)
    }

    pub(crate) fn drain(&mut self) {
        let max_fv = self.slots.iter().map(|s| s.fence_value).max().unwrap_or(0);
        self.wait_for_fence(max_fv);
        for slot in &mut self.slots {
            slot.retired_buffers.clear();
            slot.retired_textures.clear();
        }
    }
}

impl Drop for FrameRing {
    fn drop(&mut self) {
        self.drain();
    }
}

pub(crate) fn begin_frame_cmd_with(
    make_cmd: &mut dyn FnMut()
        -> Result<Retained<ProtocolObject<dyn MTLCommandBuffer>>, RenderError>,
) -> Result<Retained<ProtocolObject<dyn MTLCommandBuffer>>, RenderError> {
    make_cmd()
}

pub(crate) fn submit_cmd_buf_with(
    submit: &mut dyn FnMut() -> Result<(), RenderError>,
) -> Result<(), RenderError> {
    submit()
}

pub(crate) fn fallback_rgba8_format() -> MTLPixelFormat {
    MTLPixelFormat::RGBA8Unorm
}
