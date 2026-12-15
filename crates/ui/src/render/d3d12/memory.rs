use std::{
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

use crate::render::capacity::MAX_IN_FLIGHT_FRAMES;

pub(crate) const FRAME_RING_SLOTS: usize = MAX_IN_FLIGHT_FRAMES;
pub(crate) const INITIAL_UPLOAD_ARENA_BYTES: u64 = 2 * 1024 * 1024;
pub(crate) const PERSISTENT_SRV_CAPACITY: u32 = 1536;
pub(crate) const TRANSIENT_SRV_PER_FRAME: u32 = 768;
pub(crate) const TOTAL_SRV_CAPACITY: u32 =
    PERSISTENT_SRV_CAPACITY + TRANSIENT_SRV_PER_FRAME * FRAME_RING_SLOTS as u32;
pub(crate) const RTV_CAPACITY: u32 = 256;

#[derive(Default)]
pub(crate) struct GpuMemoryTracker {
    committed_bytes: AtomicU64,
    alloc_count: AtomicU64,
}

impl GpuMemoryTracker {
    pub(crate) fn committed_bytes(&self) -> u64 {
        self.committed_bytes.load(Ordering::Relaxed)
    }

    pub(crate) fn alloc_count(&self) -> u64 {
        self.alloc_count.load(Ordering::Relaxed)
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

impl Drop for TrackedResource {
    fn drop(&mut self) {
        self.tracker.record_free(self.bytes);
    }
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

pub(crate) fn create_committed_buffer(
    device: &ID3D12Device,
    tracker: &Arc<GpuMemoryTracker>,
    size: u64,
    heap_type: D3D12_HEAP_TYPE,
    initial_state: D3D12_RESOURCE_STATES,
) -> TrackedResource {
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
    let mut res: Option<ID3D12Resource> = None;
    unsafe {
        device
            .CreateCommittedResource(
                &props,
                D3D12_HEAP_FLAG_NONE,
                &desc,
                initial_state,
                None,
                &mut res,
            )
            .expect("create committed buffer");
    }
    tracker.record_alloc(bytes);
    TrackedResource {
        resource: res.expect("committed buffer resource"),
        bytes,
        tracker: Arc::clone(tracker),
    }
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
) -> TrackedResource {
    let (w, h) = (width.max(1), height.max(1));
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
    let mut res: Option<ID3D12Resource> = None;
    unsafe {
        device
            .CreateCommittedResource(
                &props,
                D3D12_HEAP_FLAG_NONE,
                &desc,
                initial_state,
                clear_ptr,
                &mut res,
            )
            .expect("create committed texture2d");
    }
    let bytes = (w as u64).saturating_mul(h as u64).saturating_mul(4);
    tracker.record_alloc(bytes);
    TrackedResource {
        resource: res.expect("committed texture2d resource"),
        bytes,
        tracker: Arc::clone(tracker),
    }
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

pub(crate) struct FrameUploadArena {
    buf: TrackedResource,
    ptr: *mut u8,
    cap: u64,
    cursor: u64,
}

unsafe impl Send for FrameUploadArena {}

impl FrameUploadArena {
    pub(crate) fn new(device: &ID3D12Device, tracker: &Arc<GpuMemoryTracker>, cap: u64) -> Self {
        let cap = cap.max(INITIAL_UPLOAD_ARENA_BYTES);
        let buf = create_committed_buffer(
            device,
            tracker,
            cap,
            D3D12_HEAP_TYPE_UPLOAD,
            D3D12_RESOURCE_STATE_GENERIC_READ,
        );
        let ptr = map_write_only(&buf.resource);
        Self {
            buf,
            ptr,
            cap,
            cursor: 0,
        }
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
    ) -> u64 {
        let align = align.max(1);
        let off = self.cursor.div_ceil(align) * align;
        if off.saturating_add(bytes) <= self.cap {
            self.cursor = off + bytes;
            return off;
        }
        let next_cap = bytes.max(self.cap.saturating_mul(2)).next_power_of_two();
        let next_buf = create_committed_buffer(
            device,
            tracker,
            next_cap,
            D3D12_HEAP_TYPE_UPLOAD,
            D3D12_RESOURCE_STATE_GENERIC_READ,
        );
        let next_ptr = map_write_only(&next_buf.resource);
        unsafe { self.buf.resource.Unmap(0, None) };
        let old = std::mem::replace(&mut self.buf, next_buf);
        retired.push(old);
        self.ptr = next_ptr;
        self.cap = next_cap;
        self.cursor = bytes;
        0
    }

    pub(crate) fn write_bytes(
        &mut self,
        device: &ID3D12Device,
        tracker: &Arc<GpuMemoryTracker>,
        retired: &mut Vec<TrackedResource>,
        align: u64,
        bytes: &[u8],
    ) -> (ID3D12Resource, u64) {
        let len = bytes.len() as u64;
        let off = self.ensure_space(device, tracker, retired, align, len.max(1));
        if !bytes.is_empty() {
            unsafe {
                std::ptr::copy_nonoverlapping(
                    bytes.as_ptr(),
                    self.ptr.add(off as usize),
                    bytes.len(),
                );
            }
        }
        (self.buf.resource.clone(), off)
    }

    pub(crate) fn alloc_structured<T: Pod>(
        &mut self,
        device: &ID3D12Device,
        tracker: &Arc<GpuMemoryTracker>,
        retired: &mut Vec<TrackedResource>,
        slice: &[T],
    ) -> (ID3D12Resource, u64, u32) {
        let stride = size_of::<T>() as u64;
        let raw = bytemuck::cast_slice(slice);
        let (res, off) = self.write_bytes(device, tracker, retired, stride, raw);
        (res, off / stride, slice.len() as u32)
    }

    pub(crate) fn reserve_structured<T: Pod>(
        &mut self,
        device: &ID3D12Device,
        tracker: &Arc<GpuMemoryTracker>,
        retired: &mut Vec<TrackedResource>,
        count: usize,
    ) -> (ID3D12Resource, u64, *mut T) {
        let stride = size_of::<T>() as u64;
        let bytes = (count.max(1) as u64) * stride;
        let off = self.ensure_space(device, tracker, retired, stride, bytes);
        let typed = unsafe { self.ptr.add(off as usize).cast::<T>() };
        (self.buf.resource.clone(), off / stride, typed)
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
    ) -> (ID3D12Resource, D3D12_PLACED_SUBRESOURCE_FOOTPRINT) {
        let (w, h) = (width.max(1), height.max(1));
        let unpadded = w * 4;
        let row_pitch = unpadded.div_ceil(D3D12_TEXTURE_DATA_PITCH_ALIGNMENT)
            * D3D12_TEXTURE_DATA_PITCH_ALIGNMENT;
        let total = row_pitch as u64 * h as u64;
        let off = self.ensure_space(
            device,
            tracker,
            retired,
            D3D12_TEXTURE_DATA_PLACEMENT_ALIGNMENT as u64,
            total,
        );
        let (u, p) = (unpadded as usize, row_pitch as usize);
        unsafe {
            let dst_base = self.ptr.add(off as usize);
            for row in 0..h as usize {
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
                Width: w,
                Height: h,
                Depth: 1,
                RowPitch: row_pitch,
            },
        };
        (self.buf.resource.clone(), footprint)
    }
}

impl Drop for FrameUploadArena {
    fn drop(&mut self) {
        unsafe { self.buf.resource.Unmap(0, None) };
    }
}

fn map_write_only(res: &ID3D12Resource) -> *mut u8 {
    let read_range = D3D12_RANGE { Begin: 0, End: 0 };
    let mut ptr: *mut c_void = std::ptr::null_mut();
    unsafe {
        res.Map(0, Some(&read_range), Some(&mut ptr))
            .expect("map upload buffer");
    }
    ptr.cast::<u8>()
}

pub(crate) struct DescriptorTable {
    srv_heap: ID3D12DescriptorHeap,
    rtv_heap: ID3D12DescriptorHeap,
    srv_stride: usize,
    rtv_stride: usize,
    srv_cpu_start: usize,
    rtv_cpu_start: usize,
    free_persistent_srv: Vec<u32>,
    next_persistent_srv: u32,
    transient_srv_cursor: [u32; FRAME_RING_SLOTS],
    free_rtv: Vec<u32>,
    next_rtv: u32,
}

impl DescriptorTable {
    pub(crate) fn new(device: &ID3D12Device) -> Self {
        let srv_heap: ID3D12DescriptorHeap = unsafe {
            device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: TOTAL_SRV_CAPACITY,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })
                .expect("create shader-visible srv heap")
        };
        let rtv_heap: ID3D12DescriptorHeap = unsafe {
            device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
                    NumDescriptors: RTV_CAPACITY,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_NONE,
                    NodeMask: 0,
                })
                .expect("create rtv heap")
        };
        let srv_stride = unsafe {
            device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV)
        } as usize;
        let rtv_stride =
            unsafe { device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV) }
                as usize;
        let srv_cpu_start = unsafe { srv_heap.GetCPUDescriptorHandleForHeapStart() }.ptr;
        let rtv_cpu_start = unsafe { rtv_heap.GetCPUDescriptorHandleForHeapStart() }.ptr;
        Self {
            srv_heap,
            rtv_heap,
            srv_stride,
            rtv_stride,
            srv_cpu_start,
            rtv_cpu_start,
            free_persistent_srv: Vec::new(),
            next_persistent_srv: 0,
            transient_srv_cursor: [0; FRAME_RING_SLOTS],
            free_rtv: Vec::new(),
            next_rtv: 0,
        }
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

    pub(crate) fn alloc_persistent_srv(&mut self) -> u32 {
        if let Some(idx) = self.free_persistent_srv.pop() {
            return idx;
        }
        let idx = self.next_persistent_srv;
        assert!(
            idx < PERSISTENT_SRV_CAPACITY,
            "persistent SRV heap exhausted"
        );
        self.next_persistent_srv += 1;
        idx
    }

    pub(crate) fn free_persistent_srv(&mut self, index: u32) {
        self.free_persistent_srv.push(index);
    }

    pub(crate) fn reset_transient_srv(&mut self, frame_slot: usize) {
        self.transient_srv_cursor[frame_slot] = 0;
    }

    pub(crate) fn alloc_transient_srv(&mut self, frame_slot: usize) -> u32 {
        let off = self.transient_srv_cursor[frame_slot];
        assert!(
            off < TRANSIENT_SRV_PER_FRAME,
            "transient SRV heap exhausted"
        );
        self.transient_srv_cursor[frame_slot] = off + 1;
        PERSISTENT_SRV_CAPACITY + frame_slot as u32 * TRANSIENT_SRV_PER_FRAME + off
    }

    pub(crate) fn alloc_rtv(&mut self) -> u32 {
        if let Some(idx) = self.free_rtv.pop() {
            return idx;
        }
        let idx = self.next_rtv;
        assert!(idx < RTV_CAPACITY, "RTV heap exhausted");
        self.next_rtv += 1;
        idx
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
    ) -> Self {
        let cap_bytes = min_bytes.max(stride.max(64) as u64).next_power_of_two();
        let buf = create_committed_buffer(
            device,
            tracker,
            cap_bytes,
            D3D12_HEAP_TYPE_DEFAULT,
            D3D12_RESOURCE_STATE_COMMON,
        );
        let srv_slot = with_srv.then(|| {
            let slot = descriptors.alloc_persistent_srv();
            descriptors.write_structured_srv(
                device,
                slot,
                &buf.resource,
                0,
                (cap_bytes / stride.max(1) as u64).max(1) as u32,
                stride,
            );
            slot
        });
        Self {
            buf,
            cap_bytes,
            state: D3D12_RESOURCE_STATE_COMMON,
            srv_slot,
            stride,
            read_state,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn upload_bytes(
        &mut self,
        device: &ID3D12Device,
        tracker: &Arc<GpuMemoryTracker>,
        descriptors: &DescriptorTable,
        cmd: &ID3D12GraphicsCommandList,
        arena: &mut FrameUploadArena,
        retired: &mut Vec<TrackedResource>,
        bytes: &[u8],
    ) {
        if bytes.is_empty() {
            return;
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
            );
            let old = std::mem::replace(&mut self.buf, next_buf);
            retired.push(old);
            self.cap_bytes = next_cap;
            self.state = D3D12_RESOURCE_STATE_COMMON;
            if let Some(slot) = self.srv_slot {
                descriptors.write_structured_srv(
                    device,
                    slot,
                    &self.buf.resource,
                    0,
                    (next_cap / self.stride.max(1) as u64).max(1) as u32,
                    self.stride,
                );
            }
        }
        let (src, src_off) = arena.write_bytes(device, tracker, retired, 16, bytes);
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
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn upload_slice<T: Pod + Default>(
        &mut self,
        device: &ID3D12Device,
        tracker: &Arc<GpuMemoryTracker>,
        descriptors: &DescriptorTable,
        cmd: &ID3D12GraphicsCommandList,
        arena: &mut FrameUploadArena,
        retired: &mut Vec<TrackedResource>,
        slice: &[T],
    ) {
        let fb = [T::default()];
        let data = if slice.is_empty() { &fb } else { slice };
        self.upload_bytes(
            device,
            tracker,
            descriptors,
            cmd,
            arena,
            retired,
            bytemuck::cast_slice(data),
        );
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
}

impl SceneGpuBuffers {
    pub(crate) fn new(
        device: &ID3D12Device,
        tracker: &Arc<GpuMemoryTracker>,
        descriptors: &mut DescriptorTable,
    ) -> Self {
        let srv_state = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE
            | D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE;
        Self {
            clips: DefaultBuffer::new(
                device,
                tracker,
                descriptors,
                64 * size_of::<crate::scene::GpuClipEntry>() as u64,
                size_of::<crate::scene::GpuClipEntry>() as u32,
                true,
                srv_state,
            ),
            quads: DefaultBuffer::new(
                device,
                tracker,
                descriptors,
                256 * size_of::<crate::scene::EffectQuad>() as u64,
                size_of::<crate::scene::EffectQuad>() as u32,
                true,
                srv_state,
            ),
            tex_quads: DefaultBuffer::new(
                device,
                tracker,
                descriptors,
                1024 * size_of::<crate::scene::TexQuad>() as u64,
                size_of::<crate::scene::TexQuad>() as u32,
                true,
                srv_state,
            ),
            chart_vb: DefaultBuffer::new(
                device,
                tracker,
                descriptors,
                256 * size_of::<crate::chart::GpuChartVertex>() as u64,
                size_of::<crate::chart::GpuChartVertex>() as u32,
                false,
                D3D12_RESOURCE_STATE_VERTEX_AND_CONSTANT_BUFFER,
            ),
            chart_ib: DefaultBuffer::new(
                device,
                tracker,
                descriptors,
                512 * 4,
                4,
                false,
                D3D12_RESOURCE_STATE_INDEX_BUFFER,
            ),
            chart_metas: DefaultBuffer::new(
                device,
                tracker,
                descriptors,
                16 * 16,
                16,
                true,
                srv_state,
            ),
            chart_glows: DefaultBuffer::new(
                device,
                tracker,
                descriptors,
                16 * size_of::<crate::chart::GpuChartGlow>() as u64,
                size_of::<crate::chart::GpuChartGlow>() as u32,
                true,
                srv_state,
            ),
        }
    }
}

pub(crate) struct FrameSlot {
    allocator: ID3D12CommandAllocator,
    fence_value: u64,
    pub upload: FrameUploadArena,
    pub retired: Vec<TrackedResource>,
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
}

unsafe impl Send for FrameRing {}

impl FrameRing {
    pub(crate) fn new(device: &ID3D12Device, tracker: &Arc<GpuMemoryTracker>) -> Self {
        let slots = std::array::from_fn(|_| {
            let allocator: ID3D12CommandAllocator = unsafe {
                device
                    .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
                    .expect("create command allocator")
            };
            FrameSlot {
                allocator,
                fence_value: 0,
                upload: FrameUploadArena::new(device, tracker, INITIAL_UPLOAD_ARENA_BYTES),
                retired: Vec::new(),
            }
        });
        let cmd_list: ID3D12GraphicsCommandList = unsafe {
            device
                .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &slots[0].allocator, None)
                .expect("create graphics command list")
        };
        unsafe { cmd_list.Close().expect("close initial command list") };
        let fence: ID3D12Fence =
            unsafe { device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.expect("create fence");
        let fence_event = unsafe { CreateEventW(None, false, false, None) }.expect("create event");
        let mut query_heap: Option<ID3D12QueryHeap> = None;
        unsafe {
            device
                .CreateQueryHeap(
                    &D3D12_QUERY_HEAP_DESC {
                        Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP,
                        Count: (FRAME_RING_SLOTS * 2) as u32,
                        NodeMask: 0,
                    },
                    &mut query_heap,
                )
                .expect("create timestamp query heap");
        }
        let query_readback = create_committed_buffer(
            device,
            tracker,
            256,
            D3D12_HEAP_TYPE_READBACK,
            D3D12_RESOURCE_STATE_COPY_DEST,
        );
        let mut qptr: *mut c_void = std::ptr::null_mut();
        unsafe {
            query_readback
                .resource
                .Map(0, None, Some(&mut qptr))
                .expect("map timestamp readback");
        }
        Self {
            slots,
            cmd_list,
            fence,
            fence_event,
            next_fence: 1,
            current_slot: 0,
            max_observed_in_flight: 0,
            query_heap: query_heap.expect("timestamp query heap"),
            query_readback,
            query_ptr: qptr.cast::<u64>(),
            last_gpu_time_us: 0.0,
        }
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

    fn wait_for_fence(&self, target: u64) {
        if target == 0 {
            return;
        }
        unsafe {
            if self.fence.GetCompletedValue() < target {
                self.fence
                    .SetEventOnCompletion(target, self.fence_event)
                    .expect("set fence event");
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

    pub(crate) fn begin_frame(&mut self, timestamp_freq: u64) -> usize {
        let slot = self.current_slot;
        let fv = self.slots[slot].fence_value;
        self.wait_for_fence(fv);
        self.read_slot_gpu_time(slot, timestamp_freq);
        self.slots[slot].retired.clear();
        self.slots[slot].upload.reset();
        unsafe {
            self.slots[slot]
                .allocator
                .Reset()
                .expect("reset command allocator");
            self.cmd_list
                .Reset(&self.slots[slot].allocator, None)
                .expect("reset command list");
            self.cmd_list.EndQuery(
                &self.query_heap,
                D3D12_QUERY_TYPE_TIMESTAMP,
                (slot * 2) as u32,
            );
        }
        slot
    }

    pub(crate) fn end_and_submit(&mut self, queue: &ID3D12CommandQueue) -> u64 {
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
            self.cmd_list.Close().expect("close command list");
            let cl: ID3D12CommandList = self.cmd_list.cast().expect("cast command list");
            queue.ExecuteCommandLists(&[Some(cl)]);
        }
        let fv = self.next_fence;
        self.next_fence += 1;
        unsafe { queue.Signal(&self.fence, fv).expect("signal fence") };
        self.slots[slot].fence_value = fv;
        let completed = unsafe { self.fence.GetCompletedValue() };
        let in_flight = self
            .slots
            .iter()
            .filter(|s| s.fence_value > completed)
            .count();
        self.max_observed_in_flight = self.max_observed_in_flight.max(in_flight);
        self.current_slot = (slot + 1) % FRAME_RING_SLOTS;
        fv
    }

    pub(crate) fn drain(&mut self, timestamp_freq: u64) {
        let max_fv = self.slots.iter().map(|s| s.fence_value).max().unwrap_or(0);
        self.wait_for_fence(max_fv);
        let last_slot = (self.current_slot + FRAME_RING_SLOTS - 1) % FRAME_RING_SLOTS;
        self.read_slot_gpu_time(last_slot, timestamp_freq);
        for slot in &mut self.slots {
            slot.retired.clear();
        }
    }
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
