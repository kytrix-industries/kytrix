use std::{
    collections::VecDeque,
    ffi::c_void,
    mem::{ManuallyDrop, size_of},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use bytemuck::Pod;
use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE},
        Graphics::{
            Direct3D12::{
                D3D12_BOX, D3D12_BUFFER_SRV, D3D12_BUFFER_SRV_FLAG_NONE, D3D12_CLEAR_VALUE,
                D3D12_COMMAND_LIST_TYPE_DIRECT, D3D12_CPU_DESCRIPTOR_HANDLE,
                D3D12_CPU_PAGE_PROPERTY_UNKNOWN, D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                D3D12_DESCRIPTOR_HEAP_DESC, D3D12_DESCRIPTOR_HEAP_FLAG_NONE,
                D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE, D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                D3D12_DESCRIPTOR_HEAP_TYPE_RTV, D3D12_FENCE_FLAG_NONE, D3D12_HEAP_FLAG_NONE,
                D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE, D3D12_HEAP_TYPE_DEFAULT,
                D3D12_HEAP_TYPE_READBACK, D3D12_HEAP_TYPE_UPLOAD, D3D12_MEMORY_POOL_UNKNOWN,
                D3D12_PLACED_SUBRESOURCE_FOOTPRINT, D3D12_QUERY_HEAP_DESC,
                D3D12_QUERY_HEAP_TYPE_TIMESTAMP, D3D12_QUERY_TYPE_TIMESTAMP, D3D12_RANGE,
                D3D12_RENDER_TARGET_VIEW_DESC, D3D12_RESOURCE_BARRIER, D3D12_RESOURCE_BARRIER_0,
                D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES, D3D12_RESOURCE_BARRIER_FLAG_NONE,
                D3D12_RESOURCE_BARRIER_TYPE_TRANSITION, D3D12_RESOURCE_DESC,
                D3D12_RESOURCE_DIMENSION_BUFFER, D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, D3D12_RESOURCE_FLAG_NONE,
                D3D12_RESOURCE_FLAGS, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST,
                D3D12_RESOURCE_STATE_GENERIC_READ, D3D12_RESOURCE_STATE_INDEX_BUFFER,
                D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                D3D12_RESOURCE_STATE_VERTEX_AND_CONSTANT_BUFFER, D3D12_RESOURCE_STATES,
                D3D12_RESOURCE_TRANSITION_BARRIER, D3D12_RTV_DIMENSION_TEXTURE2D,
                D3D12_SHADER_RESOURCE_VIEW_DESC, D3D12_SHADER_RESOURCE_VIEW_DESC_0,
                D3D12_SRV_DIMENSION_BUFFER, D3D12_SRV_DIMENSION_TEXTURE2D,
                D3D12_SUBRESOURCE_FOOTPRINT, D3D12_TEX2D_SRV, D3D12_TEXTURE_COPY_LOCATION,
                D3D12_TEXTURE_COPY_LOCATION_0, D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX, D3D12_TEXTURE_DATA_PITCH_ALIGNMENT,
                D3D12_TEXTURE_DATA_PLACEMENT_ALIGNMENT, D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                D3D12_TEXTURE_LAYOUT_UNKNOWN, ID3D12CommandAllocator, ID3D12CommandList,
                ID3D12CommandQueue, ID3D12DescriptorHeap, ID3D12Device, ID3D12Fence,
                ID3D12GraphicsCommandList, ID3D12QueryHeap, ID3D12Resource,
            },
            Dxgi::Common::{
                DXGI_FORMAT, DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC,
            },
        },
        System::Threading::{CreateEventW, INFINITE, WaitForSingleObject},
    },
    core::Interface,
};

use crate::{
    error::RenderError,
    render::capacity::{MAX_IN_FLIGHT_FRAMES, surface_err},
};

pub(crate) const FRAME_RING_SLOTS: usize = MAX_IN_FLIGHT_FRAMES;
pub(crate) const INITIAL_UPLOAD_ARENA_BYTES: u64 = 2 * 1024 * 1024;
pub(crate) const PERSISTENT_SRV_CAPACITY: u32 = 2560;
pub(crate) const TRANSIENT_SRV_PER_FRAME: u32 = 768;
pub(crate) const TOTAL_SRV_CAPACITY: u32 =
    PERSISTENT_SRV_CAPACITY + TRANSIENT_SRV_PER_FRAME * FRAME_RING_SLOTS as u32;
pub(crate) const RTV_CAPACITY: u32 = 256;
pub(crate) const MAX_SURFACE_DIM: u32 = 16384;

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

pub(crate) struct TrackedResource {
    pub resource: ID3D12Resource,
    bytes: u64,
    tracker: Arc<GpuMemoryTracker>,
}

impl TrackedResource {
    pub(crate) fn from_existing(
        device: &ID3D12Device,
        tracker: &Arc<GpuMemoryTracker>,
        resource: ID3D12Resource,
    ) -> Self {
        let desc = unsafe { resource.GetDesc() };
        let bytes = resource_allocation_bytes(device, &desc);
        tracker.record_alloc(bytes);
        Self {
            resource,
            bytes,
            tracker: Arc::clone(tracker),
        }
    }
}

impl Drop for TrackedResource {
    fn drop(&mut self) {
        self.tracker.record_free(self.bytes);
    }
}

pub(crate) fn resource_allocation_bytes(device: &ID3D12Device, desc: &D3D12_RESOURCE_DESC) -> u64 {
    unsafe { device.GetResourceAllocationInfo(0, std::slice::from_ref(desc)) }.SizeInBytes
}

