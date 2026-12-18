use std::sync::Arc;

use windows::{
    Win32::{
        Foundation::{CloseHandle, DXGI_STATUS_OCCLUDED, HANDLE, HWND, RECT, S_OK, WAIT_OBJECT_0},
        Graphics::{
            Direct3D12::{D3D12_CPU_DESCRIPTOR_HANDLE, ID3D12Device, ID3D12Resource},
            Dxgi::{
                Common::{
                    DXGI_ALPHA_MODE_IGNORE, DXGI_FORMAT_R8G8B8A8_UNORM,
                    DXGI_FORMAT_R8G8B8A8_UNORM_SRGB, DXGI_SAMPLE_DESC,
                },
                DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET, DXGI_PRESENT,
                DXGI_PRESENT_PARAMETERS, DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1,
                DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT,
                DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIOutput,
                IDXGISwapChain1, IDXGISwapChain3,
            },
        },
        System::Threading::WaitForSingleObjectEx,
    },
    core::{HRESULT, IUnknown, Interface},
};

use crate::{
    error::RenderError,
    platform::windows::dcomp::Win32DCompPresenter,
    render::{
        capacity::{
            SURFACE_CAPACITY_QUANTUM, quantize_surface_capacity, should_trim_capacity, surface_err,
        },
        d3d12::{
            device::SharedD3d12Context,
            memory::{DescriptorTable, GpuMemoryTracker, MAX_SURFACE_DIM, TrackedResource},
        },
    },
};

pub(crate) const SWAPCHAIN_BUFFER_COUNT: usize = 3;
const WAITABLE_TIMEOUT_MS: u32 = 100;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PresentStatus {
    Presented,
    Occluded,
    DeviceLost,
    Error(HRESULT),
}

pub(crate) fn classify_present_hr(hr: HRESULT) -> PresentStatus {
    if hr == S_OK {
        PresentStatus::Presented
    } else if hr == DXGI_STATUS_OCCLUDED {
        PresentStatus::Occluded
    } else if hr == DXGI_ERROR_DEVICE_REMOVED || hr == DXGI_ERROR_DEVICE_RESET {
        PresentStatus::DeviceLost
    } else if hr.is_ok() {
        PresentStatus::Presented
    } else {
        PresentStatus::Error(hr)
    }
}

pub(crate) fn handle_present_status(status: PresentStatus) -> Result<bool, RenderError> {
    match status {
        PresentStatus::Presented => Ok(true),
        PresentStatus::Occluded => Ok(false),
        PresentStatus::DeviceLost => Err(RenderError::Surface("dxgi device lost".into())),
        PresentStatus::Error(hr) => Err(RenderError::Surface(
            format!("present failed: {hr:?}").into(),
        )),
    }
}

pub(crate) fn acquire_waitable_slot(
    wait_needed: &mut bool,
    waitable: HANDLE,
    timeout_ms: u32,
) -> bool {
    if *wait_needed && !waitable.is_invalid() {
        let wait = unsafe { WaitForSingleObjectEx(waitable, timeout_ms, false) };
        if wait != WAIT_OBJECT_0 {
            return false;
        }
        *wait_needed = false;
    }
    true
}

pub(crate) fn drain_waitable_tokens(waitable: HANDLE, pending: &mut u32) -> u32 {
    if waitable.is_invalid() {
        *pending = 0;
        return 0;
    }
    let mut drained = 0u32;
    while *pending > 0 {
        let wait = unsafe { WaitForSingleObjectEx(waitable, 0, false) };
        if wait == WAIT_OBJECT_0 {
            *pending -= 1;
            drained += 1;
        } else {
            break;
        }
    }
    drained
}

pub(crate) fn checked_dirty_rect(dirty_rect: Option<[u32; 4]>, bounds: (u32, u32)) -> Option<RECT> {
    let [x, y, w, h] = dirty_rect?;
    let bw = i32::try_from(bounds.0).ok()?;
    let bh = i32::try_from(bounds.1).ok()?;
    let x0 = i32::try_from(x).ok()?.clamp(0, bw);
    let y0 = i32::try_from(y).ok()?.clamp(0, bh);
    let x1 = i32::try_from(x.checked_add(w)?).ok()?.clamp(0, bw);
    let y1 = i32::try_from(y.checked_add(h)?).ok()?.clamp(0, bh);
    (x0 < x1 && y0 < y1).then_some(RECT {
        left: x0,
        top: y0,
        right: x1,
        bottom: y1,
    })
}

