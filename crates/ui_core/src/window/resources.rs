use std::{
    sync::mpsc::{Receiver, TryRecvError},
    time::Instant,
};

use super::{Window, surface::covering_surface};
use crate::{
    error::EngineError,
    math::{DevicePixelRatio, LogicalSize},
    render::backend::Renderer,
};

pub const DEFAULT_MAX_WINDOWS_PER_TICK: u32 = 2;
pub const DEFAULT_WINDOW_GPU_BUDGET_BYTES: u64 = 1_024 * 1_000_000;
pub const WINDOW_GPU_TARGET_BUDGET_BYTES: u64 = 322_000_000;
pub const WINDOW_GPU_SHARED_ATLAS_BYTES: u64 = 84 * 1_000_000;
pub const WINDOW_GPU_POOL_BYTES: u64 = 96 * 1_000_000;
pub const WINDOW_GPU_MIRROR_BYTES: u64 = 3_840_000;
pub const WINDOW_GPU_STAGING_BYTES: u64 = 6_000_000;
pub const SWAPCHAIN_BUFFERS_PER_WINDOW: u64 = 3;
pub const SURFACES_PER_WINDOW: u64 = SWAPCHAIN_BUFFERS_PER_WINDOW + 1;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WindowResourceState {
    #[default]
    Absent,
    Pending,
    Ready,
    Failed,
}

#[derive(Clone, Copy, Debug)]
pub struct WindowResourceReport {
    pub state: WindowResourceState,
    pub worker_thread: bool,
    pub ready_latency_ns: Option<u64>,
    pub estimate_bytes: u64,
    pub budget_bytes: u64,
    pub gpu_target_bytes: u64,
}

impl WindowResourceReport {
    #[must_use]
    pub const fn is_ready(self) -> bool {
        matches!(self.state, WindowResourceState::Ready)
    }

    #[must_use]
    pub const fn within_budget(self) -> bool {
        self.gpu_target_bytes <= self.budget_bytes
    }
}

#[derive(Clone, Copy, Debug)]
pub struct WindowGpuBudgetReport {
    pub windows: u32,
    pub estimate_bytes: u64,
    pub measured_bytes: Option<u64>,
    pub shared_atlas_bytes: u64,
    pub limit_bytes: u64,
}

impl WindowGpuBudgetReport {
    #[must_use]
    pub const fn within_budget(self) -> bool {
        self.estimate_bytes.saturating_add(self.shared_atlas_bytes) <= self.limit_bytes
    }
}

pub(crate) fn window_gpu_estimate_bytes(size: LogicalSize, scale: DevicePixelRatio) -> u64 {
    let surface = covering_surface(size, scale);
    let surface_bytes = u64::from(surface.0) * u64::from(surface.1) * 4 * SURFACES_PER_WINDOW;
    surface_bytes
        .saturating_add(WINDOW_GPU_MIRROR_BYTES)
        .saturating_add(WINDOW_GPU_STAGING_BYTES)
        .saturating_add(WINDOW_GPU_POOL_BYTES)
}

#[derive(Debug)]
pub(crate) struct WindowResources {
    state: WindowResourceState,
    worker_thread: bool,
    requested_at: Option<Instant>,
    ready_latency_ns: Option<u64>,
    estimate_bytes: u64,
}

impl WindowResources {
    pub(crate) fn new(size: LogicalSize, scale: DevicePixelRatio) -> Self {
        Self {
            state: WindowResourceState::Absent,
            worker_thread: false,
            requested_at: None,
            ready_latency_ns: None,
            estimate_bytes: window_gpu_estimate_bytes(size, scale),
        }
    }

    pub(crate) fn estimate_bytes(&self) -> u64 {
        self.estimate_bytes
    }

    pub(crate) fn is_pending(&self) -> bool {
        self.state == WindowResourceState::Pending
    }

    pub(crate) fn state(&self) -> WindowResourceState {
        self.state
    }

    pub(crate) fn note_requested(&mut self, worker_thread: bool) {
        self.state = WindowResourceState::Pending;
        self.worker_thread = worker_thread;
        self.requested_at = Some(Instant::now());
        self.ready_latency_ns = None;
    }

    pub(crate) fn note_ready(&mut self) {
        if self.state == WindowResourceState::Ready {
            return;
        }
        self.ready_latency_ns = self
            .requested_at
            .map(|requested| elapsed_ns(requested, Instant::now()));
        self.state = WindowResourceState::Ready;
    }

    pub(crate) fn note_failed(&mut self) {
        self.state = WindowResourceState::Failed;
    }

    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    pub(crate) fn report(&self, gpu_target_bytes: u64) -> WindowResourceReport {
        WindowResourceReport {
            state: self.state,
            worker_thread: self.worker_thread,
            ready_latency_ns: self.ready_latency_ns,
            estimate_bytes: self.estimate_bytes,
            budget_bytes: WINDOW_GPU_TARGET_BUDGET_BYTES,
            gpu_target_bytes,
        }
    }
}

fn elapsed_ns(started: Instant, finished: Instant) -> u64 {
    u64::try_from(finished.saturating_duration_since(started).as_nanos()).unwrap_or(u64::MAX)
}