pub(crate) fn require_com<T>(opt: Option<T>, msg: &'static str) -> Result<T, RenderError> {
    opt.ok_or_else(|| surface_err(msg))
}

fn heap_props(heap_type: D3D12_HEAP_TYPE) -> D3D12_HEAP_PROPERTIES {
    D3D12_HEAP_PROPERTIES {
        Type: heap_type,
        CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_UNKNOWN,
        MemoryPoolPreference: D3D12_MEMORY_POOL_UNKNOWN,
        CreationNodeMask: 1,
        VisibleNodeMask: 1,
    }
}

fn create_committed_resource(
    device: &ID3D12Device,
    tracker: &Arc<GpuMemoryTracker>,
    props: &D3D12_HEAP_PROPERTIES,
    desc: &D3D12_RESOURCE_DESC,
    initial_state: D3D12_RESOURCE_STATES,
    clear_ptr: Option<*const D3D12_CLEAR_VALUE>,
) -> Result<TrackedResource, RenderError> {
    tracker.maybe_fail("injected committed resource fault")?;
    let mut res: Option<ID3D12Resource> = None;
    unsafe {
        device.CreateCommittedResource(
            props,
            D3D12_HEAP_FLAG_NONE,
            desc,
            initial_state,
            clear_ptr,
            &mut res,
        )
    }
    .map_err(surface_err)?;
    let resource = res.expect("missing committed resource");
    let bytes = resource_allocation_bytes(device, desc);
    tracker.record_alloc(bytes);
    Ok(TrackedResource {
        resource,
        bytes,
        tracker: Arc::clone(tracker),
    })
}

pub(crate) fn create_committed_buffer(
    device: &ID3D12Device,
    tracker: &Arc<GpuMemoryTracker>,
    size: u64,
    heap_type: D3D12_HEAP_TYPE,
    initial_state: D3D12_RESOURCE_STATES,
) -> Result<TrackedResource, RenderError> {
    let bytes = size.max(256);
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Alignment: 0,
        Width: bytes,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_UNKNOWN,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_NONE,
    };
    let props = heap_props(heap_type);
    create_committed_resource(device, tracker, &props, &desc, initial_state, None)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn create_committed_texture2d(
    device: &ID3D12Device,
    tracker: &Arc<GpuMemoryTracker>,
    width: u32,
    height: u32,
    format: DXGI_FORMAT,
    flags: D3D12_RESOURCE_FLAGS,
    initial_state: D3D12_RESOURCE_STATES,
    clear_rgba: Option<[f32; 4]>,
) -> Result<TrackedResource, RenderError> {
    let (w, h) = (
        width.clamp(1, MAX_SURFACE_DIM),
        height.clamp(1, MAX_SURFACE_DIM),
    );
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Alignment: 0,
        Width: w as u64,
        Height: h,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
        Flags: flags,
    };
    let clear_val = clear_rgba.map(|color| D3D12_CLEAR_VALUE {
        Format: format,
        Anonymous: windows::Win32::Graphics::Direct3D12::D3D12_CLEAR_VALUE_0 { Color: color },
    });
    let clear_ptr = if flags.contains(D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET) {
        clear_val.as_ref().map(|c| c as *const D3D12_CLEAR_VALUE)
    } else {
        None
    };
    let props = heap_props(D3D12_HEAP_TYPE_DEFAULT);
    create_committed_resource(device, tracker, &props, &desc, initial_state, clear_ptr)
}

pub(crate) fn transition_resource(
    cmd: &ID3D12GraphicsCommandList,
    res: &ID3D12Resource,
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
            Transition: ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                pResource: ManuallyDrop::new(Some(res.clone())),
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: before,
                StateAfter: after,
            }),
        },
    };
    unsafe {
        cmd.ResourceBarrier(std::slice::from_ref(&barrier));
        ManuallyDrop::drop(&mut (*barrier.Anonymous.Transition).pResource);
        ManuallyDrop::drop(&mut barrier.Anonymous.Transition);
    }
}

pub(crate) fn copy_texture_subrect(
    cmd: &ID3D12GraphicsCommandList,
    dst: &ID3D12Resource,
    dst_x: u32,
    dst_y: u32,
    src: &ID3D12Resource,
    width: u32,
    height: u32,
) {
    let mut dst_loc = D3D12_TEXTURE_COPY_LOCATION {
        pResource: ManuallyDrop::new(Some(dst.clone())),
        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
            SubresourceIndex: 0,
        },
    };
    let mut src_loc = D3D12_TEXTURE_COPY_LOCATION {
        pResource: ManuallyDrop::new(Some(src.clone())),
        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
            SubresourceIndex: 0,
        },
    };
    let src_box = D3D12_BOX {
        left: 0,
        top: 0,
        front: 0,
        right: width.max(1),
        bottom: height.max(1),
        back: 1,
    };
    unsafe {
        cmd.CopyTextureRegion(&dst_loc, dst_x, dst_y, 0, &src_loc, Some(&src_box));
        ManuallyDrop::drop(&mut dst_loc.pResource);
        ManuallyDrop::drop(&mut src_loc.pResource);
    }
}