pub(crate) fn acquire_from_wait_result(
    ready: bool,
    make_frame: &mut dyn FnMut() -> SwapFrame,
) -> PresentAcquire {
    if ready {
        PresentAcquire::Ready(make_frame())
    } else {
        PresentAcquire::Skip
    }
}

pub(crate) fn close_waitable_handle(waitable: HANDLE) {
    if !waitable.is_invalid() {
        unsafe {
            let _ = CloseHandle(waitable);
        }
    }
}

pub(crate) fn finish_present_hr(wait_needed: &mut bool, hr: HRESULT) -> Result<bool, RenderError> {
    let presented = handle_present_status(classify_present_hr(hr))?;
    *wait_needed = presented;
    Ok(presented)
}

pub(crate) fn finish_dcomp_present_hr(
    wait_needed: &mut bool,
    dcomp_commit_pending: &mut bool,
    hr: HRESULT,
    commit: &mut dyn FnMut(),
) -> Result<bool, RenderError> {
    let presented = finish_present_hr(wait_needed, hr)?;
    if presented && std::mem::take(dcomp_commit_pending) {
        commit();
    }
    Ok(presented)
}

pub(crate) struct SwapFrame {
    pub resource: ID3D12Resource,
    pub rtv: D3D12_CPU_DESCRIPTOR_HANDLE,
    pub back_buffer_index: usize,
    pub cap: (u32, u32),
}

pub(crate) enum PresentAcquire {
    Ready(SwapFrame),
    Skip,
    #[cfg(test)]
    DeviceLost(String),
}

pub(crate) trait D3d12Presenter {
    fn active_dimensions(&self) -> (u32, u32);
    #[cfg(test)]
    fn capacity_dimensions(&self) -> (u32, u32);
    fn buffer_count(&self) -> usize;
    fn will_reconfigure_on_resize(&self, width: u32, height: u32) -> bool;
    fn set_in_modal_loop(&mut self, in_modal: bool);
    fn resize(
        &mut self,
        device: &ID3D12Device,
        descriptors: &DescriptorTable,
        width: u32,
        height: u32,
    ) -> Result<bool, RenderError>;
    fn trim_capacity(
        &mut self,
        device: &ID3D12Device,
        descriptors: &DescriptorTable,
    ) -> Result<bool, RenderError>;
    fn acquire(&mut self, descriptors: &DescriptorTable) -> PresentAcquire;
    fn present(&mut self, dirty_rect: Option<[u32; 4]>) -> Result<bool, RenderError>;
    fn supports_dirty_rect_present(&self) -> bool;
    fn swapchain_recreate_count(&self) -> u64;
    fn resize_buffers_count(&self) -> u64;
    fn dirty_present_count(&self) -> u64;
    fn current_max_latency(&self) -> u32;
}

pub(crate) fn acquire_back_buffers_with(
    device: &ID3D12Device,
    tracker: &Arc<GpuMemoryTracker>,
    descriptors: &DescriptorTable,
    rtv_slots: &[u32; SWAPCHAIN_BUFFER_COUNT],
    get_buf: &mut dyn FnMut(u32) -> Result<ID3D12Resource, RenderError>,
) -> Result<Vec<TrackedResource>, RenderError> {
    let mut buffers = Vec::with_capacity(SWAPCHAIN_BUFFER_COUNT);
    for (i, &slot) in rtv_slots.iter().enumerate() {
        let buf = get_buf(i as u32)?;
        descriptors.write_rtv(device, slot, &buf, DXGI_FORMAT_R8G8B8A8_UNORM_SRGB);
        buffers.push(TrackedResource::from_existing(device, tracker, buf));
    }
    Ok(buffers)
}

pub(crate) fn alloc_rtv_slots(
    descriptors: &mut DescriptorTable,
) -> Result<[u32; SWAPCHAIN_BUFFER_COUNT], RenderError> {
    let mut rtv_slots = [0u32; SWAPCHAIN_BUFFER_COUNT];
    for slot in &mut rtv_slots {
        *slot = descriptors.alloc_rtv()?;
    }
    Ok(rtv_slots)
}

