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
pub const SWAPCHAIN_BUFFERS_PER_WINDOW: u64 = 2;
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LayerPoolReport {
    pub layer_bytes: u64,
    pub total_bytes: u64,
    pub layer_peak_bytes: u64,
    pub total_peak_bytes: u64,
}

impl LayerPoolReport {
    #[must_use]
    pub const fn within_budget(self) -> bool {
        self.layer_bytes <= LAYER_POOL_LAYER_BUDGET_BYTES
            && self.total_bytes <= LAYER_POOL_LAYER_BUDGET_BYTES
    }
}

pub const LAYER_POOL_LAYER_BUDGET_BYTES: u64 = 64 * 1024 * 1024;

impl From<crate::render::layer::PoolMemoryReport> for LayerPoolReport {
    fn from(report: crate::render::layer::PoolMemoryReport) -> Self {
        Self {
            layer_bytes: report.layer_bytes,
            total_bytes: report.total_bytes,
            layer_peak_bytes: report.layer_peak_bytes,
            total_peak_bytes: report.total_peak_bytes,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GpuMemoryBreakdown {
    pub surface_bytes: u64,
    pub persist_bytes: u64,
    pub swapchain_bytes: u64,
    pub atlas_bytes: u64,
    pub glyph_bytes: u64,
    pub layer_bytes: u64,
    pub other_bytes: u64,
    pub total_bytes: u64,
}

impl GpuMemoryBreakdown {
    #[must_use]
    pub const fn zero() -> Self {
        Self {
            surface_bytes: 0,
            persist_bytes: 0,
            swapchain_bytes: 0,
            atlas_bytes: 0,
            glyph_bytes: 0,
            layer_bytes: 0,
            other_bytes: 0,
            total_bytes: 0,
        }
    }

    #[must_use]
    pub fn from_parts(
        surface_bytes: u64,
        persist_bytes: u64,
        swapchain_bytes: u64,
        layer_bytes: u64,
    ) -> Self {
        let mut report = Self {
            surface_bytes,
            persist_bytes,
            swapchain_bytes,
            layer_bytes,
            ..Self::default()
        };
        report.refresh_total();
        report
    }

    pub fn add(&mut self, other: Self) {
        self.surface_bytes = self.surface_bytes.saturating_add(other.surface_bytes);
        self.persist_bytes = self.persist_bytes.saturating_add(other.persist_bytes);
        self.swapchain_bytes = self.swapchain_bytes.saturating_add(other.swapchain_bytes);
        self.atlas_bytes = self.atlas_bytes.saturating_add(other.atlas_bytes);
        self.glyph_bytes = self.glyph_bytes.saturating_add(other.glyph_bytes);
        self.layer_bytes = self.layer_bytes.saturating_add(other.layer_bytes);
        self.other_bytes = self.other_bytes.saturating_add(other.other_bytes);
        self.refresh_total();
    }

    pub fn refresh_total(&mut self) {
        self.total_bytes = self
            .surface_bytes
            .saturating_add(self.persist_bytes)
            .saturating_add(self.swapchain_bytes)
            .saturating_add(self.atlas_bytes)
            .saturating_add(self.glyph_bytes)
            .saturating_add(self.layer_bytes)
            .saturating_add(self.other_bytes);
    }
}

#[derive(Clone, Copy, Debug)]
pub struct WindowGpuBudgetReport {
    pub windows: u32,
    pub estimate_bytes: u64,
    pub measured_bytes: Option<u64>,
    pub breakdown: GpuMemoryBreakdown,
    pub shared_atlas_bytes: u64,
    pub image_atlas_bytes: u64,
    pub glyph_atlas_bytes: u64,
    pub color_glyph_atlas_bytes: u64,
    pub limit_bytes: u64,
}

impl WindowGpuBudgetReport {
    #[must_use]
    pub const fn within_budget(self) -> bool {
        self.estimate_bytes.saturating_add(self.shared_atlas_bytes) <= self.limit_bytes
    }
}

pub(crate) fn window_gpu_estimate_bytes(size: LogicalSize, scale: DevicePixelRatio) -> u64 {
    surface_estimate_bytes(covering_surface(size, scale))
}

pub(crate) fn surface_estimate_bytes(surface: (u32, u32)) -> u64 {
    u64::from(surface.0) * u64::from(surface.1) * 4 * SURFACES_PER_WINDOW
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

    pub(crate) fn note_surface(&mut self, surface: (u32, u32)) {
        self.estimate_bytes = surface_estimate_bytes(surface);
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

    #[cfg(any(test, feature = "test-support"))]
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

#[cfg(any(test, feature = "test-support"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OffscreenBackend {
    Hardware,
    Warp,
}

#[cfg(any(test, feature = "test-support"))]
impl OffscreenBackend {
    #[cfg(any(test, feature = "test-support"))]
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

#[cfg(any(test, feature = "test-support"))]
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

#[cfg(any(test, feature = "test-support"))]
pub(crate) fn window_layer_pool_report(window: &Window) -> Option<LayerPoolReport> {
    window
        .renderer
        .as_ref()
        .and_then(Renderer::layer_pool_report)
        .map(LayerPoolReport::from)
}

#[cfg(any(test, feature = "test-support"))]
pub(crate) fn submit_state(window: &Window) -> WindowResourceReport {
    window.resources.report(window_gpu_target_bytes(window))
}

pub(crate) type ResourceReceiver = Receiver<Result<Renderer, EngineError>>;

#[cfg(test)]
mod tests {
    use super::{
        GpuMemoryBreakdown, SURFACES_PER_WINDOW, SWAPCHAIN_BUFFERS_PER_WINDOW,
        WINDOW_GPU_TARGET_BUDGET_BYTES, WindowResources, surface_estimate_bytes,
        window_gpu_estimate_bytes,
    };
    use crate::{
        math::{DevicePixelRatio, LogicalSize, px},
        window::{Window, WindowId, WindowOptions},
    };

    #[test]
    fn four_k_and_1440p_breakdown_separate_persist_and_swapchain() {
        assert_eq!(SWAPCHAIN_BUFFERS_PER_WINDOW, 2);
        let four_k = u64::from(3840u32) * u64::from(2160u32) * 4;
        let report =
            GpuMemoryBreakdown::from_parts(0, four_k, four_k * SWAPCHAIN_BUFFERS_PER_WINDOW, 0);
        assert_eq!(report.persist_bytes, 33_177_600);
        assert_eq!(report.swapchain_bytes, 66_355_200);
        assert_eq!(report.total_bytes, 99_532_800, "4K persist+2 buffer 分账");
        assert_eq!(
            report.atlas_bytes + report.glyph_bytes + report.other_bytes,
            0
        );
        let qhd = u64::from(2560u32) * u64::from(1440u32) * 4;
        let report = GpuMemoryBreakdown::from_parts(0, qhd, qhd * SWAPCHAIN_BUFFERS_PER_WINDOW, 0);
        assert_eq!(report.persist_bytes, 14_745_600);
        assert_eq!(
            report.total_bytes, 44_236_800,
            "1440p persist+2 buffer 分账"
        );
    }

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

    #[test]
    fn the_estimate_follows_the_surface_dpi_and_size() {
        let size_4k = LogicalSize::new(px(3840.0), px(2160.0));
        let base = window_gpu_estimate_bytes(size_4k, DevicePixelRatio::ONE);
        let dpr2 =
            window_gpu_estimate_bytes(size_4k, DevicePixelRatio::new(2.0).expect("positive scale"));
        assert_eq!(
            base,
            u64::from(3840u32) * u64::from(2160u32) * 4 * SURFACES_PER_WINDOW
        );
        assert_eq!(
            dpr2,
            u64::from(7680u32) * u64::from(4320u32) * 4 * SURFACES_PER_WINDOW,
            "DPR 2 的窗口表面字节必须是 DPR 1 的 4 倍"
        );
        assert!(
            dpr2 > base * 2,
            "高 DPI 的总估算必须显著高于 DPR 1（base={base} dpr2={dpr2}）"
        );
        assert_eq!(
            surface_estimate_bytes((7680, 4320)),
            dpr2,
            "平台给出的实际 surface 与 logical×dpr 必须同一口径"
        );

        let mut resources = WindowResources::new(size_4k, DevicePixelRatio::ONE);
        assert_eq!(resources.estimate_bytes(), base);
        resources.note_surface((1920, 1080));
        assert_eq!(
            resources.estimate_bytes(),
            surface_estimate_bytes((1920, 1080)),
            "surface 缩小时估算必须跟着下降"
        );
    }

    #[test]
    fn window_resources_refresh_the_estimate_when_the_dpi_or_size_changes() {
        let mut window = Window::new(
            WindowId::from_raw(1),
            WindowOptions {
                size: LogicalSize::new(px(1280.0), px(720.0)),
                ..WindowOptions::default()
            },
        );
        let base = window.resources_estimate_bytes();
        window.set_device_pixel_ratio(DevicePixelRatio::new(2.0).expect("positive scale"));
        let dpr2 = window.resources_estimate_bytes();
        let surface_base = u64::from(1280u32) * u64::from(720u32) * 4 * SURFACES_PER_WINDOW;
        assert_eq!(
            dpr2 - base,
            surface_base * 3,
            "DPI 翻倍后估算的增量必须等于 3 份表面字节（base={base} dpr2={dpr2}）"
        );
        assert!(
            dpr2 > base,
            "DPI 变化后估算必须重算（base={base} dpr2={dpr2}）"
        );
        window.set_size(LogicalSize::new(px(640.0), px(360.0)));
        let smaller = window.resources_estimate_bytes();
        assert!(
            smaller < dpr2,
            "尺寸变化后估算必须重算（dpr2={dpr2} smaller={smaller}）"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn requesting_offscreen_resources_attaches_a_synchronous_renderer() {
        use std::time::{Duration, Instant};

        use crate::{
            app::App,
            window::resources::{OffscreenBackend, WindowResourceState},
        };

        let runtime = tokio::runtime::Runtime::new().expect("tokio runtime");
        let mut app = App::new(runtime.handle().clone());
        let window = app.create_window(WindowOptions {
            title: smol_str::SmolStr::new_static("kytrix macOS offscreen resources"),
            size: LogicalSize::new(px(320.0), px(240.0)),
            ..WindowOptions::default()
        });
        app.window_mut(window)
            .expect("window")
            .request_offscreen_resources(OffscreenBackend::Hardware)
            .expect("macOS creates the Metal renderer synchronously");
        let immediate = app.window(window).expect("window").window_resources();
        assert_eq!(
            immediate.state,
            WindowResourceState::Ready,
            "macOS 同步创建后 Absent->Pending->Ready 在同一次请求内完成"
        );
        assert!(
            !immediate.worker_thread,
            "Metal Renderer 非 Send：macOS 必须同步创建并只共享 pending→ready 状态机"
        );
        assert!(
            immediate.ready_latency_ns.is_some(),
            "同步路径也必须记录 pending→ready 延迟"
        );
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            app.poll_window_resources();
            let report = app.window(window).expect("window").window_resources();
            match report.state {
                WindowResourceState::Ready => {
                    assert!(report.gpu_target_bytes > 0, "就绪后必须能读到 GPU target");
                    break;
                }
                WindowResourceState::Failed => panic!("macOS offscreen resources failed"),
                WindowResourceState::Absent | WindowResourceState::Pending => {
                    assert!(
                        Instant::now() < deadline,
                        "macOS offscreen resources never became ready"
                    );
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        }
        app.close_window(window);
    }
}