pub(crate) fn copy_upload_to_texture(
    cmd: &ID3D12GraphicsCommandList,
    dst: &ID3D12Resource,
    dst_x: u32,
    dst_y: u32,
    src_buf: &ID3D12Resource,
    footprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
) {
    let mut dst_loc = D3D12_TEXTURE_COPY_LOCATION {
        pResource: ManuallyDrop::new(Some(dst.clone())),
        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
            SubresourceIndex: 0,
        },
    };
    let mut src_loc = D3D12_TEXTURE_COPY_LOCATION {
        pResource: ManuallyDrop::new(Some(src_buf.clone())),
        Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
            PlacedFootprint: footprint,
        },
    };
    unsafe {
        cmd.CopyTextureRegion(&dst_loc, dst_x, dst_y, 0, &src_loc, None);
        ManuallyDrop::drop(&mut dst_loc.pResource);
        ManuallyDrop::drop(&mut src_loc.pResource);
    }
}

pub(crate) fn copy_texture_to_readback(
    cmd: &ID3D12GraphicsCommandList,
    dst_buf: &ID3D12Resource,
    footprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
    src: &ID3D12Resource,
    width: u32,
    height: u32,
) {
    let mut dst_loc = D3D12_TEXTURE_COPY_LOCATION {
        pResource: ManuallyDrop::new(Some(dst_buf.clone())),
        Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
            PlacedFootprint: footprint,
        },
    };
    let mut src_loc = D3D12_TEXTURE_COPY_LOCATION {
        pResource: ManuallyDrop::new(Some(src.clone())),
        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
            SubresourceIndex: 0,
        },
    };
    let src_box = D3D12_BOX {
        left: 0,
        top: 0,
        front: 0,
        right: width.max(1),
        bottom: height.max(1),
        back: 1,
    };
    unsafe {
        cmd.CopyTextureRegion(&dst_loc, 0, 0, 0, &src_loc, Some(&src_box));
        ManuallyDrop::drop(&mut dst_loc.pResource);
        ManuallyDrop::drop(&mut src_loc.pResource);
    }
}

pub(crate) fn checked_rgba8_upload_layout(
    width: u32,
    height: u32,
    pixel_len: usize,
) -> Result<(u64, u32, u64), RenderError> {
    if width == 0 || height == 0 {
        return Err(surface_err("zero rgba8 upload dimensions"));
    }
    let row_bytes = u64::from(width) * 4;
    let align = u64::from(D3D12_TEXTURE_DATA_PITCH_ALIGNMENT);
    let row_pitch_u64 = row_bytes.div_ceil(align) * align;
    let row_pitch =
        u32::try_from(row_pitch_u64).map_err(|_| surface_err("rgba8 upload row pitch overflow"))?;
    if width > MAX_SURFACE_DIM || height > MAX_SURFACE_DIM {
        return Err(surface_err("rgba8 upload exceeds max surface dimension"));
    }
    let total = u64::from(row_pitch) * u64::from(height);
    let expected_len = row_bytes * u64::from(height);
    if (pixel_len as u64) != expected_len {
        return Err(surface_err("rgba8 upload buffer length mismatch"));
    }
    Ok((row_bytes, row_pitch, total))
}

pub(crate) struct FrameUploadArena {
    buf: TrackedResource,
    ptr: *mut u8,
    cap: u64,
    cursor: u64,
    realloc_count: u64,
}

unsafe impl Send for FrameUploadArena {}

impl FrameUploadArena {
    pub(crate) fn new(
        device: &ID3D12Device,
        tracker: &Arc<GpuMemoryTracker>,
        cap: u64,
    ) -> Result<Self, RenderError> {
        let cap = cap.max(INITIAL_UPLOAD_ARENA_BYTES);
        let (buf, ptr) = alloc_mapped_upload(device, tracker, cap, &mut map_write_only)?;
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
        device: &ID3D12Device,
        tracker: &Arc<GpuMemoryTracker>,
        retired: &mut Vec<TrackedResource>,
        align: u64,
        bytes: u64,
    ) -> Result<u64, RenderError> {
        tracker.maybe_fail("injected upload arena fault")?;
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
        let (next_buf, next_ptr) =
            alloc_mapped_upload(device, tracker, next_cap, &mut map_write_only)?;
        unsafe { self.buf.resource.Unmap(0, None) };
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
        device: &ID3D12Device,
        tracker: &Arc<GpuMemoryTracker>,
        retired: &mut Vec<TrackedResource>,
        align: u64,
        bytes: &[u8],
    ) -> Result<(ID3D12Resource, u64), RenderError> {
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
        Ok((self.buf.resource.clone(), off))
    }

    pub(crate) fn reserve_structured<T: Pod>(
        &mut self,
        device: &ID3D12Device,
        tracker: &Arc<GpuMemoryTracker>,
        retired: &mut Vec<TrackedResource>,
        count: usize,
    ) -> Result<(ID3D12Resource, u64, *mut T), RenderError> {
        let stride = size_of::<T>() as u64;
        let bytes = (count.max(1) as u64) * stride;
        let off = self.ensure_space(device, tracker, retired, stride, bytes)?;
        let typed = unsafe { self.ptr.add(off as usize).cast::<T>() };
        Ok((self.buf.resource.clone(), off / stride, typed))
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn alloc_rgba8_upload(
        &mut self,
        device: &ID3D12Device,
        tracker: &Arc<GpuMemoryTracker>,
        retired: &mut Vec<TrackedResource>,
        width: u32,
        height: u32,
        format: DXGI_FORMAT,
        pixels: &[u8],
    ) -> Result<(ID3D12Resource, D3D12_PLACED_SUBRESOURCE_FOOTPRINT), RenderError> {
        let (row_bytes, row_pitch, total) =
            checked_rgba8_upload_layout(width, height, pixels.len())?;
        let off = self.ensure_space(
            device,
            tracker,
            retired,
            u64::from(D3D12_TEXTURE_DATA_PLACEMENT_ALIGNMENT),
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
        let footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
            Offset: off,
            Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                Format: format,
                Width: width,
                Height: height,
                Depth: 1,
                RowPitch: row_pitch,
            },
        };
        Ok((self.buf.resource.clone(), footprint))
    }
}