pub(crate) fn create_dcomp_swapchain_with(
    create_sc: &mut dyn FnMut() -> Result<IDXGISwapChain1, RenderError>,
    cast_sc3: &mut dyn FnMut(&IDXGISwapChain1) -> Result<IDXGISwapChain3, RenderError>,
    cast_unk: &mut dyn FnMut(&IDXGISwapChain3) -> Result<IUnknown, RenderError>,
    set_content: &mut dyn FnMut(&IUnknown) -> Result<(), RenderError>,
) -> Result<IDXGISwapChain3, RenderError> {
    let sc1 = create_sc()?;
    let swapchain = cast_sc3(&sc1)?;
    unsafe {
        let _ = swapchain.SetMaximumFrameLatency(1);
    }
    let sc_unk = cast_unk(&swapchain)?;
    set_content(&sc_unk)?;
    Ok(swapchain)
}

pub(crate) fn finish_dcomp_present_and_clear_first(
    wait_needed: &mut bool,
    dcomp_commit_pending: &mut bool,
    first_present: &mut bool,
    hr: HRESULT,
    commit: &mut dyn FnMut(),
) -> Result<bool, RenderError> {
    let presented = finish_dcomp_present_hr(wait_needed, dcomp_commit_pending, hr, commit)?;
    if presented {
        *first_present = false;
    }
    Ok(presented)
}

pub(crate) fn compute_present_sync_interval(first_present: bool, max_latency: u32) -> u32 {
    u32::from(!first_present && max_latency <= 1)
}

pub(crate) struct DCompSwapChainPresenter {
    swapchain: IDXGISwapChain3,
    dcomp: Win32DCompPresenter,
    tracker: Arc<GpuMemoryTracker>,
    waitable: HANDLE,
    wait_needed: bool,
    pending_latency_drain: u32,
    buffers: Vec<TrackedResource>,
    rtv_slots: [u32; SWAPCHAIN_BUFFER_COUNT],
    active: (u32, u32),
    cap: (u32, u32),
    max_latency: u32,
    first_present: bool,
    dcomp_commit_pending: bool,
    resize_buffers_count: u64,
    dirty_present_count: u64,
}

unsafe impl Send for DCompSwapChainPresenter {}

