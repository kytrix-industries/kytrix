use std::{
    collections::VecDeque,
    os::windows::io::AsRawHandle,
    path::PathBuf,
    sync::{
        Arc, Mutex, MutexGuard, OnceLock,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use smol_str::{SmolStr, format_smolstr};
use windows::Win32::{
    Foundation::{CloseHandle, HANDLE, HWND, LPARAM, WAIT_OBJECT_0, WAIT_TIMEOUT, WPARAM},
    Graphics::Dxgi::DXGI_FRAME_STATISTICS,
    System::{
        Performance::{QueryPerformanceCounter, QueryPerformanceFrequency},
        Threading::{CreateEventW, GetCurrentThreadId, SetEvent},
    },
    UI::WindowsAndMessaging::{
        DispatchMessageW, MSG, MsgWaitForMultipleObjects, PM_REMOVE, PeekMessageW, PostMessageW,
        PostQuitMessage, PostThreadMessageW, QS_ALLINPUT, TranslateMessage, WM_QUIT,
    },
};

#[cfg(any(test, feature = "test-support"))]
use crate::render::layer::PoolMemoryReport;
#[cfg(any(test, feature = "test-support"))]
use crate::render::timer::FrameTimings;
#[cfg(feature = "perf-probe")]
use crate::render::timer::GpuTimings;
#[cfg(feature = "hud")]
use crate::render::timer::Section;
use crate::{
    error::EngineError,
    paint::{
        atlas::{AtlasKind, MAX_GLYPH_PAGES, MAX_IMAGE_PAGES},
        color::Color,
    },
    platform::{
        dispatcher::WM_APP_COMPOSITION_WAKE,
        windows::composition::{self, Composition, CompositionState},
    },
    render::{
        DirtyRects, RenderStats,
        color::background_linear,
        compositor::{FramePlan, Plan},
        frame::{FrameFeedback, FrameRequest, FrameSink, LatestFrame, MAX_FRAMES_IN_FLIGHT},
        present_evidence::{
            clamp_presented_at, presented_qpc_for_present, qpc_instant, refresh_period_qpc,
        },
        timer::GpuTimerSample,
        windows::{
            compositor::{FrameSubmitError, GpuRenderer, enter_gpu_thread},
            compositor_clock::CompositorClock,
            device::init_error_from,
            diagnostics::{self, Diagnostics},
            display,
            queue::WaitOutcome,
        },
    },
    window::{
        FrameIndex, PresentFlip,
        frame_clock::FrameClock,
        pacer::{
            self, ClockTick, Pacer, PresentBudget, PresentBudgetDecision, TimelineSource,
            WaitHandle, WaitPlan, WaitWake,
        },
    },
};

pub(crate) struct Renderer {
    target: RenderTarget,
    error: Option<StickyError>,
}

enum RenderTarget {
    Offscreen(GpuRenderer),
    Window(WindowRenderer),
}

impl Renderer {
    pub(crate) fn new_offscreen(size: (u32, u32)) -> Result<Self, EngineError> {
        Ok(Self {
            target: RenderTarget::Offscreen(GpuRenderer::new_offscreen(size)?),
            error: None,
        })
    }

    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    pub(crate) fn new_warp_offscreen(size: (u32, u32)) -> Result<Self, EngineError> {
        Ok(Self {
            target: RenderTarget::Offscreen(GpuRenderer::new_warp_offscreen(size)?),
            error: None,
        })
    }

    pub(crate) fn new_for_hwnd(
        composition: Arc<Mutex<Composition>>,
        size: (u32, u32),
        background: Color,
    ) -> Result<Self, EngineError> {
        let hwnd = composition::lock(&composition).hwnd_raw();
        Ok(Self {
            target: RenderTarget::Window(WindowRenderer::spawn(
                composition,
                size,
                background,
                hwnd,
            )?),
            error: None,
        })
    }

    pub(crate) fn resources_ready(&self) -> bool {
        match &self.target {
            RenderTarget::Offscreen(_) => true,
            RenderTarget::Window(window) => window.resources_ready(),
        }
    }

    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    pub(crate) fn gpu_memory_breakdown(&self) -> crate::window::resources::GpuMemoryBreakdown {
        match &self.target {
            RenderTarget::Offscreen(gpu) => gpu.gpu_memory_breakdown(),
            RenderTarget::Window(window) => window.gpu_memory_breakdown(),
        }
    }

    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    pub(crate) fn gpu_target_bytes(&self) -> u64 {
        match &self.target {
            RenderTarget::Offscreen(gpu) => gpu.gpu_target_bytes(),
            RenderTarget::Window(window) => window.target_bytes(),
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn layer_pool_report(&self) -> Option<PoolMemoryReport> {
        match &self.target {
            RenderTarget::Offscreen(gpu) => Some(gpu.layer_pool_report()),
            RenderTarget::Window(window) => window.layer_pool_report(),
        }
    }

    pub(crate) fn surface(&self) -> (u32, u32) {
        match &self.target {
            RenderTarget::Offscreen(gpu) => gpu.surface(),
            RenderTarget::Window(window) => window.surface,
        }
    }

    pub(crate) fn presented_surface(&self) -> (u32, u32) {
        match &self.target {
            RenderTarget::Offscreen(gpu) => gpu.surface(),
            RenderTarget::Window(window) => window.presented_surface(),
        }
    }

    pub(crate) fn take_composition_pending(&self) -> bool {
        match &self.target {
            RenderTarget::Offscreen(_) => false,
            RenderTarget::Window(window) => window.take_composition_pending(),
        }
    }

    pub(crate) fn take_frame_flips(&self) -> Vec<(FrameIndex, PresentFlip)> {
        match &self.target {
            RenderTarget::Offscreen(_) => Vec::new(),
            RenderTarget::Window(window) => window.take_flips(),
        }
    }

    pub(crate) fn request_composition_rebuild(&self) -> bool {
        match &self.target {
            RenderTarget::Offscreen(_) => false,
            RenderTarget::Window(window) => window.shared.request_composition_rebuild(),
        }
    }

    pub(crate) fn diagnostics(&self) -> Diagnostics {
        crate::render::windows::diagnostics::snapshot()
    }

    pub(crate) fn note_published_surface(&mut self, surface: (u32, u32)) {
        if let RenderTarget::Window(window) = &mut self.target {
            window.surface = surface;
        }
    }

    pub(crate) fn frame_sink(&self) -> Option<Arc<dyn FrameSink>> {
        match &self.target {
            RenderTarget::Offscreen(_) => None,
            RenderTarget::Window(window) => Some(Arc::new(WindowFrameSink {
                shared: Arc::clone(&window.shared),
            })),
        }
    }

    pub(crate) fn attach_clock(&self, clock: FrameClock) {
        if let RenderTarget::Window(window) = &self.target {
            window.attach_clock(clock);
        }
    }

    pub(crate) fn note_refresh_hz(&self, hz: f32) {
        if let RenderTarget::Window(window) = &self.target {
            window.note_refresh_hz(hz);
        }
    }

    pub(crate) fn wake(&self) {
        if let RenderTarget::Window(window) = &self.target {
            window.wake();
        }
    }

    pub(crate) fn window_occluded(&self) -> bool {
        match &self.target {
            RenderTarget::Offscreen(_) => false,
            RenderTarget::Window(window) => window.window_occluded(),
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn publish(&mut self, request: FrameRequest) -> RenderStats {
        if self.error.is_some() {
            return RenderStats::default();
        }
        let request = match &self.target {
            RenderTarget::Offscreen(_) => match request.expand(Instant::now()) {
                Ok(request) => request,
                Err(error) => {
                    self.error = Some(StickyError::capture(error));
                    return RenderStats::default();
                }
            },
            RenderTarget::Window(_) => request,
        };
        match &mut self.target {
            RenderTarget::Offscreen(gpu) => {
                gpu.set_scale(request.scale);
                if gpu.surface() != request.surface
                    && let Err(error) = gpu.resize(request.surface)
                {
                    self.error = Some(StickyError::capture(error));
                    return RenderStats::default();
                }
                let mut frame = FramePlan::new(request.plan, gpu.is_fresh());
                let mut timings = FrameTimings::new();
                match gpu.submit_snapshot(request.index, &request.payload, &mut frame, &mut timings)
                {
                    Ok(stats) => stats,
                    Err(error) => {
                        self.error = Some(StickyError::capture(error));
                        RenderStats::default()
                    }
                }
            }
            RenderTarget::Window(window) => window.publish(request),
        }
    }

    pub(crate) fn queue_atlas_upload(
        &mut self,
        kind: AtlasKind,
        layer: u16,
        spec: crate::render::AtlasArraySpec,
        pixels: &[u8],
        rects: DirtyRects,
    ) -> bool {
        match &mut self.target {
            RenderTarget::Offscreen(gpu) => {
                gpu.queue_atlas_upload(kind, layer, spec, pixels.to_vec(), rects);
                true
            }
            RenderTarget::Window(window) => {
                window.queue_atlas_upload(kind, layer, spec, pixels, rects)
            }
        }
    }

    pub(crate) fn atlas_idle(&self, kind: AtlasKind) -> bool {
        match &self.target {
            RenderTarget::Offscreen(gpu) => !gpu.atlas_pending(kind),
            RenderTarget::Window(window) => window.atlas_idle(kind),
        }
    }

    pub(crate) fn atlas_participating(&self) -> bool {
        match &self.target {
            RenderTarget::Offscreen(_) => true,
            RenderTarget::Window(window) => window.atlas_participating(),
        }
    }

    #[cfg(test)]
    pub(crate) fn atlas_pending_layers(&self, kind: AtlasKind) -> Option<Vec<u16>> {
        match &self.target {
            RenderTarget::Offscreen(gpu) => Some(gpu.atlas_pending_layers(kind)),
            RenderTarget::Window(_) => None,
        }
    }

    pub(crate) fn set_background_color(&mut self, color: Color) {
        match &self.target {
            RenderTarget::Offscreen(_) => {}
            RenderTarget::Window(window) => {
                window.set_background_color(background_linear(color));
            }
        }
    }

    pub(crate) fn poll(&mut self) -> Result<Option<FrameFeedback>, EngineError> {
        if let Some(error) = &self.error {
            return Err(error.to_error());
        }
        let result = match &mut self.target {
            RenderTarget::Offscreen(_) => Ok(None),
            RenderTarget::Window(window) => window.poll(),
        };
        match result {
            Ok(feedback) => Ok(feedback),
            Err(error) => {
                eprintln!(
                    "kytrix: d3d12 backend diagnostics after error: {}",
                    self.diagnostics().describe()
                );
                let sticky = StickyError::capture(error);
                let echo = sticky.to_error();
                self.error = Some(sticky);
                Err(echo)
            }
        }
    }

    #[cfg(feature = "hud")]
    pub(crate) fn timing_sample(&self, section: Section) -> Option<GpuTimerSample> {
        match &self.target {
            RenderTarget::Offscreen(_) => None,
            RenderTarget::Window(window) => window
                .samples
                .iter()
                .find(|sample| sample.section == section)
                .copied(),
        }
    }

    #[cfg(feature = "perf-probe")]
    pub(crate) fn render_stats(&self) -> RenderStats {
        match &self.target {
            RenderTarget::Offscreen(gpu) => gpu.observed_stats(),
            RenderTarget::Window(window) => window.stats,
        }
    }

    #[cfg(feature = "perf-probe")]
    pub(crate) fn gpu_timings(&self) -> Option<GpuTimings> {
        match &self.target {
            RenderTarget::Offscreen(gpu) => gpu.observed_timings(),
            RenderTarget::Window(window) => window.observed_timings,
        }
    }

    #[cfg(feature = "perf-probe")]
    pub(crate) fn offscreen_adapter_name(&self) -> Option<SmolStr> {
        match &self.target {
            RenderTarget::Offscreen(gpu) => Some(gpu.adapter_name()),
            RenderTarget::Window(_) => None,
        }
    }

    #[cfg(feature = "perf-probe")]
    pub(crate) fn offscreen_adapter_warp(&self) -> Option<bool> {
        match &self.target {
            RenderTarget::Offscreen(gpu) => Some(gpu.adapter_warp()),
            RenderTarget::Window(_) => None,
        }
    }
}

enum StickyError {
    DeviceLost { reason: SmolStr, log_path: PathBuf },
    Swapchain { detail: SmolStr },
    Composition { detail: SmolStr },
    AppInit { detail: SmolStr },
    GeometryRegister { detail: SmolStr },
}

impl StickyError {
    fn capture(error: EngineError) -> Self {
        match error {
            EngineError::DeviceLost { reason, log_path } => Self::DeviceLost { reason, log_path },
            EngineError::Swapchain { detail } => Self::Swapchain { detail },
            EngineError::Composition { detail } => Self::Composition { detail },
            EngineError::AppInit { detail } => Self::AppInit { detail },
            EngineError::GeometryRegister { detail } => Self::GeometryRegister { detail },
            other => Self::AppInit {
                detail: format_smolstr!("{other}"),
            },
        }
    }

    fn to_error(&self) -> EngineError {
        match self {
            Self::DeviceLost { reason, log_path } => EngineError::DeviceLost {
                reason: reason.clone(),
                log_path: log_path.clone(),
            },
            Self::Swapchain { detail } => EngineError::Swapchain {
                detail: detail.clone(),
            },
            Self::Composition { detail } => EngineError::Composition {
                detail: detail.clone(),
            },
            Self::AppInit { detail } => EngineError::AppInit {
                detail: detail.clone(),
            },
            Self::GeometryRegister { detail } => EngineError::GeometryRegister {
                detail: detail.clone(),
            },
        }
    }
}

struct WindowFrameSink {
    shared: Arc<Shared>,
}

impl FrameSink for WindowFrameSink {
    fn submit(&self, request: FrameRequest) -> bool {
        if !self.shared.alive() {
            return false;
        }
        self.shared.publish_frame(request);
        true
    }

    fn reset_epoch(&self) -> u64 {
        self.shared.reset_epoch.load(Ordering::Acquire)
    }
}

struct WindowRenderer {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
    surface: (u32, u32),
    stats: RenderStats,
    #[cfg(feature = "hud")]
    samples: Vec<GpuTimerSample>,
    #[cfg(feature = "perf-probe")]
    observed_timings: Option<GpuTimings>,
    #[cfg(any(test, feature = "test-support"))]
    last_published: Option<(FrameIndex, Instant)>,
}

impl WindowRenderer {
    fn spawn(
        composition: Arc<Mutex<Composition>>,
        size: (u32, u32),
        background: Color,
        hwnd: isize,
    ) -> Result<Self, EngineError> {
        let work = unsafe { CreateEventW(None, false, false, None) }
            .map_err(|error| init_error_from("CreateEventW(work)", error))?;
        let completion = match unsafe { CreateEventW(None, false, false, None) } {
            Ok(event) => event,
            Err(error) => {
                unsafe {
                    let _ = CloseHandle(work);
                }
                return Err(init_error_from("CreateEventW(completion)", error));
            }
        };
        let stop = match unsafe { CreateEventW(None, true, false, None) } {
            Ok(event) => event,
            Err(error) => {
                unsafe {
                    let _ = CloseHandle(completion);
                    let _ = CloseHandle(work);
                }
                return Err(init_error_from("CreateEventW(stop)", error));
            }
        };
        let surface = (size.0.max(1), size.1.max(1));
        let shared = Arc::new(Shared {
            state: Mutex::new(State::new()),
            work,
            completion,
            stop,
            hwnd,
            thread: unsafe { GetCurrentThreadId() },
            presented: AtomicU64::new(pack_size(surface)),
            reset_epoch: AtomicU64::new(0),
            composition_pending: AtomicBool::new(false),
            composition_rebuild: AtomicBool::new(false),
            atlas_pending: [AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0)],
            atlas_participating: AtomicBool::new(true),
            occluded: AtomicBool::new(false),
            ready: AtomicBool::new(false),
            #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
            target_bytes: AtomicU64::new(0),
            #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
            memory_breakdown: Mutex::new(crate::window::resources::GpuMemoryBreakdown::default()),
            #[cfg(any(test, feature = "test-support"))]
            layer_pool: Mutex::new(None),
            #[cfg(test)]
            notify_ui_calls: AtomicU64::new(0),
            flips: Mutex::new(VecDeque::new()),
            clock: OnceLock::new(),
            refresh_nanos: AtomicU64::new(pacer::DEFAULT_PERIOD_NANOS),
        });
        let worker = Arc::clone(&shared);
        let linear = background_linear(background);
        let thread = thread::Builder::new()
            .name("kytrix-d3d12".to_owned())
            .spawn(move || {
                let guard = PanicGuard::new(Arc::clone(&worker));
                let gpu = match GpuRenderer::new_for_composition(composition, surface, linear) {
                    Ok(gpu) => gpu,
                    Err(error) => {
                        worker.publish_error(error);
                        worker.mark_terminated();
                        worker.notify_ui();
                        return;
                    }
                };
                guard.disarm();
                worker.mark_ready();
                worker.notify_ui();
                gpu_loop(gpu, worker);
            })
            .map_err(|error| EngineError::AppInit {
                detail: format_smolstr!("spawn kytrix-d3d12 thread: {error}"),
            })?;
        Ok(Self {
            shared,
            thread: Some(thread),
            surface,
            stats: RenderStats::default(),
            #[cfg(feature = "hud")]
            samples: Vec::with_capacity(3),
            #[cfg(feature = "perf-probe")]
            observed_timings: None,
            #[cfg(any(test, feature = "test-support"))]
            last_published: None,
        })
    }

    fn resources_ready(&self) -> bool {
        self.shared.resources_ready()
    }

    fn attach_clock(&self, clock: FrameClock) {
        self.shared.attach_clock(clock);
    }

    fn note_refresh_hz(&self, hz: f32) {
        self.shared.note_refresh_hz(hz);
    }

    fn wake(&self) {
        self.shared.wake();
    }

    fn window_occluded(&self) -> bool {
        self.shared.occluded()
    }

    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    fn gpu_memory_breakdown(&self) -> crate::window::resources::GpuMemoryBreakdown {
        self.shared.memory_breakdown()
    }

    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    fn target_bytes(&self) -> u64 {
        self.shared.target_bytes()
    }

    #[cfg(any(test, feature = "test-support"))]
    fn layer_pool_report(&self) -> Option<PoolMemoryReport> {
        self.shared.layer_pool_report()
    }

    fn presented_surface(&self) -> (u32, u32) {
        unpack_size(self.shared.presented.load(Ordering::Acquire))
    }

    fn take_composition_pending(&self) -> bool {
        self.shared.take_composition_pending()
    }

    #[cfg(any(test, feature = "test-support"))]
    fn publish(&mut self, request: FrameRequest) -> RenderStats {
        self.last_published = Some((request.index, request.published_at));
        self.surface = request.surface;
        self.shared.publish_frame(request);
        self.stats
    }

    fn queue_atlas_upload(
        &mut self,
        kind: AtlasKind,
        layer: u16,
        spec: crate::render::AtlasArraySpec,
        pixels: &[u8],
        rects: DirtyRects,
    ) -> bool {
        self.shared.queue_atlas(kind, layer, spec, pixels, rects)
    }

    fn atlas_idle(&self, kind: AtlasKind) -> bool {
        self.shared.atlas_idle(kind)
    }

    fn atlas_participating(&self) -> bool {
        self.shared.atlas_participating()
    }

    fn set_background_color(&self, rgba: [f32; 4]) {
        self.shared.set_background(rgba);
    }

    fn take_flips(&self) -> Vec<(FrameIndex, PresentFlip)> {
        self.shared.take_flips()
    }

    fn poll(&mut self) -> Result<Option<FrameFeedback>, EngineError> {
        if let Some(error) = self.shared.take_error() {
            return Err(error);
        }
        let Some(feedback) = self.shared.take_feedback() else {
            return Ok(None);
        };
        debug_assert!(
            feedback.presentation_is_consistent(),
            "presented_at must be a trustworthy on-screen instant or None"
        );
        let stats = feedback.stats;
        #[cfg(feature = "perf-probe")]
        let stats = {
            let mut stats = stats;
            stats.frame = Some(feedback.index);
            stats
        };
        self.stats = stats;
        #[cfg(feature = "perf-probe")]
        {
            self.observed_timings = GpuTimings::from_samples(feedback.index, &feedback.samples);
        }
        debug_assert!(
            feedback.index.get() >= 1,
            "feedback must name a committed frame"
        );
        debug_assert!(
            feedback.samples.len() <= 3,
            "at most three GPU sections per frame"
        );
        #[cfg(any(test, feature = "test-support"))]
        {
            debug_assert!(
                self.last_published
                    .is_none_or(|(index, published)| index != feedback.index
                        || feedback.completed_at >= published),
                "frame feedback completed before it was published"
            );
            debug_assert!(
                self.last_published
                    .is_none_or(|(index, published)| index != feedback.index
                        || feedback.latency
                            <= feedback.completed_at.saturating_duration_since(published)),
                "frame latency must not exceed the feedback's completion delay"
            );
        }
        #[cfg(feature = "hud")]
        {
            self.samples = feedback.samples.clone();
        }
        Ok(Some(feedback))
    }
}

impl Drop for WindowRenderer {
    fn drop(&mut self) {
        self.shared.request_shutdown();
        let Some(thread) = self.thread.take() else {
            return;
        };
        join_with_message_pump(thread);
    }
}

struct PanicGuard {
    shared: Arc<Shared>,
    armed: bool,
}

impl PanicGuard {
    fn new(shared: Arc<Shared>) -> Self {
        Self {
            shared,
            armed: true,
        }
    }

    fn disarm(mut self) {
        self.armed = false;
    }
}

impl Drop for PanicGuard {
    fn drop(&mut self) {
        if self.armed && std::thread::panicking() {
            self.shared.publish_panic();
            self.shared.notify_ui();
        }
    }
}

struct Shared {
    state: Mutex<State>,
    work: HANDLE,
    completion: HANDLE,
    stop: HANDLE,
    hwnd: isize,
    thread: u32,
    presented: AtomicU64,
    reset_epoch: AtomicU64,
    composition_pending: AtomicBool,
    composition_rebuild: AtomicBool,
    atlas_pending: [AtomicU32; 3],
    atlas_participating: AtomicBool,
    occluded: AtomicBool,
    ready: AtomicBool,
    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    target_bytes: AtomicU64,
    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    memory_breakdown: Mutex<crate::window::resources::GpuMemoryBreakdown>,
    #[cfg(any(test, feature = "test-support"))]
    layer_pool: Mutex<Option<PoolMemoryReport>>,
    #[cfg(test)]
    notify_ui_calls: AtomicU64,
    flips: Mutex<VecDeque<(FrameIndex, PresentFlip)>>,
    clock: OnceLock<FrameClock>,
    refresh_nanos: AtomicU64,
}

unsafe impl Send for Shared {}
unsafe impl Sync for Shared {}

impl Drop for Shared {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.stop);
            let _ = CloseHandle(self.completion);
            let _ = CloseHandle(self.work);
        }
    }
}

struct State {
    frame: LatestFrame,
    atlas: AtlasSlots,
    feedback: Option<FrameFeedback>,
    error: Option<EngineError>,
    shutdown: bool,
    terminated: bool,
    background: Option<[f32; 4]>,
}

impl State {
    const fn new() -> Self {
        Self {
            frame: LatestFrame::new(),
            atlas: AtlasSlots::new(),
            feedback: None,
            error: None,
            shutdown: false,
            terminated: false,
            background: None,
        }
    }
}

struct AtlasSlots {
    glyph: [Option<AtlasUpload>; MAX_GLYPH_PAGES as usize],
    image: [Option<AtlasUpload>; MAX_IMAGE_PAGES as usize],
    color_glyph: [Option<AtlasUpload>; MAX_GLYPH_PAGES as usize],
}

struct AtlasUpload {
    kind: AtlasKind,
    layer: u16,
    spec: crate::render::AtlasArraySpec,
    pixels: Vec<u8>,
    rects: DirtyRects,
}

impl AtlasSlots {
    const fn new() -> Self {
        Self {
            glyph: [const { None }; MAX_GLYPH_PAGES as usize],
            image: [const { None }; MAX_IMAGE_PAGES as usize],
            color_glyph: [const { None }; MAX_GLYPH_PAGES as usize],
        }
    }

    fn queue(
        &mut self,
        kind: AtlasKind,
        layer: u16,
        spec: crate::render::AtlasArraySpec,
        pixels: Vec<u8>,
        rects: DirtyRects,
    ) {
        assert!(
            u32::from(layer) < spec.layers,
            "atlas layer {layer} out of range for {kind:?}"
        );
        let slot = match kind {
            AtlasKind::Glyph => &mut self.glyph[usize::from(layer)],
            AtlasKind::Image => &mut self.image[usize::from(layer)],
            AtlasKind::ColorGlyph => &mut self.color_glyph[usize::from(layer)],
        };
        assert!(
            slot.is_none(),
            "atlas slot must be idle before queueing a new upload (kind {kind:?}, layer {layer})"
        );
        *slot = Some(AtlasUpload {
            kind,
            layer,
            spec,
            pixels,
            rects,
        });
    }

    fn take(&mut self) -> Vec<AtlasUpload> {
        let mut uploads =
            Vec::with_capacity(2 * usize::from(MAX_GLYPH_PAGES) + usize::from(MAX_IMAGE_PAGES));
        uploads.extend(self.glyph.iter_mut().filter_map(Option::take));
        uploads.extend(self.color_glyph.iter_mut().filter_map(Option::take));
        uploads.extend(self.image.iter_mut().filter_map(Option::take));
        uploads
    }

    fn clear(&mut self) {
        for slot in &mut self.glyph {
            *slot = None;
        }
        for slot in &mut self.color_glyph {
            *slot = None;
        }
        for slot in &mut self.image {
            *slot = None;
        }
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn publish_flip(&self, index: FrameIndex, flip: PresentFlip) {
        let mut flips = self
            .flips
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if flips.len() >= MAX_PENDING_FLIPS {
            let _ = flips.pop_front();
        }
        flips.push_back((index, flip));
    }

    fn take_flips(&self) -> Vec<(FrameIndex, PresentFlip)> {
        let mut flips = self
            .flips
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        flips.drain(..).collect()
    }

    fn wake(&self) {
        unsafe {
            let _ = SetEvent(self.work);
        }
    }

    fn alive(&self) -> bool {
        let state = self.lock();
        !state.shutdown && !state.terminated
    }

    fn attach_clock(&self, clock: FrameClock) {
        if self.clock.set(clock).is_err() {
            return;
        }
        self.wake();
    }

    fn note_refresh_hz(&self, hz: f32) {
        let Some(period) = pacer::period_from_hz(hz) else {
            return;
        };
        self.note_clock_period(period);
    }

    fn note_clock_period(&self, period: Duration) {
        let nanos = u64::try_from(period.as_nanos()).unwrap_or(u64::MAX).max(1);
        self.refresh_nanos.store(nanos, Ordering::Release);
    }

    fn refresh_period(&self) -> Duration {
        Duration::from_nanos(self.refresh_nanos.load(Ordering::Acquire))
    }

    fn wants_begin_frame(&self) -> bool {
        self.clock.get().is_some_and(FrameClock::needs_begin_frame)
    }

    fn note_begin_frame(&self, vsync_at: Instant, period: Duration) -> bool {
        self.note_clock_period(period);
        self.clock
            .get()
            .is_some_and(|clock| clock.note_vsync(vsync_at, period))
    }

    fn set_occluded(&self, occluded: bool) -> bool {
        self.occluded.swap(occluded, Ordering::AcqRel) != occluded
    }

    fn occluded(&self) -> bool {
        self.occluded.load(Ordering::Acquire)
    }

    fn set_atlas_participating(&self, participating: bool) {
        self.atlas_participating
            .store(participating, Ordering::Release);
    }

    fn atlas_participating(&self) -> bool {
        self.atlas_participating.load(Ordering::Acquire)
    }

    fn publish_atlas_participation(&self, occluded: bool, force_present: bool) -> bool {
        let skip = occluded && !force_present;
        self.set_atlas_participating(!skip);
        skip
    }

    fn publish_frame(&self, request: FrameRequest) {
        let mut state = self.lock();
        if state.shutdown || state.terminated {
            return;
        }
        state.frame.publish(request);
        drop(state);
        self.wake();
    }

    fn queue_atlas(
        &self,
        kind: AtlasKind,
        layer: u16,
        spec: crate::render::AtlasArraySpec,
        pixels: &[u8],
        rects: DirtyRects,
    ) -> bool {
        let index = kind.index() as usize;
        assert!(
            u32::from(layer) < spec.layers,
            "atlas layer {layer} out of range for {kind:?}"
        );
        let bit = 1u32 << u32::from(layer);
        let pixels = pixels.to_vec();
        let mut state = self.lock();
        if state.shutdown || state.terminated {
            return false;
        }
        self.atlas_pending[index].fetch_or(bit, Ordering::Release);
        state.atlas.queue(kind, layer, spec, pixels, rects);
        true
    }

    fn set_background(&self, rgba: [f32; 4]) {
        let mut state = self.lock();
        if state.shutdown || state.terminated {
            return;
        }
        state.background = Some(rgba);
        drop(state);
        self.wake();
    }

    fn take_background(&self) -> Option<[f32; 4]> {
        self.lock().background.take()
    }

    fn request_composition_rebuild(&self) -> bool {
        if !self.alive() {
            return false;
        }
        self.composition_rebuild.store(true, Ordering::Release);
        self.wake();
        true
    }

    fn take_composition_rebuild_request(&self) -> bool {
        self.composition_rebuild.swap(false, Ordering::AcqRel)
    }

    fn publish_presented(&self, surface: (u32, u32)) {
        let packed = pack_size(surface);
        if self.presented.swap(packed, Ordering::AcqRel) != packed {
            self.notify_ui();
        }
    }

    fn note_renderer_rebuilt(&self) {
        self.reset_epoch.fetch_add(1, Ordering::AcqRel);
    }

    fn note_device_recovered(&self) {
        {
            let mut state = self.lock();
            state.atlas.clear();
            for pending in &self.atlas_pending {
                pending.store(0, Ordering::Release);
            }
        }
        self.reset_epoch.fetch_add(1, Ordering::AcqRel);
    }

    fn notify_ui(&self) {
        #[cfg(test)]
        self.notify_ui_calls.fetch_add(1, Ordering::AcqRel);
        let posted = unsafe {
            PostMessageW(
                Some(HWND(self.hwnd as *mut core::ffi::c_void)),
                WM_APP_COMPOSITION_WAKE,
                WPARAM(0),
                LPARAM(0),
            )
        };
        if posted.is_ok() {
            return;
        }
        if self.thread != 0 {
            let posted = unsafe {
                PostThreadMessageW(self.thread, WM_APP_COMPOSITION_WAKE, WPARAM(0), LPARAM(0))
            };
            if posted.is_ok() {
                return;
            }
        }
        self.composition_pending.store(true, Ordering::Release);
    }

    fn take_composition_pending(&self) -> bool {
        self.composition_pending.swap(false, Ordering::AcqRel)
    }

    fn has_pending_frame(&self) -> bool {
        self.lock().frame.has_pending()
    }

    fn take_frame(&self) -> Option<FrameRequest> {
        self.lock().frame.take()
    }

    fn take_atlas(&self) -> Vec<AtlasUpload> {
        self.lock().atlas.take()
    }

    fn atlas_uploaded(&self, kind: AtlasKind) {
        self.atlas_pending[kind.index() as usize].store(0, Ordering::Release);
    }

    fn atlas_idle(&self, kind: AtlasKind) -> bool {
        self.atlas_pending[kind.index() as usize].load(Ordering::Acquire) == 0
    }

    fn mark_ready(&self) {
        self.ready.store(true, Ordering::Release);
    }

    fn resources_ready(&self) -> bool {
        self.ready.load(Ordering::Acquire)
    }

    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    fn note_target_bytes(&self, bytes: u64) {
        self.target_bytes.store(bytes, Ordering::Release);
    }

    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    fn note_memory_breakdown(&self, breakdown: crate::window::resources::GpuMemoryBreakdown) {
        if let Ok(mut slot) = self.memory_breakdown.lock() {
            *slot = breakdown;
        }
    }

    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    fn memory_breakdown(&self) -> crate::window::resources::GpuMemoryBreakdown {
        self.memory_breakdown.lock().map_or_else(
            |_| crate::window::resources::GpuMemoryBreakdown::default(),
            |value| *value,
        )
    }

    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    fn target_bytes(&self) -> u64 {
        self.target_bytes.load(Ordering::Acquire)
    }

    #[cfg(any(test, feature = "test-support"))]
    fn note_layer_pool_report(&self, report: PoolMemoryReport) {
        if let Ok(mut slot) = self.layer_pool.lock() {
            *slot = Some(report);
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    fn layer_pool_report(&self) -> Option<PoolMemoryReport> {
        self.layer_pool.lock().ok().and_then(|slot| *slot)
    }

    #[cfg(test)]
    fn notify_ui_calls(&self) -> u64 {
        self.notify_ui_calls.load(Ordering::Acquire)
    }

    fn shutdown_requested(&self) -> bool {
        self.lock().shutdown
    }

    fn publish_feedback(&self, feedback: FrameFeedback) {
        self.lock().feedback = Some(feedback);
    }

    fn publish_error(&self, error: EngineError) {
        let mut state = self.lock();
        state.feedback = None;
        state.error = Some(error);
    }

    fn publish_panic(&self) {
        let mut state = self.lock();
        state.feedback = None;
        if state.error.is_none() {
            state.error = Some(EngineError::AppInit {
                detail: SmolStr::new_static("kytrix-d3d12 thread panicked"),
            });
        }
        state.terminated = true;
    }

    fn take_feedback(&self) -> Option<FrameFeedback> {
        self.lock().feedback.take()
    }

    fn take_error(&self) -> Option<EngineError> {
        self.lock().error.take()
    }

    fn mark_terminated(&self) {
        self.lock().terminated = true;
    }

    fn request_shutdown(&self) {
        self.lock().shutdown = true;
        unsafe {
            let _ = SetEvent(self.stop);
        }
        self.wake();
    }
}

struct SubmittedFrame {
    index: FrameIndex,
    stats: RenderStats,
    samples: Vec<GpuTimerSample>,
    published_at: Instant,
    presented: Option<Instant>,
    signal_value: u64,
    slot: usize,
    surface: (u32, u32),
}

struct FrameStatisticsClock {
    frequency: i64,
    anchor: OnceLock<(i64, Instant)>,
    last_sync: Option<(u32, i64)>,
    period_qpc: Option<i64>,
    samples: u64,
    failures: u64,
    warned: bool,
}

#[derive(Clone, Copy)]
struct PresentSample {
    stats: DXGI_FRAME_STATISTICS,
    latest: Option<Instant>,
    period_qpc: Option<i64>,
    anchor_qpc: i64,
    anchor: Instant,
    frequency: i64,
}

impl PresentSample {
    fn flip_instant(&self, present_id: u32) -> Option<Instant> {
        let qpc = presented_qpc_for_present(
            present_id,
            self.stats.PresentCount,
            self.stats.PresentRefreshCount,
            self.stats.SyncRefreshCount,
            self.stats.SyncQPCTime,
            self.period_qpc,
        )?;
        qpc_instant(
            qpc,
            self.anchor_qpc,
            self.anchor,
            Instant::now(),
            self.frequency,
        )
    }
}

impl FrameStatisticsClock {
    fn new() -> Self {
        let mut frequency = 0i64;
        let frequency =
            unsafe { QueryPerformanceFrequency(&mut frequency) }.map_or(0, |()| frequency);
        Self {
            frequency,
            anchor: OnceLock::new(),
            last_sync: None,
            period_qpc: None,
            samples: 0,
            failures: 0,
            warned: false,
        }
    }

    fn anchor(&self) -> Option<(i64, Instant)> {
        if let Some(anchor) = self.anchor.get() {
            return Some(*anchor);
        }
        let mut counter = 0i64;
        unsafe { QueryPerformanceCounter(&mut counter) }.ok()?;
        let anchor = (counter, Instant::now());
        Some(*self.anchor.get_or_init(|| anchor))
    }

    fn observe(&mut self, stats: Option<DXGI_FRAME_STATISTICS>) -> Option<PresentSample> {
        let Some(stats) = stats else {
            self.failures = self.failures.saturating_add(1);
            self.warn_if_unavailable();
            return None;
        };
        self.samples = self.samples.saturating_add(1);
        let current = (stats.SyncRefreshCount, stats.SyncQPCTime);
        if let Some(previous) = self.last_sync
            && let Some(period) = refresh_period_qpc(previous, current, self.frequency)
        {
            self.period_qpc = Some(period);
        }
        self.last_sync = Some(current);
        let (anchor_qpc, anchor) = self.anchor()?;
        let mut sample = PresentSample {
            stats,
            latest: None,
            period_qpc: self.period_qpc,
            anchor_qpc,
            anchor,
            frequency: self.frequency,
        };
        sample.latest = sample.flip_instant(stats.PresentCount);
        Some(sample)
    }

    fn warn_if_unavailable(&mut self) {
        if self.warned || self.samples > 0 || self.failures < 60 {
            return;
        }
        self.warned = true;
        eprintln!(
            "kytrix: IDXGISwapChain::GetFrameStatistics unavailable on this display; \
             FrameFeedback::presented_at stays None (no fabricated timestamps)"
        );
    }
}

struct FlipAwaiter {
    index: FrameIndex,
    present_count: u32,
    published_at: Instant,
    requested_at: Instant,
}

fn publish_frame_flips(
    awaiting: &mut VecDeque<FlipAwaiter>,
    sample: Option<PresentSample>,
    shared: &Shared,
) {
    if let Some(sample) = sample {
        for _ in 0..awaiting.len() {
            let Some(front) = awaiting.front() else {
                break;
            };
            if front.present_count > sample.stats.PresentCount {
                break;
            }
            let Some(at) = sample.flip_instant(front.present_count) else {
                break;
            };
            let front = awaiting.pop_front().expect("front was checked above");
            if at < front.published_at {
                continue;
            }
            shared.publish_flip(
                front.index,
                PresentFlip {
                    at,
                    present_count: front.present_count,
                    present_refresh_count: sample.stats.PresentRefreshCount,
                    sync_refresh_count: sample.stats.SyncRefreshCount,
                    sync_qpc_time: sample.stats.SyncQPCTime,
                    sync_gpu_time: sample.stats.SyncGPUTime,
                },
            );
        }
    }
    let now = Instant::now();
    while awaiting.front().is_some_and(|front| {
        now.saturating_duration_since(front.requested_at) > PRESENT_FLIP_TIMEOUT
    }) {
        let _ = awaiting.pop_front();
    }
}

fn resolve_frame_flips(
    renderer: &GpuRenderer,
    statistics: &mut FrameStatisticsClock,
    awaiting: &mut VecDeque<FlipAwaiter>,
    shared: &Shared,
) {
    if awaiting.is_empty() {
        return;
    }
    let sample = statistics.observe(renderer.frame_statistics());
    publish_frame_flips(awaiting, sample, shared);
}

fn device_lost_for_boundary(renderer: Option<&GpuRenderer>) -> bool {
    renderer.is_some_and(|current| current.check_device_lost().is_some())
}

fn fatal_disposition(
    error: &EngineError,
    device_lost: bool,
    dcomp_invalid: bool,
) -> FatalDisposition {
    if matches!(error, EngineError::DeviceLost { .. }) || device_lost {
        FatalDisposition::DeviceLost
    } else if dcomp_invalid && matches!(error, EngineError::Composition { .. }) {
        FatalDisposition::CompositionInvalid
    } else {
        FatalDisposition::Fatal
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FatalDisposition {
    Fatal,
    DeviceLost,
    CompositionInvalid,
}

const COMPOSITION_RECOVERY_WINDOW: Duration = Duration::from_secs(5);
const MAX_COMPOSITION_REBUILDS: usize = 3;

struct CompositionRecovery {
    rebuilds: VecDeque<Instant>,
}

impl CompositionRecovery {
    fn new() -> Self {
        Self {
            rebuilds: VecDeque::with_capacity(MAX_COMPOSITION_REBUILDS),
        }
    }

    fn allow_rebuild(&mut self) -> bool {
        let now = Instant::now();
        while self
            .rebuilds
            .front()
            .is_some_and(|at| now.duration_since(*at) >= COMPOSITION_RECOVERY_WINDOW)
        {
            self.rebuilds.pop_front();
        }
        if self.rebuilds.len() >= MAX_COMPOSITION_REBUILDS {
            return false;
        }
        self.rebuilds.push_back(now);
        true
    }
}

fn composition_rebuild_exhausted() -> EngineError {
    EngineError::Composition {
        detail: format_smolstr!(
            "DirectComposition device stayed invalid after {MAX_COMPOSITION_REBUILDS} rebuilds within {COMPOSITION_RECOVERY_WINDOW:?}"
        ),
    }
}

fn recover_device(
    renderer: &mut Option<GpuRenderer>,
    submitted: &mut VecDeque<SubmittedFrame>,
    shared: &Shared,
    recover: impl FnOnce(GpuRenderer) -> Result<GpuRenderer, EngineError>,
) -> bool {
    submitted.clear();
    let current = renderer.take().expect("renderer is present until teardown");
    match recover(current) {
        Ok(recovered) => {
            crate::render::windows::diagnostics::device_recovered();
            *renderer = Some(recovered);
            shared.note_device_recovered();
            true
        }
        Err(fatal) => {
            shared.publish_error(fatal);
            false
        }
    }
}

fn gpu_loop(renderer: GpuRenderer, shared: Arc<Shared>) {
    enter_gpu_thread();
    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    shared.note_target_bytes(renderer.gpu_target_bytes());
    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    shared.note_memory_breakdown(renderer.gpu_memory_breakdown());
    #[cfg(any(test, feature = "test-support"))]
    shared.note_layer_pool_report(renderer.layer_pool_report());
    let guard = PanicGuard::new(Arc::clone(&shared));
    let mut renderer = Some(renderer);
    let mut submitted = VecDeque::with_capacity(MAX_FRAMES_IN_FLIGHT);
    let mut composition_recovery = CompositionRecovery::new();
    loop {
        let result = run_gpu_loop(
            renderer
                .as_mut()
                .expect("renderer is present until teardown"),
            &shared,
            &mut submitted,
            &mut composition_recovery,
        );
        match result {
            Ok(()) => break,
            Err(error) => {
                let device_lost = match &error {
                    EngineError::DeviceLost { .. } => true,
                    _ => device_lost_for_boundary(renderer.as_ref()),
                };
                let dcomp_invalid = !device_lost
                    && renderer.as_ref().is_some_and(|current| {
                        current.composition_state() == CompositionState::Invalid
                    });
                match fatal_disposition(&error, device_lost, dcomp_invalid) {
                    FatalDisposition::Fatal => {
                        shared.publish_error(error);
                        break;
                    }
                    FatalDisposition::DeviceLost => {
                        if !recover_device(
                            &mut renderer,
                            &mut submitted,
                            &shared,
                            GpuRenderer::recover,
                        ) {
                            break;
                        }
                        if shared.shutdown_requested() {
                            break;
                        }
                    }
                    FatalDisposition::CompositionInvalid => {
                        if !composition_recovery.allow_rebuild() {
                            shared.publish_error(composition_rebuild_exhausted());
                            break;
                        }
                        let current = renderer
                            .as_mut()
                            .expect("renderer is present until teardown");
                        match current.rebuild_composition() {
                            Ok(()) => {
                                crate::render::windows::diagnostics::composition_recovered();
                                shared.note_renderer_rebuilt();
                            }
                            Err(fatal) => {
                                shared.publish_error(fatal);
                                break;
                            }
                        }
                    }
                }
            }
        }
    }
    drop(renderer.take());
    shared.mark_terminated();
    shared.notify_ui();
    guard.disarm();
}

struct DisplayRecovery {
    seen: u64,
    pending: Option<u64>,
    attempts: u32,
}

impl DisplayRecovery {
    fn new() -> Self {
        Self {
            seen: display::epoch(),
            pending: None,
            attempts: 0,
        }
    }
}

fn recover_display_change(
    renderer: &mut GpuRenderer,
    shared: &Shared,
    state: &mut DisplayRecovery,
) -> Result<bool, EngineError> {
    let epoch = display::epoch();
    if epoch == state.seen {
        return Ok(false);
    }
    if state.pending != Some(epoch) {
        state.pending = Some(epoch);
        state.attempts = 0;
    }
    match renderer.rebuild_target() {
        Ok(true) => {}
        Ok(false) => return Ok(false),
        Err(error) => {
            if let Some(lost) = renderer.check_device_lost() {
                return Err(lost);
            }
            state.attempts += 1;
            if state.attempts > DISPLAY_REBUILD_ATTEMPTS {
                return Err(error);
            }
            std::thread::sleep(DISPLAY_REBUILD_BACKOFF);
            return Ok(false);
        }
    }
    state.seen = epoch;
    state.pending = None;
    state.attempts = 0;
    shared.note_renderer_rebuilt();
    crate::render::windows::diagnostics::display_recovered();
    Ok(true)
}

fn run_gpu_loop(
    renderer: &mut GpuRenderer,
    shared: &Shared,
    submitted: &mut VecDeque<SubmittedFrame>,
    composition_recovery: &mut CompositionRecovery,
) -> Result<(), EngineError> {
    let mut atlas_awaiting = [false; 3];
    let mut display_recovery = DisplayRecovery::new();
    let mut force_present = false;
    let mut statistics = FrameStatisticsClock::new();
    let mut awaiting_flips: VecDeque<FlipAwaiter> = VecDeque::new();
    let mut deferred_request: Option<FrameRequest> = None;
    let mut pacer = Pacer::new(shared.refresh_period());
    let mut clock = CompositorClock::new();
    let mut last_tick_at: Option<Instant> = None;
    let mut last_token_at: Option<Instant> = None;
    let mut clock_failures = 0u32;
    let mut present_budget = PresentBudget::default();
    let hwnd = HWND(shared.hwnd as *mut core::ffi::c_void);
    loop {
        drain_completed(renderer, shared, submitted, &mut statistics);
        #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
        shared.note_target_bytes(renderer.gpu_target_bytes());
        #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
        shared.note_memory_breakdown(renderer.gpu_memory_breakdown());
        #[cfg(any(test, feature = "test-support"))]
        shared.note_layer_pool_report(renderer.layer_pool_report());
        resolve_frame_flips(renderer, &mut statistics, &mut awaiting_flips, shared);
        if shared.shutdown_requested() {
            return Ok(());
        }
        if shared.take_composition_rebuild_request() {
            match renderer.composition_state() {
                CompositionState::Valid | CompositionState::WindowClosed => {}
                CompositionState::Invalid => {
                    if !composition_recovery.allow_rebuild() {
                        return Err(composition_rebuild_exhausted());
                    }
                    renderer.rebuild_composition()?;
                    diagnostics::composition_recovered();
                    shared.note_renderer_rebuilt();
                    clock.invalidate_display();
                    force_present = true;
                }
            }
        }
        if recover_display_change(renderer, shared, &mut display_recovery)? {
            clock.invalidate_display();
            force_present = true;
        }
        if let Some(rgba) = shared.take_background() {
            renderer.set_background_color(rgba);
            renderer.refresh_background()?;
        }
        let occluded = renderer.window_occluded() || clock.suspended();
        if shared.set_occluded(occluded) {
            shared.notify_ui();
        }
        if shared.publish_atlas_participation(occluded, force_present) {
            diagnostics::occluded_skipped();
            pacer.park();
            let plan = pacer::occluded_wait_plan();
            let handles = wait_handles(shared, renderer.waitable(), &plan);
            let wake = clock.wait(&handles[..plan.handles().len()], &plan);
            if matches!(wake, WaitWake::Stop) || shared.shutdown_requested() {
                return Ok(());
            }
            if clock.suspended() {
                clock.poll_resumed();
            }
            if let WaitWake::Failed(code) = wake {
                return Err(EngineError::AppInit {
                    detail: format_smolstr!(
                        "WaitForMultipleObjects(occluded park) failed: {code:#010X}"
                    ),
                });
            }
            continue;
        }
        force_present = false;
        let clock_active = pacer::clock_active(shared.wants_begin_frame(), true, false);
        let plan = pacer::wait_plan(
            clock_active,
            renderer.waitable().is_some(),
            shared.has_pending_frame() || deferred_request.is_some(),
            !awaiting_flips.is_empty(),
            pacer.last_period(),
        );
        if !plan.clock() && plan.timeout().is_none() {
            pacer.park();
        }
        let handles = wait_handles(shared, renderer.waitable(), &plan);
        if plan.clock() {
            diagnostics::compositor_clock_used();
        }
        let wake = clock.wait(&handles[..plan.handles().len()], &plan);
        clock.note_wake(wake);
        if matches!(wake, WaitWake::Stop) || shared.shutdown_requested() {
            return Ok(());
        }
        match wake {
            WaitWake::Stop => return Ok(()),
            WaitWake::Completion => drain_completed(renderer, shared, submitted, &mut statistics),
            WaitWake::Occluded => {
                diagnostics::occluded_wait();
                continue;
            }
            WaitWake::Failed(code) => {
                diagnostics::clock_anomaly();
                if !plan.clock() {
                    return Err(EngineError::AppInit {
                        detail: format_smolstr!("WaitForMultipleObjects failed: {code:#010X}"),
                    });
                }
                clock_failures = clock_failures.saturating_add(1);
                if let Some(error) = renderer.check_device_lost() {
                    return Err(error);
                }
                if clock_failures > MAX_CLOCK_FAILURES {
                    return Err(EngineError::AppInit {
                        detail: format_smolstr!(
                            "DCompositionWaitForCompositorClock failed {clock_failures} times: {code:#010X}"
                        ),
                    });
                }
            }
            WaitWake::Timeout if plan.clock() => {
                clock_failures = 0;
                diagnostics::clock_timeout();
            }
            WaitWake::Clock | WaitWake::Work | WaitWake::PresentBudget | WaitWake::Timeout => {
                clock_failures = 0;
            }
        }
        let mut advanced = false;
        if let Some(frame_id) = clock.observe_created()
            && pacer.observe_frame_id(frame_id).is_some()
        {
            advanced = true;
            let gaps = pacer.take_frame_id_gaps();
            if gaps > 0 {
                diagnostics::frame_id_gaps(gaps);
            }
            diagnostics::compositor_clock_tick();
        }
        if shared.wants_begin_frame()
            && let Some(frame_id) = clock.created()
        {
            let now = Instant::now();
            let observation = clock.observe(hwnd, frame_id, now);
            let choice = pacer::choose_timeline(
                observation.presentation,
                observation.global,
                pacer.last_period(),
                now,
            );
            if choice.source == TimelineSource::Fallback || observation.degraded {
                diagnostics::clock_anomaly();
            }
            if choice.mismatch {
                diagnostics::target_mismatch();
            }
            if let Some(tick) = pacer.tick(choice, now) {
                if tick.late_advance > 0 {
                    diagnostics::late_deadline();
                }
                emit_begin_frame(shared, &tick, &mut last_tick_at);
                last_token_at = Some(now);
            } else if last_token_at
                .is_some_and(|at| now.saturating_duration_since(at) >= pacer.last_period() * 2)
                && let Some(tick) = pacer.timeout_tick(now)
            {
                diagnostics::synthetic_tick();
                emit_begin_frame(shared, &tick, &mut last_tick_at);
                last_token_at = Some(now);
            }
        }
        if plan.clock()
            && wake == WaitWake::Timeout
            && !advanced
            && shared.wants_begin_frame()
            && let Some(tick) = pacer.timeout_tick(Instant::now())
        {
            diagnostics::synthetic_tick();
            emit_begin_frame(shared, &tick, &mut last_tick_at);
        }
        if shared.has_pending_frame()
            && let Some(request) = shared.take_frame()
        {
            drain_completed(renderer, shared, submitted, &mut statistics);
            let request = request.expand(Instant::now())?;
            deferred_request = Some(match deferred_request.take() {
                Some(previous) => request.merge_dropped(previous),
                None => request,
            });
        }
        let Some(request) = deferred_request.take() else {
            continue;
        };
        let budget_ready = wake == WaitWake::PresentBudget || renderer.present_budget_ready();
        let decision = present_budget.observe(budget_ready);
        if !budget_ready && wake == WaitWake::Timeout {
            diagnostics::present_budget_timeout();
            if let Some(error) = renderer.check_device_lost() {
                return Err(error);
            }
        }
        if decision == PresentBudgetDecision::Deferred {
            deferred_request = Some(request);
            continue;
        }
        if let Some(rgba) = shared.take_background() {
            renderer.set_background_color(rgba);
            renderer.refresh_background()?;
        }
        for upload in shared.take_atlas() {
            atlas_awaiting[upload.kind.index() as usize] = true;
            renderer.queue_atlas_upload(
                upload.kind,
                upload.layer,
                upload.spec,
                upload.pixels,
                upload.rects,
            );
        }
        renderer.set_content_size(request.surface)?;
        renderer.set_scale(request.scale);
        let replace = shared.has_pending_frame();
        let mut draw_plan = request.plan;
        let mut attempts = 0u32;
        let mut full_records = 0u32;
        loop {
            let slot = renderer.acquire_slot();
            match renderer.wait_slot_fence(slot)? {
                WaitOutcome::Signaled => {}
                WaitOutcome::TimedOut => {
                    attempts += 1;
                    if attempts >= MAX_FRAMES_IN_FLIGHT as u32 {
                        break;
                    }
                    continue;
                }
            }
            let mut frame = FramePlan::new(draw_plan, renderer.is_fresh());
            match renderer.submit_frame(&request, &mut frame, slot, replace) {
                Ok(submission) => {
                    for (index, awaiting) in atlas_awaiting.iter_mut().enumerate() {
                        if std::mem::take(awaiting) {
                            shared.atlas_uploaded(crate::paint::atlas::ATLAS_KINDS[index]);
                        }
                    }
                    let sample = statistics.observe(renderer.frame_statistics());
                    let presented = sample.and_then(|sample| sample.latest);
                    submitted.push_back(SubmittedFrame {
                        index: request.index,
                        stats: submission.stats,
                        samples: submission.samples,
                        published_at: request.published_at,
                        presented,
                        signal_value: slot.signal_value,
                        slot: slot.index,
                        surface: request.surface,
                    });
                    if let Some(present_count) = submission.present_count {
                        awaiting_flips.push_back(FlipAwaiter {
                            index: request.index,
                            present_count,
                            published_at: request.published_at,
                            requested_at: Instant::now(),
                        });
                    }
                    publish_frame_flips(&mut awaiting_flips, sample, shared);
                    renderer.set_completion_event(slot.signal_value, shared.completion)?;
                    break;
                }
                Err(FrameSubmitError::NeedsResize) => {
                    attempts += 1;
                    if attempts > RESIZE_ATTEMPTS {
                        return Err(EngineError::Swapchain {
                            detail: smol_str::SmolStr::new_static(
                                "Present1 kept reporting an out-of-date swapchain after resizing",
                            ),
                        });
                    }
                    renderer.resize_target()?;
                    draw_plan = Plan::Full;
                    continue;
                }
                Err(FrameSubmitError::RetryFull) => {
                    full_records += 1;
                    if full_records > FULL_RECORD_ATTEMPTS {
                        return Err(EngineError::Swapchain {
                            detail: smol_str::SmolStr::new_static(
                                "Present1 kept rejecting the frame after a full re-record",
                            ),
                        });
                    }
                    draw_plan = Plan::Full;
                    continue;
                }
                Err(FrameSubmitError::Fatal(error)) => return Err(error),
            }
        }
    }
}

fn drain_completed(
    renderer: &mut GpuRenderer,
    shared: &Shared,
    submitted: &mut VecDeque<SubmittedFrame>,
    statistics: &mut FrameStatisticsClock,
) {
    let completed = renderer.completed_value();
    let mut observed = false;
    while submitted
        .front()
        .is_some_and(|frame| frame.signal_value <= completed)
    {
        let frame = submitted.pop_front().expect("front was checked above");
        let mut samples = frame.samples;
        if let Some(sample) = renderer.resolve_frame_timer(frame.slot) {
            samples.push(sample);
        }
        let completed_at = Instant::now();
        let mut presented = frame.presented;
        if submitted.is_empty()
            && let Some(refreshed) = statistics
                .observe(renderer.frame_statistics())
                .and_then(|sample| sample.latest)
        {
            presented = Some(presented.map_or(refreshed, |known| known.max(refreshed)));
        }
        let presented_at = clamp_presented_at(presented, completed_at);
        shared.publish_feedback(FrameFeedback {
            index: frame.index,
            stats: frame.stats,
            samples,
            completed_at,
            latency: completed_at.saturating_duration_since(frame.published_at),
            presented_at,
        });
        shared.publish_presented(frame.surface);
        observed = true;
    }
    if observed {
        renderer.release_completed();
    }
}

fn wait_handles(shared: &Shared, budget: Option<HANDLE>, plan: &WaitPlan) -> [HANDLE; 4] {
    let mut handles = [shared.work; 4];
    for (slot, handle) in handles.iter_mut().zip(plan.handles()) {
        *slot = match handle {
            WaitHandle::Work => shared.work,
            WaitHandle::Completion => shared.completion,
            WaitHandle::PresentBudget => budget.expect("present budget waitable"),
            WaitHandle::Stop => shared.stop,
        };
    }
    handles
}

fn emit_begin_frame(shared: &Shared, tick: &ClockTick, last_tick_at: &mut Option<Instant>) {
    let now = Instant::now();
    if tick.synthetic {
        *last_tick_at = Some(now);
    } else if let Some(previous) = last_tick_at.replace(now) {
        diagnostics::clock_tick_gap(now.saturating_duration_since(previous));
    }
    diagnostics::clock_period(tick.period);
    if shared.note_begin_frame(tick.vsync_at, tick.period) {
        shared.notify_ui();
    }
}

const MAX_CLOCK_FAILURES: u32 = 60;
const DISPLAY_REBUILD_ATTEMPTS: u32 = 5;
const DISPLAY_REBUILD_BACKOFF: Duration = Duration::from_millis(200);
const RESIZE_ATTEMPTS: u32 = 2;
const FULL_RECORD_ATTEMPTS: u32 = 1;
const MAX_PENDING_FLIPS: usize = 32;
const PRESENT_FLIP_TIMEOUT: Duration = Duration::from_millis(400);

const JOIN_TIMEOUT_MS: u32 = 250;
const JOIN_HANG_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

fn join_with_message_pump(thread: JoinHandle<()>) {
    let handle = HANDLE(thread.as_raw_handle());
    let mut quit = None;
    let deadline = std::time::Instant::now() + JOIN_HANG_TIMEOUT;
    loop {
        let wait = unsafe {
            MsgWaitForMultipleObjects(Some(&[handle]), false, JOIN_TIMEOUT_MS, QS_ALLINPUT)
        };
        if wait == WAIT_OBJECT_0 {
            let _ = thread.join();
            break;
        }
        if wait.0 == WAIT_OBJECT_0.0 + 1 {
            quit = pump_messages().or(quit);
            continue;
        }
        if wait.0 == WAIT_TIMEOUT.0 {
            if std::time::Instant::now() >= deadline {
                eprintln!(
                    "kytrix: kytrix-d3d12 thread did not exit within {:?}; detaching it (GPU likely lost)",
                    JOIN_HANG_TIMEOUT
                );
                break;
            }
            quit = pump_messages().or(quit);
            continue;
        }
        eprintln!(
            "kytrix: MsgWaitForMultipleObjects while joining the kytrix-d3d12 thread failed: {:?} ({})",
            wait,
            std::io::Error::last_os_error()
        );
        break;
    }
    if let Some(code) = quit {
        unsafe { PostQuitMessage(code) };
    }
}

fn pump_messages() -> Option<i32> {
    let mut message = MSG::default();
    loop {
        let has_message = unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) };
        if !has_message.as_bool() {
            return None;
        }
        if message.message == WM_QUIT {
            return Some(message.wParam.0 as i32);
        }
        unsafe {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

fn pack_size(surface: (u32, u32)) -> u64 {
    (u64::from(surface.0) << 32) | u64::from(surface.1)
}

fn unpack_size(packed: u64) -> (u32, u32) {
    ((packed >> 32) as u32, packed as u32)
}

#[cfg(test)]
mod tests {
    use std::{
        collections::VecDeque,
        sync::{
            Arc, Mutex, OnceLock,
            atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
        },
        time::{Duration, Instant},
    };

    use smol_str::SmolStr;

    use super::{
        AtlasSlots, CompositionRecovery, DisplayRecovery, FatalDisposition, FrameSink, PanicGuard,
        Shared, State, StickyError, WindowFrameSink, fatal_disposition, pack_size, recover_device,
        recover_display_change, unpack_size, wait_handles,
    };
    use crate::{
        error::EngineError,
        math::dp,
        paint::atlas::AtlasKind,
        render::{
            DirtyRects,
            compositor::Plan,
            frame::LatestFrame,
            windows::{compositor::GpuRenderer, display},
        },
        window::{frame_clock::FrameClock, pacer},
    };

    fn spec(page: u32, layers: u32) -> crate::render::AtlasArraySpec {
        crate::render::AtlasArraySpec { page, layers }
    }

    fn dirty_rects(y0: u32, y1: u32) -> DirtyRects {
        let mut rects = DirtyRects::default();
        rects.mark(crate::math::DeviceRect::new(
            dp(0),
            dp(y0 as i32),
            dp(i32::MAX),
            dp(y1 as i32),
        ));
        rects
    }

    #[test]
    fn a_first_atlas_upload_keeps_its_dirty_rects() {
        let mut slots = AtlasSlots::new();
        slots.queue(
            AtlasKind::Glyph,
            0,
            spec(64, 1),
            vec![1, 2, 3],
            dirty_rects(4, 8),
        );
        slots.queue(
            AtlasKind::Image,
            1,
            spec(2048, 2),
            vec![4, 5],
            dirty_rects(0, 2),
        );
        let mut uploads = slots.take();
        assert_eq!(uploads.len(), 2, "字形 + 图片第 1 层");
        let image = uploads.pop().expect("image upload");
        assert_eq!(image.kind, AtlasKind::Image);
        assert_eq!(image.layer, 1);
        assert_eq!(image.spec, spec(2048, 2));
        assert_eq!(image.pixels, vec![4, 5]);
        assert_eq!(image.rects, dirty_rects(0, 2));
        let glyph = uploads.pop().expect("glyph upload");
        assert_eq!(glyph.layer, 0);
        assert_eq!(glyph.spec, spec(64, 1));
        assert_eq!(glyph.pixels, vec![1, 2, 3]);
        assert_eq!(glyph.rects, dirty_rects(4, 8));
        assert!(slots.take().is_empty(), "取走后槽位为空");
    }

    #[test]
    fn multiple_image_layers_can_be_queued_in_one_frame() {
        let mut slots = AtlasSlots::new();
        for layer in 0..4u16 {
            slots.queue(
                AtlasKind::Image,
                layer,
                spec(2048, 4),
                vec![layer as u8],
                dirty_rects(0, 1),
            );
        }
        let uploads = slots.take();
        assert_eq!(uploads.len(), 4);
        assert_eq!(
            uploads
                .iter()
                .map(|upload| upload.layer)
                .collect::<Vec<_>>(),
            vec![0, 1, 2, 3],
            "take 必须按层号升序返回"
        );
    }

    #[test]
    #[should_panic(expected = "atlas slot must be idle")]
    fn queueing_into_a_busy_atlas_slot_is_a_contract_violation() {
        let mut slots = AtlasSlots::new();
        slots.queue(
            AtlasKind::Glyph,
            0,
            spec(64, 1),
            vec![1, 2, 3],
            dirty_rects(4, 8),
        );
        slots.queue(
            AtlasKind::Glyph,
            0,
            spec(64, 1),
            vec![9, 9, 9],
            dirty_rects(16, 20),
        );
    }

    #[test]
    fn an_atlas_upload_stays_busy_until_it_is_recorded() {
        let shared = test_shared();
        assert!(shared.atlas_idle(AtlasKind::Glyph));
        assert!(shared.queue_atlas(
            AtlasKind::Glyph,
            0,
            spec(64, 1),
            &[1, 2, 3],
            dirty_rects(4, 8)
        ));

        let uploads = shared.take_atlas();
        assert_eq!(uploads.len(), 1);
        assert!(
            !shared.atlas_idle(AtlasKind::Glyph),
            "take 只是搬走上传，录制之前共享槽仍然是忙的"
        );

        shared.atlas_uploaded(AtlasKind::Glyph);
        assert!(
            shared.atlas_idle(AtlasKind::Glyph),
            "录制完成之后才允许下一次入队"
        );
    }

    #[test]
    fn image_atlas_is_busy_until_every_queued_layer_is_recorded() {
        let shared = test_shared();
        assert!(shared.atlas_idle(AtlasKind::Image));
        for layer in 0..4u16 {
            assert!(shared.queue_atlas(
                AtlasKind::Image,
                layer,
                spec(2048, 4),
                &[layer as u8; 4],
                dirty_rects(0, 1)
            ));
        }
        assert!(!shared.atlas_idle(AtlasKind::Image));
        assert_eq!(shared.take_atlas().len(), 4);
        assert!(!shared.atlas_idle(AtlasKind::Image));
        shared.atlas_uploaded(AtlasKind::Image);
        assert!(shared.atlas_idle(AtlasKind::Image));
    }

    #[test]
    fn a_device_recovery_clears_in_flight_and_queued_atlas_uploads() {
        let shared = test_shared();
        let sink = WindowFrameSink {
            shared: Arc::clone(&shared),
        };
        assert!(shared.queue_atlas(
            AtlasKind::Glyph,
            0,
            spec(64, 1),
            &[1, 2, 3],
            dirty_rects(4, 8)
        ));
        assert!(shared.queue_atlas(
            AtlasKind::Image,
            1,
            spec(2048, 2),
            &[4, 5],
            dirty_rects(0, 1)
        ));
        let in_flight = shared.take_atlas();
        assert_eq!(in_flight.len(), 2, "两笔上传已被 GPU 线程取走");
        assert_eq!(in_flight[0].kind, AtlasKind::Glyph);
        assert_eq!(in_flight[1].kind, AtlasKind::Image);
        assert!(
            !shared.atlas_idle(AtlasKind::Glyph),
            "取走但未录制的中途丢失也必须保持忙"
        );
        assert!(!shared.atlas_idle(AtlasKind::Image));
        assert!(
            shared.queue_atlas(
                AtlasKind::ColorGlyph,
                0,
                spec(64, 1),
                &[9, 9, 9],
                dirty_rects(0, 1)
            ),
            "第三种图集仍有排队未取走的上传"
        );
        assert!(!shared.atlas_idle(AtlasKind::ColorGlyph));

        shared.note_device_recovered();

        for kind in [AtlasKind::Glyph, AtlasKind::Image, AtlasKind::ColorGlyph] {
            assert!(
                shared.atlas_idle(kind),
                "设备恢复不得留下在飞 pending 位：{kind:?}"
            );
        }
        assert_eq!(
            sink.reset_epoch(),
            1,
            "设备恢复仍必须让 UI 触发整帧重发与图集重传"
        );
        assert!(
            shared.queue_atlas(
                AtlasKind::Glyph,
                0,
                spec(64, 1),
                &[7, 7, 7],
                dirty_rects(0, 1)
            ),
            "恢复后的新渲染器必须能重新接收同一层的上传"
        );
        assert!(!shared.atlas_idle(AtlasKind::Glyph));
        assert!(
            shared.queue_atlas(
                AtlasKind::ColorGlyph,
                0,
                spec(64, 1),
                &[8, 8, 8],
                dirty_rects(0, 1)
            ),
            "恢复必须清空排队中的上传槽，同一层才能再次入队"
        );
        assert!(!shared.atlas_idle(AtlasKind::ColorGlyph));
    }

    #[test]
    fn the_gpu_loop_device_recovery_clears_atlas_pending_state() {
        let shared = test_shared();
        let sink = WindowFrameSink {
            shared: Arc::clone(&shared),
        };
        assert!(shared.queue_atlas(
            AtlasKind::Glyph,
            0,
            spec(64, 1),
            &[1, 2, 3],
            dirty_rects(4, 8)
        ));
        assert!(shared.queue_atlas(
            AtlasKind::Image,
            1,
            spec(2048, 2),
            &[4, 5],
            dirty_rects(0, 1)
        ));
        assert_eq!(shared.take_atlas().len(), 2, "两笔上传已被 GPU 线程取走");
        assert!(shared.queue_atlas(
            AtlasKind::ColorGlyph,
            0,
            spec(64, 1),
            &[9, 9, 9],
            dirty_rects(0, 1)
        ));
        assert!(!shared.atlas_idle(AtlasKind::Glyph));

        let mut renderer =
            Some(GpuRenderer::new_warp_isolated_offscreen((16, 16)).expect("warp renderer"));
        let mut submitted = std::collections::VecDeque::new();
        let recovered = recover_device(&mut renderer, &mut submitted, &shared, |_stale| {
            GpuRenderer::new_warp_isolated_offscreen((16, 16))
        });

        assert!(recovered, "生产恢复处理器必须接受恢复后的渲染器");
        assert!(renderer.is_some(), "生产恢复处理器必须安装恢复后的渲染器");
        assert_eq!(
            sink.reset_epoch(),
            1,
            "设备恢复后 UI 必须整帧重发并重传图集"
        );
        for kind in [AtlasKind::Glyph, AtlasKind::Image, AtlasKind::ColorGlyph] {
            assert!(
                shared.atlas_idle(kind),
                "生产恢复路径不得留下在飞 pending 位：{kind:?}"
            );
        }
        assert!(
            shared.queue_atlas(
                AtlasKind::ColorGlyph,
                0,
                spec(64, 1),
                &[8, 8, 8],
                dirty_rects(0, 1)
            ),
            "生产恢复路径必须清空排队中的上传槽，同一层才能再次入队"
        );
    }

    #[test]
    fn the_latest_frame_merges_the_dropped_damage() {
        let mut frame = LatestFrame::new();
        assert!(!frame.has_pending());
        let request = |index: u32, plan: Plan| crate::render::frame::FrameRequest {
            index: crate::window::FrameIndex::from_raw(index),
            scene: None,
            present_deadline: None,
            content_epoch: 0,
            extra_plan: Plan::Idle,
            payload: crate::render::frame::FramePayload::empty(),
            plan,
            surface: (1, 1),
            scale: 1.0,
            published_at: std::time::Instant::now(),
        };
        frame.publish(request(1, Plan::Full));
        frame.publish(request(2, Plan::Idle));
        assert_eq!(frame.take().expect("frame").plan, Plan::Full);
    }

    #[test]
    fn sticky_errors_rebuild_the_same_variant() {
        let error = EngineError::DeviceLost {
            reason: SmolStr::new_static("DXGI_ERROR_DEVICE_REMOVED"),
            log_path: std::path::PathBuf::from("logs/dred.txt"),
        };
        let sticky = StickyError::capture(error);
        match sticky.to_error() {
            EngineError::DeviceLost { reason, log_path } => {
                assert_eq!(reason, "DXGI_ERROR_DEVICE_REMOVED");
                assert_eq!(log_path, std::path::PathBuf::from("logs/dred.txt"));
            }
            other => panic!("unexpected error: {other:?}"),
        }

        let sticky = StickyError::capture(EngineError::Swapchain {
            detail: SmolStr::new_static("Present1(1 dirty rects): 0x887A0001"),
        });
        let text = sticky.to_error().to_string();
        assert!(text.contains("Present1"), "{text}");

        let sticky = StickyError::capture(EngineError::Composition {
            detail: SmolStr::new_static("set_geometry: 0x8007000E"),
        });
        let text = sticky.to_error().to_string();
        assert!(text.contains("DirectComposition"), "{text}");
        assert!(text.contains("set_geometry"), "{text}");
    }

    fn test_shared() -> Arc<Shared> {
        let work =
            unsafe { windows::Win32::System::Threading::CreateEventW(None, false, false, None) }
                .expect("work event");
        let completion =
            unsafe { windows::Win32::System::Threading::CreateEventW(None, false, false, None) }
                .expect("completion event");
        let stop =
            unsafe { windows::Win32::System::Threading::CreateEventW(None, true, false, None) }
                .expect("stop event");
        Arc::new(Shared {
            state: Mutex::new(State::new()),
            work,
            completion,
            stop,
            hwnd: 0,
            thread: 0,
            presented: AtomicU64::new(pack_size((1, 1))),
            reset_epoch: AtomicU64::new(0),
            composition_pending: AtomicBool::new(false),
            composition_rebuild: AtomicBool::new(false),
            atlas_pending: [AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0)],
            atlas_participating: AtomicBool::new(true),
            occluded: AtomicBool::new(false),
            ready: AtomicBool::new(false),
            #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
            target_bytes: AtomicU64::new(0),
            #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
            memory_breakdown: Mutex::new(crate::window::resources::GpuMemoryBreakdown::default()),
            #[cfg(any(test, feature = "test-support"))]
            layer_pool: Mutex::new(None),
            #[cfg(test)]
            notify_ui_calls: AtomicU64::new(0),
            flips: Mutex::new(VecDeque::new()),
            clock: OnceLock::new(),
            refresh_nanos: AtomicU64::new(pacer::DEFAULT_PERIOD_NANOS),
        })
    }

    #[test]
    fn atlas_participation_follows_the_same_occlusion_decision() {
        let shared = test_shared();
        assert!(
            shared.publish_atlas_participation(true, false),
            "遮挡且非 force_present ⇒ 跳过渲染"
        );
        assert!(
            !shared.atlas_participating(),
            "跳过的窗口必须不参与扩层闸门（否则待上传位永久挡住其它窗口）"
        );
        assert!(
            !shared.publish_atlas_participation(false, false),
            "可见 ⇒ 不跳过"
        );
        assert!(shared.atlas_participating(), "可见窗口必须参与扩层闸门");
        assert!(
            !shared.publish_atlas_participation(true, true),
            "force_present 放行 ⇒ 不跳过（恢复后的第一帧必须出帧）"
        );
        assert!(
            shared.atlas_participating(),
            "放行的那一帧同样参与（与 take_frame 的实际行为一致）"
        );
    }

    #[test]
    fn occlusion_is_published_to_the_ui_thread_only_on_change() {
        let shared = test_shared();
        assert!(!shared.occluded(), "初始必须可见");
        assert!(shared.set_occluded(true), "进入遮挡必须唤醒 UI 停泊时钟");
        assert!(shared.occluded());
        assert!(!shared.set_occluded(true), "重复写入不得重复唤醒 UI");
        assert!(shared.set_occluded(false), "恢复可见必须唤醒 UI 恢复时钟");
        assert!(!shared.occluded());
    }

    #[test]
    fn a_renderer_rebuild_bumps_the_reset_epoch_the_sink_exposes() {
        let shared = test_shared();
        let sink = WindowFrameSink {
            shared: Arc::clone(&shared),
        };
        assert_eq!(sink.reset_epoch(), 0, "没有重建时不得要求整帧重发");
        shared.note_renderer_rebuilt();
        assert_eq!(sink.reset_epoch(), 1, "设备恢复必须让 UI 看到新代际");
        shared.note_renderer_rebuilt();
        assert_eq!(sink.reset_epoch(), 2, "连续两次重建必须各 +1");
    }

    #[test]
    fn the_fatal_boundary_rejudges_a_removed_device_before_publishing() {
        let removed = EngineError::DeviceLost {
            reason: SmolStr::new_static("DXGI_ERROR_DEVICE_REMOVED"),
            log_path: std::path::PathBuf::from("logs/dred.txt"),
        };
        assert_eq!(
            fatal_disposition(&removed, false, false),
            FatalDisposition::DeviceLost,
            "DeviceLost 本身已足够触发恢复"
        );
        assert_eq!(
            fatal_disposition(&removed, true, true),
            FatalDisposition::DeviceLost
        );

        let swapchain = EngineError::Swapchain {
            detail: SmolStr::new_static("ResizeBuffers(800x600): 0x887A0005"),
        };
        assert_eq!(
            fatal_disposition(&swapchain, false, false),
            FatalDisposition::Fatal,
            "设备健康时交换链错误必须保持致命（不无限恢复）"
        );
        assert_eq!(
            fatal_disposition(&swapchain, true, false),
            FatalDisposition::DeviceLost,
            "ResizeBuffers 在设备移除竞态下被包成 Swapchain 时仍必须恢复"
        );

        let composition = EngineError::Composition {
            detail: SmolStr::new_static("Device::Commit: 0x8007000E"),
        };
        assert_eq!(
            fatal_disposition(&composition, false, true),
            FatalDisposition::CompositionInvalid
        );
        assert_eq!(
            fatal_disposition(&composition, false, false),
            FatalDisposition::Fatal
        );
        assert_eq!(
            fatal_disposition(&composition, true, true),
            FatalDisposition::DeviceLost
        );

        let app_init = EngineError::AppInit {
            detail: SmolStr::new_static("d3d12 persist target missing"),
        };
        assert_eq!(
            fatal_disposition(&app_init, false, true),
            FatalDisposition::Fatal,
            "AppInit 不因 DComp 恰好 Invalid 而降级成 visual 重建"
        );
        let frame_pipeline = EngineError::FramePipeline {
            detail: SmolStr::new_static("compositor thread panicked"),
        };
        assert_eq!(
            fatal_disposition(&frame_pipeline, false, true),
            FatalDisposition::Fatal
        );
        assert_eq!(
            fatal_disposition(&swapchain, false, true),
            FatalDisposition::Fatal,
            "设备健康时交换链错误必须保持致命，即使 DComp 状态异常"
        );
    }

    #[test]
    fn composition_rebuilds_are_bounded_within_the_recovery_window() {
        let mut recovery = CompositionRecovery::new();
        assert!(recovery.allow_rebuild(), "第 1 次重建允许");
        assert!(recovery.allow_rebuild(), "第 2 次重建允许");
        assert!(recovery.allow_rebuild(), "第 3 次重建允许");
        assert!(
            !recovery.allow_rebuild(),
            "同一窗口内第 4 次重建必须被拒绝（否则 DWM 反复失效会变成每帧重建活锁）"
        );
        let error = super::composition_rebuild_exhausted();
        match error {
            EngineError::Composition { detail } => {
                assert!(detail.contains("3 rebuilds"), "{detail}");
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn a_display_change_rebuilds_the_target_and_clears_the_backoff() {
        let mut renderer = GpuRenderer::new_warp_offscreen((32, 32)).expect("warp renderer");
        let shared = test_shared();
        let sink = WindowFrameSink {
            shared: Arc::clone(&shared),
        };
        let mut recovery = DisplayRecovery::new();

        display::note_display_change();
        assert!(
            recover_display_change(&mut renderer, &shared, &mut recovery)
                .expect("display recovery"),
            "恢复后的第一帧必须放行（清遮挡退避）"
        );
        assert_eq!(sink.reset_epoch(), 1, "目标重建后 UI 必须整帧重发");
    }

    #[test]
    fn the_presented_size_wakes_the_ui_only_when_it_changes() {
        let shared = test_shared();
        assert_eq!(
            unpack_size(shared.presented.load(Ordering::Acquire)),
            (1, 1)
        );

        shared.publish_presented((800, 600));
        assert_eq!(
            unpack_size(shared.presented.load(Ordering::Acquire)),
            (800, 600)
        );
        let before = shared
            .presented
            .swap(pack_size((800, 600)), Ordering::AcqRel);
        assert_eq!(unpack_size(before), (800, 600));
        shared.publish_presented((640, 480));
        assert_eq!(
            unpack_size(shared.presented.load(Ordering::Acquire)),
            (640, 480)
        );
    }

    #[test]
    fn a_panicking_gpu_thread_publishes_an_error() {
        let shared = test_shared();
        let worker = Arc::clone(&shared);
        let hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(|_| {}));
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = PanicGuard::new(worker);
            panic!("injected gpu thread panic");
        }));
        std::panic::set_hook(hook);
        assert!(panicked.is_err(), "the guard must run during unwinding");

        let error = shared.take_error().expect("panic must reach poll()");
        match error {
            EngineError::AppInit { detail } => {
                assert_eq!(detail, "kytrix-d3d12 thread panicked");
            }
            other => panic!("unexpected error: {other:?}"),
        }
        assert!(
            !shared.shutdown_requested(),
            "a panic only terminates the thread, it does not fake a shutdown"
        );
    }

    #[test]
    fn a_panicking_gpu_thread_wakes_the_ui() {
        let shared = test_shared();
        let worker = Arc::clone(&shared);
        let hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(|_| {}));
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = PanicGuard::new(worker);
            panic!("injected gpu thread panic");
        }));
        std::panic::set_hook(hook);
        assert!(panicked.is_err(), "the guard must run during unwinding");
        assert_eq!(
            shared.notify_ui_calls(),
            1,
            "worker panic must notify the UI exactly once"
        );
        assert!(
            shared.take_error().is_some(),
            "panic error must stay visible to the next UI poll"
        );
    }

    #[test]
    fn a_terminated_gpu_worker_wakes_the_ui() {
        let shared = test_shared();
        shared.mark_terminated();
        shared.notify_ui();
        assert_eq!(
            shared.notify_ui_calls(),
            1,
            "fatal/device-lost teardown must notify the UI"
        );
    }

    #[test]
    fn a_normal_exit_does_not_overwrite_the_loop_error() {
        let shared = test_shared();
        shared.publish_error(EngineError::Swapchain {
            detail: SmolStr::new_static("content 3000x2000 exceeds the composition buffer"),
        });
        PanicGuard::new(Arc::clone(&shared)).disarm();
        match shared.take_error().expect("the loop error stays visible") {
            EngineError::Swapchain { detail } => {
                assert!(detail.contains("composition buffer"), "{detail}");
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn a_panic_keeps_an_already_published_error() {
        let shared = test_shared();
        shared.publish_error(EngineError::DeviceLost {
            reason: SmolStr::new_static("DXGI_ERROR_DEVICE_REMOVED"),
            log_path: std::path::PathBuf::from("logs/dred.txt"),
        });
        shared.publish_panic();
        match shared.take_error().expect("first error wins") {
            EngineError::DeviceLost { reason, .. } => {
                assert_eq!(reason, "DXGI_ERROR_DEVICE_REMOVED");
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn request_shutdown_signals_the_stop_wait_set() {
        let shared = test_shared();
        shared.request_shutdown();
        let wait =
            unsafe { windows::Win32::System::Threading::WaitForSingleObject(shared.stop, 0) };
        assert_eq!(
            wait,
            windows::Win32::Foundation::WAIT_OBJECT_0,
            "request_shutdown must break the GPU wait immediately"
        );
    }

    #[test]
    fn a_background_change_is_taken_exactly_once() {
        let shared = test_shared();
        shared.set_background([0.25, 0.5, 0.75, 1.0]);
        assert_eq!(
            shared.take_background(),
            Some([0.25, 0.5, 0.75, 1.0]),
            "the GPU thread takes the pending background color once"
        );
        assert_eq!(shared.take_background(), None, "take clears the slot");
    }

    #[test]
    fn a_background_change_after_shutdown_or_termination_is_dropped() {
        let shared = test_shared();
        shared.request_shutdown();
        shared.set_background([1.0, 0.0, 0.0, 1.0]);
        assert_eq!(
            shared.take_background(),
            None,
            "the GPU loop exits before applying a pending background color"
        );

        let terminated = test_shared();
        terminated.mark_terminated();
        terminated.set_background([0.0, 1.0, 0.0, 1.0]);
        assert_eq!(terminated.take_background(), None);
    }

    #[test]
    fn the_attached_clock_reports_begin_frames_on_vsync() {
        let shared = test_shared();
        assert!(!shared.wants_begin_frame(), "未接时钟不得要求产帧");
        let clock = FrameClock::default();
        shared.attach_clock(clock.clone());
        assert!(!shared.wants_begin_frame(), "空闲时钟不得要求产帧");
        assert!(clock.request_frame());
        assert!(shared.wants_begin_frame());
        let vsync_at = Instant::now();
        let period = Duration::from_nanos(8_333_333);
        assert!(
            shared.note_begin_frame(vsync_at, period),
            "有请求时 vsync 必须产帧"
        );
        let frame = clock.take_begin_frame().expect("必须产出 BeginFrame");
        assert_eq!(
            frame.present_deadline(),
            vsync_at + period,
            "present_deadline 必须等于 vsync + 本拍周期"
        );
        assert_eq!(shared.refresh_period(), period, "本拍周期必须被记住");
        assert!(
            !shared.note_begin_frame(vsync_at + period, period),
            "请求消费后无新请求不得再产帧"
        );
    }

    #[test]
    fn the_refresh_hint_sets_the_present_period() {
        let shared = test_shared();
        assert_eq!(
            shared.refresh_period(),
            Duration::from_nanos(pacer::DEFAULT_PERIOD_NANOS)
        );
        shared.note_refresh_hz(144.0);
        let period = shared.refresh_period();
        let hz = 1.0 / period.as_secs_f64();
        assert!((hz - 144.0).abs() < 0.01, "144Hz 必须换算成对应周期");
        shared.note_refresh_hz(0.0);
        assert_eq!(shared.refresh_period(), period, "非法刷新率必须忽略");
        shared.note_refresh_hz(f32::NAN);
        assert_eq!(shared.refresh_period(), period, "NaN 刷新率必须忽略");
    }

    #[test]
    fn an_unusable_refresh_hint_cannot_poison_the_present_period() {
        let shared = test_shared();
        shared.note_refresh_hz(120.0);
        let period = shared.refresh_period();
        assert_eq!(period, Duration::from_nanos(8_333_333));
        for hz in [
            0.0,
            -60.0,
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            1e-30,
            1e30,
        ] {
            shared.note_refresh_hz(hz);
            assert_eq!(
                shared.refresh_period(),
                period,
                "非法刷新率提示 {hz} 必须被忽略（不得产生 0ns/超长周期）"
            );
        }
        shared.note_refresh_hz(1.0);
        assert_eq!(
            shared.refresh_period(),
            pacer::MAX_PERIOD,
            "低于 24Hz 的提示必须 clamp 到 24Hz 周期"
        );
        shared.note_refresh_hz(1e9);
        assert_eq!(
            shared.refresh_period(),
            pacer::MIN_PERIOD,
            "高于 480Hz 的提示必须 clamp 到 480Hz 周期"
        );
    }

    #[test]
    fn the_wait_set_never_budget_waits_while_parked() {
        let shared = test_shared();
        let parked = pacer::wait_plan(false, false, false, false, pacer::DEFAULT_PERIOD);
        let handles = wait_handles(&shared, None, &parked);
        assert_eq!(
            &handles[..parked.handles().len()],
            &[shared.work, shared.completion, shared.stop],
            "Parked 只等工作/完成/停止，且 stop 必须在等待集合里"
        );
        let pacing = pacer::wait_plan(true, true, true, false, pacer::DEFAULT_PERIOD);
        let budget = shared.completion;
        let handles = wait_handles(&shared, Some(budget), &pacing);
        assert_eq!(
            &handles[..pacing.handles().len()],
            &[shared.work, shared.completion, budget, shared.stop],
            "Pacing + 待呈现帧必须一次多路等待 [work, completion, present 预算, stop]"
        );
        assert!(pacing.clock(), "Pacing 才允许等合成器时钟");
        assert_eq!(
            pacing.timeout(),
            Some(pacer::pacing_timeout(pacer::DEFAULT_PERIOD))
        );
        let clock_only = pacer::wait_plan(true, true, false, false, pacer::DEFAULT_PERIOD);
        let handles = wait_handles(&shared, Some(budget), &clock_only);
        assert_eq!(
            &handles[..clock_only.handles().len()],
            &[shared.work, shared.completion, shared.stop],
            "没有待呈现帧时不得把预算 handle 放进等待集合（避免消费掉预算）"
        );
    }
}