impl Drop for FrameUploadArena {
    fn drop(&mut self) {
        unsafe { self.buf.resource.Unmap(0, None) };
    }
}

pub(crate) fn alloc_mapped_upload(
    device: &ID3D12Device,
    tracker: &Arc<GpuMemoryTracker>,
    cap: u64,
    map_fn: &mut dyn FnMut(&ID3D12Resource) -> Result<*mut u8, RenderError>,
) -> Result<(TrackedResource, *mut u8), RenderError> {
    let buf = create_committed_buffer(
        device,
        tracker,
        cap,
        D3D12_HEAP_TYPE_UPLOAD,
        D3D12_RESOURCE_STATE_GENERIC_READ,
    )?;
    let ptr = map_fn(&buf.resource)?;
    Ok((buf, ptr))
}

pub(crate) fn map_write_only_with(
    map_fn: &mut dyn FnMut(*mut *mut c_void) -> Result<(), RenderError>,
) -> Result<*mut u8, RenderError> {
    let mut ptr: *mut c_void = std::ptr::null_mut();
    map_fn(&mut ptr)?;
    Ok(ptr.cast::<u8>())
}

fn map_write_only(res: &ID3D12Resource) -> Result<*mut u8, RenderError> {
    let read_range = D3D12_RANGE { Begin: 0, End: 0 };
    map_write_only_with(&mut |ptr| {
        unsafe { res.Map(0, Some(&read_range), Some(ptr)) }.map_err(surface_err)
    })
}

pub(crate) struct DescriptorTable {
    srv_heap: ID3D12DescriptorHeap,
    rtv_heap: ID3D12DescriptorHeap,
    srv_stride: usize,
    rtv_stride: usize,
    srv_cpu_start: usize,
    rtv_cpu_start: usize,
    free_persistent_srv: Vec<u32>,
    retired_persistent_srv: VecDeque<(u64, u32)>,
    next_persistent_srv: u32,
    transient_srv_cursor: [u32; FRAME_RING_SLOTS],
    free_rtv: Vec<u32>,
    next_rtv: u32,
    lock_transient: bool,
}

impl DescriptorTable {
    pub(crate) fn new(device: &ID3D12Device) -> Result<Self, RenderError> {
        Self::new_with(
            device,
            &mut |desc| unsafe { device.CreateDescriptorHeap(desc) }.map_err(surface_err),
            &mut |desc| unsafe { device.CreateDescriptorHeap(desc) }.map_err(surface_err),
        )
    }