impl DCompSwapChainPresenter {
    pub(crate) fn new(
        ctx: &Arc<SharedD3d12Context>,
        tracker: &Arc<GpuMemoryTracker>,
        descriptors: &mut DescriptorTable,
        hwnd: HWND,
        width: u32,
        height: u32,
    ) -> Result<Self, RenderError> {
        let active = (
            width.clamp(1, MAX_SURFACE_DIM),
            height.clamp(1, MAX_SURFACE_DIM),
        );
        let cap = quantize_surface_capacity(active, active, MAX_SURFACE_DIM);
        let dcomp = Win32DCompPresenter::new(hwnd)?;
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: cap.0,
            Height: cap.1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            Stereo: false.into(),
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: SWAPCHAIN_BUFFER_COUNT as u32,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: DXGI_ALPHA_MODE_IGNORE,
            Flags: DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT.0 as u32,
        };
        Self::new_with(
            ctx,
            tracker,
            descriptors,
            dcomp,
            active,
            cap,
            &mut |dc| {
                create_dcomp_swapchain_with(
                    &mut || {
                        unsafe {
                            ctx.factory.CreateSwapChainForComposition(
                                &ctx.queue,
                                &desc,
                                None::<&IDXGIOutput>,
                            )
                        }
                        .map_err(surface_err)
                    },
                    &mut |sc1| sc1.cast().map_err(surface_err),
                    &mut |sc3| sc3.cast().map_err(surface_err),
                    &mut |unk| dc.set_content(unk),
                )
            },
            &mut |sc, i| unsafe { sc.GetBuffer(i) }.map_err(surface_err),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new_with(
        ctx: &Arc<SharedD3d12Context>,
        tracker: &Arc<GpuMemoryTracker>,
        descriptors: &mut DescriptorTable,
        dcomp: Win32DCompPresenter,
        active: (u32, u32),
        cap: (u32, u32),
        create_sc: &mut dyn FnMut(&Win32DCompPresenter) -> Result<IDXGISwapChain3, RenderError>,
        get_buf: &mut dyn FnMut(&IDXGISwapChain3, u32) -> Result<ID3D12Resource, RenderError>,
    ) -> Result<Self, RenderError> {
        let swapchain = create_sc(&dcomp)?;
        dcomp.commit();
        let waitable = unsafe { swapchain.GetFrameLatencyWaitableObject() };
        let rtv_slots = alloc_rtv_slots(descriptors)?;
        let buffers =
            acquire_back_buffers_with(&ctx.device, tracker, descriptors, &rtv_slots, &mut |i| {
                get_buf(&swapchain, i)
            })?;
        Ok(Self {
            swapchain,
            dcomp,
            tracker: Arc::clone(tracker),
            waitable,
            wait_needed: true,
            pending_latency_drain: 0,
            buffers,
            rtv_slots,
            active,
            cap,
            max_latency: 1,
            first_present: true,
            dcomp_commit_pending: false,
            resize_buffers_count: 0,
            dirty_present_count: 0,
        })
    }

    pub(crate) fn resize_buffers_in_place_with(
        &mut self,
        device: &ID3D12Device,
        descriptors: &DescriptorTable,
        next_cap: (u32, u32),
        do_resize: &mut dyn FnMut(&IDXGISwapChain3, (u32, u32)) -> Result<(), RenderError>,
        get_buf: &mut dyn FnMut(&IDXGISwapChain3, u32) -> Result<ID3D12Resource, RenderError>,
    ) -> Result<(), RenderError> {
        let clamped_cap = (
            next_cap.0.clamp(1, MAX_SURFACE_DIM),
            next_cap.1.clamp(1, MAX_SURFACE_DIM),
        );
        self.buffers.clear();
        do_resize(&self.swapchain, clamped_cap)?;
        self.cap = clamped_cap;
        self.buffers = acquire_back_buffers_with(
            device,
            &self.tracker,
            descriptors,
            &self.rtv_slots,
            &mut |i| get_buf(&self.swapchain, i),
        )?;
        self.dcomp_commit_pending = true;
        self.resize_buffers_count += 1;
        Ok(())
    }

    fn resize_buffers_in_place(
        &mut self,
        device: &ID3D12Device,
        descriptors: &DescriptorTable,
        next_cap: (u32, u32),
    ) -> Result<(), RenderError> {
        self.resize_buffers_in_place_with(
            device,
            descriptors,
            next_cap,
            &mut |sc, cap| {
                unsafe {
                    sc.ResizeBuffers(
                        SWAPCHAIN_BUFFER_COUNT as u32,
                        cap.0,
                        cap.1,
                        DXGI_FORMAT_R8G8B8A8_UNORM,
                        DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT,
                    )
                }
                .map_err(surface_err)
            },
            &mut |sc, i| unsafe { sc.GetBuffer(i) }.map_err(surface_err),
        )
    }

    pub(crate) fn resize_with(
        &mut self,
        width: u32,
        height: u32,
        reconfigure: &mut dyn FnMut(&mut Self, (u32, u32)) -> Result<(), RenderError>,
    ) -> Result<bool, RenderError> {
        let next = (
            width.clamp(1, MAX_SURFACE_DIM),
            height.clamp(1, MAX_SURFACE_DIM),
        );
        let active_changed = next != self.active;
        self.active = next;
        if next.0 > self.cap.0 || next.1 > self.cap.1 {
            let next_cap = quantize_surface_capacity(next, self.cap, MAX_SURFACE_DIM);
            reconfigure(self, next_cap)?;
            Ok(true)
        } else {
            Ok(active_changed)
        }
    }

    pub(crate) fn trim_capacity_with(
        &mut self,
        reconfigure: &mut dyn FnMut(&mut Self, (u32, u32)) -> Result<(), RenderError>,
    ) -> Result<bool, RenderError> {
        let target = quantize_surface_capacity(self.active, self.active, MAX_SURFACE_DIM);
        if should_trim_capacity(self.cap, target, SURFACE_CAPACITY_QUANTUM) {
            reconfigure(self, target)?;
            Ok(true)
        } else {
            Ok(false)
        }
    }
}

impl Drop for DCompSwapChainPresenter {
    fn drop(&mut self) {
        self.buffers.clear();
        close_waitable_handle(self.waitable);
    }
}

impl D3d12Presenter for DCompSwapChainPresenter {
    fn active_dimensions(&self) -> (u32, u32) {
        self.active
    }

