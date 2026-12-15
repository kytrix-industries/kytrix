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
                DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET, DXGI_MWA_NO_ALT_ENTER,
                DXGI_PRESENT, DXGI_PRESENT_ALLOW_TEARING, DXGI_PRESENT_PARAMETERS,
                DXGI_SCALING_NONE, DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1,
                DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING,
                DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT, DXGI_SWAP_EFFECT_FLIP_DISCARD,
                DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIOutput,
                IDXGISwapChain3,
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
        d3d12::{device::SharedD3d12Context, memory::DescriptorTable},
    },
};

pub(crate) const SWAPCHAIN_BUFFER_COUNT: usize = 3;
pub(crate) const MAX_SURFACE_DIM: u32 = 16384;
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

pub(crate) fn select_direct_flip_swapchain_flags(allow_tearing: bool) -> DXGI_SWAP_CHAIN_FLAG {
    if allow_tearing {
        DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT | DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING
    } else {
        DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT
    }
}

pub(crate) fn select_direct_flip_present_flags(allow_tearing: bool) -> DXGI_PRESENT {
    if allow_tearing {
        DXGI_PRESENT_ALLOW_TEARING
    } else {
        DXGI_PRESENT(0)
    }
}

pub(crate) fn finish_present_hr(wait_needed: &mut bool, hr: HRESULT) -> Result<bool, RenderError> {
    let presented = handle_present_status(classify_present_hr(hr))?;
    *wait_needed = true;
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

fn acquire_back_buffers(
    swapchain: &IDXGISwapChain3,
    device: &ID3D12Device,
    descriptors: &DescriptorTable,
    rtv_slots: &[u32; SWAPCHAIN_BUFFER_COUNT],
) -> Vec<ID3D12Resource> {
    let mut buffers = Vec::with_capacity(SWAPCHAIN_BUFFER_COUNT);
    for (i, &slot) in rtv_slots.iter().enumerate() {
        let buf: ID3D12Resource =
            unsafe { swapchain.GetBuffer(i as u32) }.expect("swapchain back buffer");
        descriptors.write_rtv(device, slot, &buf, DXGI_FORMAT_R8G8B8A8_UNORM_SRGB);
        buffers.push(buf);
    }
    buffers
}

pub(crate) struct DCompSwapChainPresenter {
    swapchain: IDXGISwapChain3,
    dcomp: Win32DCompPresenter,
    waitable: HANDLE,
    wait_needed: bool,
    buffers: Vec<ID3D12Resource>,
    rtv_slots: [u32; SWAPCHAIN_BUFFER_COUNT],
    active: (u32, u32),
    cap: (u32, u32),
    max_latency: u32,
    dcomp_commit_pending: bool,
    resize_buffers_count: u64,
    dirty_present_count: u64,
}

unsafe impl Send for DCompSwapChainPresenter {}

impl DCompSwapChainPresenter {
    pub(crate) fn new(
        ctx: &Arc<SharedD3d12Context>,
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
        let sc1 = unsafe {
            ctx.factory
                .CreateSwapChainForComposition(&ctx.queue, &desc, None::<&IDXGIOutput>)
        }
        .expect("create composition swapchain");
        let swapchain: IDXGISwapChain3 = sc1.cast().expect("IDXGISwapChain3");
        unsafe {
            let _ = swapchain.SetMaximumFrameLatency(1);
        }
        let sc_unk: IUnknown = swapchain.cast().expect("IUnknown");
        dcomp
            .set_content(&sc_unk)
            .expect("dcomp set swapchain content");
        dcomp.commit();
        let waitable = unsafe { swapchain.GetFrameLatencyWaitableObject() };
        let rtv_slots = std::array::from_fn(|_| descriptors.alloc_rtv());
        let buffers = acquire_back_buffers(&swapchain, &ctx.device, descriptors, &rtv_slots);
        Ok(Self {
            swapchain,
            dcomp,
            waitable,
            wait_needed: true,
            buffers,
            rtv_slots,
            active,
            cap,
            max_latency: 1,
            dcomp_commit_pending: false,
            resize_buffers_count: 0,
            dirty_present_count: 0,
        })
    }

    fn resize_buffers_in_place(
        &mut self,
        device: &ID3D12Device,
        descriptors: &DescriptorTable,
        next_cap: (u32, u32),
    ) {
        self.buffers.clear();
        unsafe {
            self.swapchain
                .ResizeBuffers(
                    SWAPCHAIN_BUFFER_COUNT as u32,
                    next_cap.0,
                    next_cap.1,
                    DXGI_FORMAT_R8G8B8A8_UNORM,
                    DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT,
                )
                .expect("dcomp swapchain resize buffers");
        }
        self.cap = next_cap;
        self.buffers = acquire_back_buffers(&self.swapchain, device, descriptors, &self.rtv_slots);
        self.dcomp_commit_pending = true;
        self.resize_buffers_count += 1;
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
            self.max_latency = desired;
            unsafe {
                let _ = self.swapchain.SetMaximumFrameLatency(desired);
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
        let next = (
            width.clamp(1, MAX_SURFACE_DIM),
            height.clamp(1, MAX_SURFACE_DIM),
        );
        let active_changed = next != self.active;
        self.active = next;
        if next.0 > self.cap.0 || next.1 > self.cap.1 {
            let next_cap = quantize_surface_capacity(next, self.cap, MAX_SURFACE_DIM);
            self.resize_buffers_in_place(device, descriptors, next_cap);
            Ok(true)
        } else {
            Ok(active_changed)
        }
    }

    fn trim_capacity(
        &mut self,
        device: &ID3D12Device,
        descriptors: &DescriptorTable,
    ) -> Result<bool, RenderError> {
        let target = quantize_surface_capacity(self.active, self.active, MAX_SURFACE_DIM);
        if should_trim_capacity(self.cap, target, SURFACE_CAPACITY_QUANTUM) {
            self.resize_buffers_in_place(device, descriptors, target);
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn acquire(&mut self, descriptors: &DescriptorTable) -> PresentAcquire {
        let ready =
            acquire_waitable_slot(&mut self.wait_needed, self.waitable, WAITABLE_TIMEOUT_MS);
        acquire_from_wait_result(ready, &mut || {
            let idx = unsafe { self.swapchain.GetCurrentBackBufferIndex() } as usize;
            SwapFrame {
                resource: self.buffers[idx].clone(),
                rtv: descriptors.rtv_cpu(self.rtv_slots[idx]),
                back_buffer_index: idx,
                cap: self.cap,
            }
        })
    }

    fn present(&mut self, dirty_rect: Option<[u32; 4]>) -> Result<bool, RenderError> {
        let hr = if let Some([x, y, w, h]) = dirty_rect {
            let mut rect = RECT {
                left: x as i32,
                top: y as i32,
                right: (x + w) as i32,
                bottom: (y + h) as i32,
            };
            let params = DXGI_PRESENT_PARAMETERS {
                DirtyRectsCount: 1,
                pDirtyRects: &mut rect,
                pScrollRect: std::ptr::null_mut(),
                pScrollOffset: std::ptr::null_mut(),
            };
            self.dirty_present_count += 1;
            unsafe { self.swapchain.Present1(0, DXGI_PRESENT(0), &params) }
        } else {
            let params = DXGI_PRESENT_PARAMETERS::default();
            unsafe { self.swapchain.Present1(0, DXGI_PRESENT(0), &params) }
        };
        let dcomp = &self.dcomp;
        finish_dcomp_present_hr(
            &mut self.wait_needed,
            &mut self.dcomp_commit_pending,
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

pub(crate) struct DirectFlipHwndPresenter {
    swapchain: IDXGISwapChain3,
    waitable: HANDLE,
    wait_needed: bool,
    buffers: Vec<ID3D12Resource>,
    rtv_slots: [u32; SWAPCHAIN_BUFFER_COUNT],
    size: (u32, u32),
    flags: DXGI_SWAP_CHAIN_FLAG,
    allow_tearing: bool,
    resize_buffers_count: u64,
}

unsafe impl Send for DirectFlipHwndPresenter {}

impl DirectFlipHwndPresenter {
    pub(crate) fn new(
        ctx: &Arc<SharedD3d12Context>,
        descriptors: &mut DescriptorTable,
        hwnd: HWND,
        width: u32,
        height: u32,
    ) -> Result<Self, RenderError> {
        let size = (
            width.clamp(1, MAX_SURFACE_DIM),
            height.clamp(1, MAX_SURFACE_DIM),
        );
        let allow_tearing = ctx.allow_tearing;
        let flags = select_direct_flip_swapchain_flags(allow_tearing);
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: size.0,
            Height: size.1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            Stereo: false.into(),
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: SWAPCHAIN_BUFFER_COUNT as u32,
            Scaling: DXGI_SCALING_NONE,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
            AlphaMode: DXGI_ALPHA_MODE_IGNORE,
            Flags: flags.0 as u32,
        };
        let sc1 = unsafe {
            ctx.factory
                .CreateSwapChainForHwnd(&ctx.queue, hwnd, &desc, None, None::<&IDXGIOutput>)
        }
        .map_err(surface_err)?;
        unsafe {
            let _ = ctx
                .factory
                .MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER);
        }
        let swapchain: IDXGISwapChain3 = sc1.cast().expect("IDXGISwapChain3");
        unsafe {
            let _ = swapchain.SetMaximumFrameLatency(1);
        }
        let waitable = unsafe { swapchain.GetFrameLatencyWaitableObject() };
        let rtv_slots = std::array::from_fn(|_| descriptors.alloc_rtv());
        let buffers = acquire_back_buffers(&swapchain, &ctx.device, descriptors, &rtv_slots);
        Ok(Self {
            swapchain,
            waitable,
            wait_needed: true,
            buffers,
            rtv_slots,
            size,
            flags,
            allow_tearing,
            resize_buffers_count: 0,
        })
    }
}

impl Drop for DirectFlipHwndPresenter {
    fn drop(&mut self) {
        self.buffers.clear();
        close_waitable_handle(self.waitable);
    }
}

impl D3d12Presenter for DirectFlipHwndPresenter {
    fn active_dimensions(&self) -> (u32, u32) {
        self.size
    }

    #[cfg(test)]
    fn capacity_dimensions(&self) -> (u32, u32) {
        self.size
    }

    fn buffer_count(&self) -> usize {
        SWAPCHAIN_BUFFER_COUNT
    }

    fn will_reconfigure_on_resize(&self, width: u32, height: u32) -> bool {
        let next = (
            width.clamp(1, MAX_SURFACE_DIM),
            height.clamp(1, MAX_SURFACE_DIM),
        );
        next != self.size
    }

    fn set_in_modal_loop(&mut self, _in_modal: bool) {}

    fn resize(
        &mut self,
        device: &ID3D12Device,
        descriptors: &DescriptorTable,
        width: u32,
        height: u32,
    ) -> Result<bool, RenderError> {
        let next = (
            width.clamp(1, MAX_SURFACE_DIM),
            height.clamp(1, MAX_SURFACE_DIM),
        );
        if next == self.size {
            return Ok(false);
        }
        self.buffers.clear();
        unsafe {
            self.swapchain
                .ResizeBuffers(
                    SWAPCHAIN_BUFFER_COUNT as u32,
                    next.0,
                    next.1,
                    DXGI_FORMAT_R8G8B8A8_UNORM,
                    self.flags,
                )
                .expect("direct flip swapchain resize buffers");
        }
        self.size = next;
        self.buffers = acquire_back_buffers(&self.swapchain, device, descriptors, &self.rtv_slots);
        self.resize_buffers_count += 1;
        Ok(true)
    }

    fn trim_capacity(
        &mut self,
        _device: &ID3D12Device,
        _descriptors: &DescriptorTable,
    ) -> Result<bool, RenderError> {
        Ok(false)
    }

    fn acquire(&mut self, descriptors: &DescriptorTable) -> PresentAcquire {
        let ready =
            acquire_waitable_slot(&mut self.wait_needed, self.waitable, WAITABLE_TIMEOUT_MS);
        acquire_from_wait_result(ready, &mut || {
            let idx = unsafe { self.swapchain.GetCurrentBackBufferIndex() } as usize;
            SwapFrame {
                resource: self.buffers[idx].clone(),
                rtv: descriptors.rtv_cpu(self.rtv_slots[idx]),
                back_buffer_index: idx,
                cap: self.size,
            }
        })
    }

    fn present(&mut self, _dirty_rect: Option<[u32; 4]>) -> Result<bool, RenderError> {
        let flags = select_direct_flip_present_flags(self.allow_tearing);
        let params = DXGI_PRESENT_PARAMETERS::default();
        let hr = unsafe { self.swapchain.Present1(0, flags, &params) };
        finish_present_hr(&mut self.wait_needed, hr)
    }

    fn supports_dirty_rect_present(&self) -> bool {
        false
    }

    fn swapchain_recreate_count(&self) -> u64 {
        0
    }

    fn resize_buffers_count(&self) -> u64 {
        self.resize_buffers_count
    }

    fn dirty_present_count(&self) -> u64 {
        0
    }

    fn current_max_latency(&self) -> u32 {
        1
    }
}