    pub(crate) fn new_with(
        device: &ID3D12Device,
        make_srv_heap: &mut dyn FnMut(
            &D3D12_DESCRIPTOR_HEAP_DESC,
        ) -> Result<ID3D12DescriptorHeap, RenderError>,
        make_rtv_heap: &mut dyn FnMut(
            &D3D12_DESCRIPTOR_HEAP_DESC,
        ) -> Result<ID3D12DescriptorHeap, RenderError>,
    ) -> Result<Self, RenderError> {
        let srv_heap = make_srv_heap(&D3D12_DESCRIPTOR_HEAP_DESC {
            Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
            NumDescriptors: TOTAL_SRV_CAPACITY,
            Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
            NodeMask: 0,
        })?;
        let rtv_heap = make_rtv_heap(&D3D12_DESCRIPTOR_HEAP_DESC {
            Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
            NumDescriptors: RTV_CAPACITY,
            Flags: D3D12_DESCRIPTOR_HEAP_FLAG_NONE,
            NodeMask: 0,
        })?;
        let srv_stride = unsafe {
            device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV)
        } as usize;
        let rtv_stride =
            unsafe { device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV) }
                as usize;
        let srv_cpu_start = unsafe { srv_heap.GetCPUDescriptorHandleForHeapStart() }.ptr;
        let rtv_cpu_start = unsafe { rtv_heap.GetCPUDescriptorHandleForHeapStart() }.ptr;
        Ok(Self {
            srv_heap,
            rtv_heap,
            srv_stride,
            rtv_stride,
            srv_cpu_start,
            rtv_cpu_start,
            free_persistent_srv: Vec::new(),
            retired_persistent_srv: VecDeque::new(),
            next_persistent_srv: 0,
            transient_srv_cursor: [0; FRAME_RING_SLOTS],
            free_rtv: Vec::new(),
            next_rtv: 0,
            lock_transient: false,
        })
    }

    #[cfg(test)]
    pub(crate) fn set_lock_transient(&mut self, lock: bool) {
        self.lock_transient = lock;
    }

    pub(crate) fn srv_heap(&self) -> &ID3D12DescriptorHeap {
        &self.srv_heap
    }

    pub(crate) fn srv_cpu(&self, index: u32) -> D3D12_CPU_DESCRIPTOR_HANDLE {
        D3D12_CPU_DESCRIPTOR_HANDLE {
            ptr: self.srv_cpu_start + index as usize * self.srv_stride,
        }
    }

    pub(crate) fn rtv_cpu(&self, index: u32) -> D3D12_CPU_DESCRIPTOR_HANDLE {
        debug_assert!(!self.rtv_heap.as_raw().is_null());
        D3D12_CPU_DESCRIPTOR_HANDLE {
            ptr: self.rtv_cpu_start + index as usize * self.rtv_stride,
        }
    }

    pub(crate) fn alloc_persistent_srv(
        &mut self,
        completed_fence: u64,
    ) -> Result<u32, RenderError> {
        if let Some(idx) = self.free_persistent_srv.pop() {
            return Ok(idx);
        }
        self.recycle_retired_srvs(completed_fence);
        if let Some(idx) = self.free_persistent_srv.pop() {
            return Ok(idx);
        }
        if self.next_persistent_srv < PERSISTENT_SRV_CAPACITY {
            let idx = self.next_persistent_srv;
            self.next_persistent_srv += 1;
            return Ok(idx);
        }
        Err(surface_err("persistent SRV heap exhausted"))
    }

    pub(crate) fn defer_free_persistent_srv(&mut self, index: u32, fence_value: u64) {
        self.retired_persistent_srv.push_back((fence_value, index));
    }

    pub(crate) fn recycle_retired_srvs(&mut self, completed_fence: u64) {
        while let Some(&(fv, idx)) = self.retired_persistent_srv.front() {
            if fv <= completed_fence {
                self.retired_persistent_srv.pop_front();
                self.free_persistent_srv.push(idx);
            } else {
                break;
            }
        }
    }

    pub(crate) fn reset_transient_srv(&mut self, frame_slot: usize) {
        if self.lock_transient {
            return;
        }
        self.transient_srv_cursor[frame_slot] = 0;
    }

    pub(crate) fn alloc_transient_srv(&mut self, frame_slot: usize) -> Result<u32, RenderError> {
        let off = self.transient_srv_cursor[frame_slot];
        if off >= TRANSIENT_SRV_PER_FRAME {
            return Err(surface_err("transient SRV heap exhausted"));
        }
        self.transient_srv_cursor[frame_slot] = off + 1;
        Ok(PERSISTENT_SRV_CAPACITY + frame_slot as u32 * TRANSIENT_SRV_PER_FRAME + off)
    }

    pub(crate) fn alloc_rtv(&mut self) -> Result<u32, RenderError> {
        if let Some(idx) = self.free_rtv.pop() {
            return Ok(idx);
        }
        let idx = self.next_rtv;
        if idx >= RTV_CAPACITY {
            return Err(surface_err("RTV heap exhausted"));
        }
        self.next_rtv += 1;
        Ok(idx)
    }

    pub(crate) fn free_rtv(&mut self, index: u32) {
        self.free_rtv.push(index);
    }

    pub(crate) fn write_structured_srv(
        &self,
        device: &ID3D12Device,
        slot: u32,
        resource: &ID3D12Resource,
        first_element: u64,
        num_elements: u32,
        stride: u32,
    ) {
        let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
            Format: DXGI_FORMAT_UNKNOWN,
            ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
            Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
            Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                Buffer: D3D12_BUFFER_SRV {
                    FirstElement: first_element,
                    NumElements: num_elements.max(1),
                    StructureByteStride: stride,
                    Flags: D3D12_BUFFER_SRV_FLAG_NONE,
                },
            },
        };
        unsafe {
            device.CreateShaderResourceView(resource, Some(&desc), self.srv_cpu(slot));
        }
    }

    pub(crate) fn write_tex2d_srv(
        &self,
        device: &ID3D12Device,
        slot: u32,
        resource: &ID3D12Resource,
        format: DXGI_FORMAT,
    ) {
        let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
            Format: format,
            ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
            Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
            Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                Texture2D: D3D12_TEX2D_SRV {
                    MostDetailedMip: 0,
                    MipLevels: 1,
                    PlaneSlice: 0,
                    ResourceMinLODClamp: 0.0,
                },
            },
        };
        unsafe {
            device.CreateShaderResourceView(resource, Some(&desc), self.srv_cpu(slot));
        }
    }

    pub(crate) fn write_rtv(
        &self,
        device: &ID3D12Device,
        slot: u32,
        resource: &ID3D12Resource,
        format: DXGI_FORMAT,
    ) {
        let desc = D3D12_RENDER_TARGET_VIEW_DESC {
            Format: format,
            ViewDimension: D3D12_RTV_DIMENSION_TEXTURE2D,
            ..Default::default()
        };
        unsafe {
            device.CreateRenderTargetView(resource, Some(&desc), self.rtv_cpu(slot));
        }
    }
}

pub(crate) struct DefaultBuffer {
    pub buf: TrackedResource,
    pub cap_bytes: u64,
    pub state: D3D12_RESOURCE_STATES,
    pub srv_slot: Option<u32>,
    pub stride: u32,
    pub read_state: D3D12_RESOURCE_STATES,
}