    #[cfg(test)]
    fn capacity_dimensions(&self) -> (u32, u32) {
        self.cap
    }

    fn buffer_count(&self) -> usize {
        SWAPCHAIN_BUFFER_COUNT
    }

    fn will_reconfigure_on_resize(&self, width: u32, height: u32) -> bool {
        let next = (
            width.clamp(1, MAX_SURFACE_DIM),
            height.clamp(1, MAX_SURFACE_DIM),
        );
        next.0 > self.cap.0 || next.1 > self.cap.1
    }

    fn set_in_modal_loop(&mut self, in_modal: bool) {
        let desired = if in_modal { 2 } else { 1 };
        if self.max_latency != desired {
            let prev = self.max_latency;
            self.max_latency = desired;
            unsafe {
                let _ = self.swapchain.SetMaximumFrameLatency(desired);
            }
            if desired < prev {
                self.pending_latency_drain =
                    self.pending_latency_drain.saturating_add(prev - desired);
                drain_waitable_tokens(self.waitable, &mut self.pending_latency_drain);
            } else {
                self.pending_latency_drain =
                    self.pending_latency_drain.saturating_sub(desired - prev);
            }
        }
    }

    fn resize(
        &mut self,
        device: &ID3D12Device,
        descriptors: &DescriptorTable,
        width: u32,
        height: u32,
    ) -> Result<bool, RenderError> {
        self.resize_with(width, height, &mut |pres, next_cap| {
            pres.resize_buffers_in_place(device, descriptors, next_cap)
        })
    }

    fn trim_capacity(
        &mut self,
        device: &ID3D12Device,
        descriptors: &DescriptorTable,
    ) -> Result<bool, RenderError> {
        self.trim_capacity_with(&mut |pres, target| {
            pres.resize_buffers_in_place(device, descriptors, target)
        })
    }

    fn acquire(&mut self, descriptors: &DescriptorTable) -> PresentAcquire {
        drain_waitable_tokens(self.waitable, &mut self.pending_latency_drain);
        let ready =
            acquire_waitable_slot(&mut self.wait_needed, self.waitable, WAITABLE_TIMEOUT_MS);
        acquire_from_wait_result(ready, &mut || {
            let idx = unsafe { self.swapchain.GetCurrentBackBufferIndex() } as usize;
            SwapFrame {
                resource: self.buffers[idx].resource.clone(),
                rtv: descriptors.rtv_cpu(self.rtv_slots[idx]),
                back_buffer_index: idx,
                cap: self.cap,
            }
        })
    }

    fn present(&mut self, dirty_rect: Option<[u32; 4]>) -> Result<bool, RenderError> {
        let sync_interval = compute_present_sync_interval(self.first_present, self.max_latency);
        let hr = if let Some(mut rect) = checked_dirty_rect(dirty_rect, self.active) {
            let params = DXGI_PRESENT_PARAMETERS {
                DirtyRectsCount: 1,
                pDirtyRects: &mut rect,
                pScrollRect: std::ptr::null_mut(),
                pScrollOffset: std::ptr::null_mut(),
            };
            self.dirty_present_count += 1;
            unsafe {
                self.swapchain
                    .Present1(sync_interval, DXGI_PRESENT(0), &params)
            }
        } else {
            let params = DXGI_PRESENT_PARAMETERS::default();
            unsafe {
                self.swapchain
                    .Present1(sync_interval, DXGI_PRESENT(0), &params)
            }
        };
        let dcomp = &self.dcomp;
        finish_dcomp_present_and_clear_first(
            &mut self.wait_needed,
            &mut self.dcomp_commit_pending,
            &mut self.first_present,
            hr,
            &mut || dcomp.commit(),
        )
    }

    fn supports_dirty_rect_present(&self) -> bool {
        true
    }

    fn swapchain_recreate_count(&self) -> u64 {
        0
    }

    fn resize_buffers_count(&self) -> u64 {
        self.resize_buffers_count
    }

    fn dirty_present_count(&self) -> u64 {
        self.dirty_present_count
    }

    fn current_max_latency(&self) -> u32 {
        self.max_latency
    }
}