#[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OffscreenBackend {
    Hardware,
    Warp,
}

#[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
impl OffscreenBackend {
    fn create(self, size: (u32, u32)) -> Result<Renderer, EngineError> {
        match self {
            Self::Hardware => Renderer::new_offscreen(size),
            Self::Warp => {
                #[cfg(windows)]
                {
                    Renderer::new_warp_offscreen(size)
                }
                #[cfg(not(windows))]
                {
                    Renderer::new_offscreen(size)
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameTickReport {
    pub built: u32,
    pub deferred: u32,
    pub pending: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct WindowScheduleReport {
    pub max_windows_per_tick: u32,
    pub ticks: u64,
    pub built: u64,
    pub deferrals: u64,
    pub pending: u32,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct WindowSchedule {
    max_windows_per_tick: u32,
    ticks: u64,
    built: u64,
    deferrals: u64,
    pending: u32,
}

impl WindowSchedule {
    pub(crate) const fn new(max_windows_per_tick: u32) -> Self {
        Self {
            max_windows_per_tick,
            ticks: 0,
            built: 0,
            deferrals: 0,
            pending: 0,
        }
    }

    pub(crate) fn max_windows_per_tick(&self) -> u32 {
        self.max_windows_per_tick
    }

    pub(crate) fn set_max_windows_per_tick(&mut self, max: u32) {
        self.max_windows_per_tick = max.max(1);
    }

    pub(crate) fn note_tick(&mut self, built: u32, deferred: u32, pending: u32) {
        self.ticks = self.ticks.saturating_add(1);
        self.built = self.built.saturating_add(u64::from(built));
        self.deferrals = self.deferrals.saturating_add(u64::from(deferred));
        self.pending = pending;
    }

    pub(crate) fn report(&self) -> WindowScheduleReport {
        WindowScheduleReport {
            max_windows_per_tick: self.max_windows_per_tick,
            ticks: self.ticks,
            built: self.built,
            deferrals: self.deferrals,
            pending: self.pending,
        }
    }
}

#[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
pub(crate) fn request_offscreen(
    window: &mut Window,
    backend: OffscreenBackend,
) -> Result<(), EngineError> {
    if window.renderer.is_some() {
        return Ok(());
    }
    let size = window.surface;
    #[cfg(target_os = "macos")]
    {
        let renderer = backend.create(size)?;
        window.resources.note_requested(false);
        window.attach_renderer(renderer, false);
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("kytrix-window-resources".to_owned())
            .spawn(move || {
                let _ = sender.send(backend.create(size));
            })
            .map_err(|error| EngineError::AppInit {
                detail: smol_str::format_smolstr!("spawn kytrix-window-resources thread: {error}"),
            })?;
        window.resource_worker = Some(receiver);
        window.resources.note_requested(true);
        Ok(())
    }
}

pub(crate) fn poll(window: &mut Window) -> bool {
    if let Some(receiver) = window.resource_worker.as_mut() {
        match receiver.try_recv() {
            Ok(Ok(renderer)) => {
                window.resource_worker = None;
                window.attach_renderer(renderer, true);
            }
            Ok(Err(error)) => {
                window.resource_worker = None;
                window.resources.note_failed();
                window.resource_error = Some(error);
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                window.resource_worker = None;
                window.resources.note_failed();
                window.resource_error = Some(EngineError::AppInit {
                    detail: smol_str::SmolStr::new_static(
                        "kytrix-window-resources thread exited without a result",
                    ),
                });
            }
        }
        return false;
    }
    if window.resources.is_pending()
        && let Some(renderer) = window.renderer.as_ref()
        && renderer.resources_ready()
    {
        window.resources.note_ready();
        return true;
    }
    false
}

#[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
pub(crate) fn window_gpu_target_bytes(window: &Window) -> u64 {
    window
        .renderer
        .as_ref()
        .map_or(0, Renderer::gpu_target_bytes)
}

#[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
pub(crate) fn submit_state(window: &Window) -> WindowResourceReport {
    window.resources.report(window_gpu_target_bytes(window))
}

pub(crate) type ResourceReceiver = Receiver<Result<Renderer, EngineError>>;

#[cfg(test)]
mod tests {
    use super::{WINDOW_GPU_TARGET_BUDGET_BYTES, window_gpu_estimate_bytes};
    use crate::math::{DevicePixelRatio, LogicalSize, px};

    #[test]
    fn the_per_window_target_budget_is_an_independent_design_ceiling() {
        let estimate_4k = window_gpu_estimate_bytes(
            LogicalSize::new(px(3840.0), px(2160.0)),
            DevicePixelRatio::ONE,
        );
        assert_ne!(
            estimate_4k, WINDOW_GPU_TARGET_BUDGET_BYTES,
            "预算不得复用准入估算（否则 W4 是自证口径）"
        );
        assert!(
            WINDOW_GPU_TARGET_BUDGET_BYTES >= estimate_4k,
            "§4.3.2 每 4K 窗口上限必须覆盖准入估算（{estimate_4k} B）"
        );
    }
}