impl DefaultBuffer {
    pub(crate) fn new(
        device: &ID3D12Device,
        tracker: &Arc<GpuMemoryTracker>,
        descriptors: &mut DescriptorTable,
        min_bytes: u64,
        stride: u32,
        with_srv: bool,
        read_state: D3D12_RESOURCE_STATES,
    ) -> Result<Self, RenderError> {
        let cap_bytes = min_bytes.max(stride.max(64) as u64).next_power_of_two();
        let buf = create_committed_buffer(
            device,
            tracker,
            cap_bytes,
            D3D12_HEAP_TYPE_DEFAULT,
            D3D12_RESOURCE_STATE_COMMON,
        )?;
        let srv_slot = if with_srv {
            let slot = descriptors.alloc_persistent_srv(0)?;
            descriptors.write_structured_srv(
                device,
                slot,
                &buf.resource,
                0,
                (cap_bytes / stride.max(1) as u64).max(1) as u32,
                stride,
            );
            Some(slot)
        } else {
            None
        };
        Ok(Self {
            buf,
            cap_bytes,
            state: D3D12_RESOURCE_STATE_COMMON,
            srv_slot,
            stride,
            read_state,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn upload_bytes(
        &mut self,
        device: &ID3D12Device,
        tracker: &Arc<GpuMemoryTracker>,
        descriptors: &mut DescriptorTable,
        cmd: &ID3D12GraphicsCommandList,
        arena: &mut FrameUploadArena,
        retired: &mut Vec<TrackedResource>,
        pending_fence: u64,
        completed_fence: u64,
        bytes: &[u8],
    ) -> Result<(), RenderError> {
        if bytes.is_empty() {
            return Ok(());
        }
        let len = bytes.len() as u64;
        if len > self.cap_bytes {
            let next_cap = len.next_power_of_two();
            let next_buf = create_committed_buffer(
                device,
                tracker,
                next_cap,
                D3D12_HEAP_TYPE_DEFAULT,
                D3D12_RESOURCE_STATE_COMMON,
            )?;
            if let Some(old_slot) = self.srv_slot {
                let new_slot = descriptors.alloc_persistent_srv(completed_fence)?;
                descriptors.write_structured_srv(
                    device,
                    new_slot,
                    &next_buf.resource,
                    0,
                    (next_cap / self.stride.max(1) as u64).max(1) as u32,
                    self.stride,
                );
                descriptors.defer_free_persistent_srv(old_slot, pending_fence);
                self.srv_slot = Some(new_slot);
            }
            let old = std::mem::replace(&mut self.buf, next_buf);
            retired.push(old);
            self.cap_bytes = next_cap;
            self.state = D3D12_RESOURCE_STATE_COMMON;
        }
        let (src, src_off) = arena.write_bytes(device, tracker, retired, 16, bytes)?;
        transition_resource(
            cmd,
            &self.buf.resource,
            self.state,
            D3D12_RESOURCE_STATE_COPY_DEST,
        );
        unsafe {
            cmd.CopyBufferRegion(&self.buf.resource, 0, &src, src_off, len);
        }
        transition_resource(
            cmd,
            &self.buf.resource,
            D3D12_RESOURCE_STATE_COPY_DEST,
            self.read_state,
        );
        self.state = self.read_state;
        Ok(())
    }
}

pub(crate) struct SceneGpuBuffers {
    pub clips: DefaultBuffer,
    pub quads: DefaultBuffer,
    pub tex_quads: DefaultBuffer,
    pub chart_vb: DefaultBuffer,
    pub chart_ib: DefaultBuffer,
    pub chart_metas: DefaultBuffer,
    pub chart_glows: DefaultBuffer,
    pub brand_loaders: DefaultBuffer,
}

impl SceneGpuBuffers {
    pub(crate) fn new(
        device: &ID3D12Device,
        tracker: &Arc<GpuMemoryTracker>,
        descriptors: &mut DescriptorTable,
    ) -> Result<Self, RenderError> {
        let srv_state = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE
            | D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE;
        let specs = [
            (
                64 * size_of::<crate::scene::GpuClipEntry>() as u64,
                size_of::<crate::scene::GpuClipEntry>() as u32,
                true,
                srv_state,
            ),
            (
                256 * size_of::<crate::scene::EffectQuad>() as u64,
                size_of::<crate::scene::EffectQuad>() as u32,
                true,
                srv_state,
            ),
            (
                1024 * size_of::<crate::scene::TexQuad>() as u64,
                size_of::<crate::scene::TexQuad>() as u32,
                true,
                srv_state,
            ),
            (
                256 * size_of::<crate::chart::GpuChartVertex>() as u64,
                size_of::<crate::chart::GpuChartVertex>() as u32,
                false,
                D3D12_RESOURCE_STATE_VERTEX_AND_CONSTANT_BUFFER,
            ),
            (512 * 4, 4, false, D3D12_RESOURCE_STATE_INDEX_BUFFER),
            (16 * 16, 16, true, srv_state),
            (
                16 * size_of::<crate::chart::GpuChartGlow>() as u64,
                size_of::<crate::chart::GpuChartGlow>() as u32,
                true,
                srv_state,
            ),
            (
                16 * size_of::<crate::scene::GpuBrandLoader>() as u64,
                size_of::<crate::scene::GpuBrandLoader>() as u32,
                true,
                srv_state,
            ),
        ];
        let mut bufs = Vec::with_capacity(specs.len());
        for (min_bytes, stride, with_srv, read_state) in specs {
            bufs.push(DefaultBuffer::new(
                device,
                tracker,
                descriptors,
                min_bytes,
                stride,
                with_srv,
                read_state,
            )?);
        }
        let mut iter = bufs.into_iter();
        let mut next = || iter.next().expect("scene buffer");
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
    allocator: ID3D12CommandAllocator,
    fence_value: u64,
    pub upload: FrameUploadArena,
    pub retired: Vec<TrackedResource>,
}

pub(crate) fn create_direct_cmd_list_with(
    make_cl: &mut dyn FnMut() -> Result<ID3D12GraphicsCommandList, RenderError>,
    close_cl: &mut dyn FnMut(&ID3D12GraphicsCommandList) -> Result<(), RenderError>,
) -> Result<ID3D12GraphicsCommandList, RenderError> {
    let cmd = make_cl()?;
    close_cl(&cmd)?;
    Ok(cmd)
}

pub(crate) fn create_query_heap_with(
    make_qh: &mut dyn FnMut(&mut Option<ID3D12QueryHeap>) -> Result<(), RenderError>,
) -> Result<ID3D12QueryHeap, RenderError> {
    let mut qh: Option<ID3D12QueryHeap> = None;
    make_qh(&mut qh)?;
    require_com(qh, "missing timestamp query heap")
}

pub(crate) fn create_query_readback_with(
    make_rb: &mut dyn FnMut() -> Result<TrackedResource, RenderError>,
    map_rb: &mut dyn FnMut(&ID3D12Resource) -> Result<*mut c_void, RenderError>,
) -> Result<(TrackedResource, *mut u64), RenderError> {
    let rb = make_rb()?;
    let qptr = map_rb(&rb.resource)?;
    Ok((rb, qptr.cast::<u64>()))
}

pub(crate) struct FrameRing {
    pub slots: [FrameSlot; FRAME_RING_SLOTS],
    pub cmd_list: ID3D12GraphicsCommandList,
    fence: ID3D12Fence,
    fence_event: HANDLE,
    next_fence: u64,
    current_slot: usize,
    max_observed_in_flight: usize,
    query_heap: ID3D12QueryHeap,
    query_readback: TrackedResource,
    query_ptr: *const u64,
    last_gpu_time_us: f64,
    fail_begin: bool,
    fail_submit: bool,
}

unsafe impl Send for FrameRing {}

impl FrameRing {
    pub(crate) fn new(
        device: &ID3D12Device,
        tracker: &Arc<GpuMemoryTracker>,
    ) -> Result<Self, RenderError> {
        Self::new_with(
            device,
            tracker,
            &mut || {
                unsafe { device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT) }
                    .map_err(surface_err)
            },
            &mut |alloc| {
                create_direct_cmd_list_with(
                    &mut || {
                        unsafe {
                            device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, alloc, None)
                        }
                        .map_err(surface_err)
                    },
                    &mut |cmd| unsafe { cmd.Close() }.map_err(surface_err),
                )
            },
            &mut || unsafe { device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.map_err(surface_err),
            &mut || unsafe { CreateEventW(None, false, false, None) }.map_err(surface_err),
            &mut || {
                create_query_heap_with(&mut |qh| {
                    unsafe {
                        device.CreateQueryHeap(
                            &D3D12_QUERY_HEAP_DESC {
                                Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP,
                                Count: (FRAME_RING_SLOTS * 2) as u32,
                                NodeMask: 0,
                            },
                            qh,
                        )
                    }
                    .map_err(surface_err)
                })
            },
            &mut || {
                create_query_readback_with(
                    &mut || {
                        create_committed_buffer(
                            device,
                            tracker,
                            256,
                            D3D12_HEAP_TYPE_READBACK,
                            D3D12_RESOURCE_STATE_COPY_DEST,
                        )
                    },
                    &mut |res| {
                        let mut qptr: *mut c_void = std::ptr::null_mut();
                        unsafe { res.Map(0, None, Some(&mut qptr)) }
                            .map_err(surface_err)
                            .map(|()| qptr)
                    },
                )
            },
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new_with(
        device: &ID3D12Device,
        tracker: &Arc<GpuMemoryTracker>,
        make_allocator: &mut dyn FnMut() -> Result<ID3D12CommandAllocator, RenderError>,
        make_cmd_list: &mut dyn FnMut(
            &ID3D12CommandAllocator,
        ) -> Result<ID3D12GraphicsCommandList, RenderError>,
        make_fence: &mut dyn FnMut() -> Result<ID3D12Fence, RenderError>,
        make_event: &mut dyn FnMut() -> Result<HANDLE, RenderError>,
        make_query_heap: &mut dyn FnMut() -> Result<ID3D12QueryHeap, RenderError>,
        make_query_readback: &mut dyn FnMut() -> Result<(TrackedResource, *mut u64), RenderError>,
    ) -> Result<Self, RenderError> {
        let mut slot_vec = Vec::with_capacity(FRAME_RING_SLOTS);
        for _ in 0..FRAME_RING_SLOTS {
            let allocator = make_allocator()?;
            let upload = FrameUploadArena::new(device, tracker, INITIAL_UPLOAD_ARENA_BYTES)?;
            slot_vec.push(FrameSlot {
                allocator,
                fence_value: 0,
                upload,
                retired: Vec::new(),
            });
        }
        let mut iter = slot_vec.into_iter();
        let slots: [FrameSlot; FRAME_RING_SLOTS] =
            std::array::from_fn(|_| iter.next().expect("frame slots"));
        let cmd_list = make_cmd_list(&slots[0].allocator)?;
        let fence = make_fence()?;
        let fence_event = make_event()?;
        let query_heap = match make_query_heap() {
            Ok(qh) => qh,
            Err(e) => {
                unsafe {
                    let _ = CloseHandle(fence_event);
                }
                return Err(e);
            }
        };
        let (query_readback, query_ptr) = match make_query_readback() {
            Ok(rb) => rb,
            Err(e) => {
                unsafe {
                    let _ = CloseHandle(fence_event);
                }
                return Err(e);
            }
        };
        Ok(Self {
            slots,
            cmd_list,
            fence,
            fence_event,
            next_fence: 1,
            current_slot: 0,
            max_observed_in_flight: 0,
            query_heap,
            query_readback,
            query_ptr: query_ptr.cast_const(),
            last_gpu_time_us: 0.0,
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
        self.last_gpu_time_us
    }

    pub(crate) fn upload_arena_realloc_count(&self) -> u64 {
        self.slots.iter().map(|s| s.upload.realloc_count()).sum()
    }

    pub(crate) fn pending_submit_fence(&self) -> u64 {
        self.next_fence
    }

    pub(crate) fn completed_fence(&self) -> u64 {
        unsafe { self.fence.GetCompletedValue() }
    }

    fn wait_for_fence(&self, target: u64) {
        if target == 0 {
            return;
        }
        unsafe {
            if self.fence.GetCompletedValue() < target
                && self
                    .fence
                    .SetEventOnCompletion(target, self.fence_event)
                    .is_ok()
            {
                WaitForSingleObject(self.fence_event, INFINITE);
            }
        }
    }

    fn read_slot_gpu_time(&mut self, slot: usize, timestamp_freq: u64) {
        if self.slots[slot].fence_value == 0 || timestamp_freq == 0 {
            return;
        }
        unsafe {
            let t0 = *self.query_ptr.add(slot * 2);
            let t1 = *self.query_ptr.add(slot * 2 + 1);
            let dt = t1.saturating_sub(t0);
            self.last_gpu_time_us = (dt as f64 / timestamp_freq as f64) * 1_000_000.0;
        }
    }

    pub(crate) fn begin_frame(
        &mut self,
        descriptors: &mut DescriptorTable,
        timestamp_freq: u64,
    ) -> Result<usize, RenderError> {
        let slot = self.current_slot;
        let fv = self.slots[slot].fence_value;
        self.wait_for_fence(fv);
        self.read_slot_gpu_time(slot, timestamp_freq);
        descriptors.recycle_retired_srvs(self.completed_fence());
        self.slots[slot].retired.clear();
        self.slots[slot].upload.reset();
        let alloc = &self.slots[slot].allocator;
        let cmd_list = &self.cmd_list;
        let fail_begin = self.fail_begin;
        begin_frame_reset_with(
            &mut || {
                if fail_begin {
                    return Err(surface_err("injected begin fault"));
                }
                unsafe { alloc.Reset() }.map_err(surface_err)
            },
            &mut || unsafe { cmd_list.Reset(alloc, None) }.map_err(surface_err),
        )?;
        unsafe {
            self.cmd_list.EndQuery(
                &self.query_heap,
                D3D12_QUERY_TYPE_TIMESTAMP,
                (slot * 2) as u32,
            );
        }
        Ok(slot)
    }

    pub(crate) fn end_and_submit(
        &mut self,
        queue: &ID3D12CommandQueue,
    ) -> Result<u64, RenderError> {
        let slot = self.current_slot;
        let base_q = (slot * 2) as u32;
        unsafe {
            self.cmd_list
                .EndQuery(&self.query_heap, D3D12_QUERY_TYPE_TIMESTAMP, base_q + 1);
            self.cmd_list.ResolveQueryData(
                &self.query_heap,
                D3D12_QUERY_TYPE_TIMESTAMP,
                base_q,
                2,
                &self.query_readback.resource,
                (slot * 16) as u64,
            );
        }
        let fv = self.next_fence;
        let cmd_list = &self.cmd_list;
        let fence = &self.fence;
        let fail_submit = self.fail_submit;
        submit_cmd_list_with(
            &mut || unsafe { cmd_list.Close() }.map_err(surface_err),
            &mut || {
                if fail_submit {
                    return Err(surface_err("injected submit fault"));
                }
                let cl: &ID3D12CommandList = cmd_list.into();
                unsafe {
                    queue.ExecuteCommandLists(&[Some(cl.clone())]);
                    queue.Signal(fence, fv).map_err(surface_err)
                }
            },
        )?;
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

    fn drain_internal(&mut self, timestamp_freq: u64) {
        let max_fv = self.slots.iter().map(|s| s.fence_value).max().unwrap_or(0);
        self.wait_for_fence(max_fv);
        let last_slot = (self.current_slot + FRAME_RING_SLOTS - 1) % FRAME_RING_SLOTS;
        self.read_slot_gpu_time(last_slot, timestamp_freq);
        for slot in &mut self.slots {
            slot.retired.clear();
        }
    }

    pub(crate) fn drain(&mut self, descriptors: &mut DescriptorTable, timestamp_freq: u64) {
        self.drain_internal(timestamp_freq);
        descriptors.recycle_retired_srvs(self.completed_fence());
    }
}

pub(crate) fn begin_frame_reset_with(
    reset_alloc: &mut dyn FnMut() -> Result<(), RenderError>,
    reset_cmd: &mut dyn FnMut() -> Result<(), RenderError>,
) -> Result<(), RenderError> {
    reset_alloc()?;
    reset_cmd()
}

pub(crate) fn submit_cmd_list_with(
    close_cmd: &mut dyn FnMut() -> Result<(), RenderError>,
    exec_and_signal: &mut dyn FnMut() -> Result<(), RenderError>,
) -> Result<(), RenderError> {
    close_cmd()?;
    exec_and_signal()
}

impl Drop for FrameRing {
    fn drop(&mut self) {
        let max_fv = self.slots.iter().map(|s| s.fence_value).max().unwrap_or(0);
        self.wait_for_fence(max_fv);
        unsafe {
            self.query_readback.resource.Unmap(0, None);
            let _ = CloseHandle(self.fence_event);
        }
    }
}

pub(crate) fn fallback_rgba8_format() -> DXGI_FORMAT {
    DXGI_FORMAT_R8G8B8A8_UNORM
}
