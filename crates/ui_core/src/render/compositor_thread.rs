use std::{
    sync::{
        Arc, Condvar, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use smol_str::SmolStr;

use crate::{
    error::EngineError,
    render::{
        compose::{ComposeStats, WindowComposer},
        delta::{SceneDelta, absorb},
        frame::{FrameRequest, FrameSink},
    },
    window::WindowId,
};

pub(crate) const COMPOSITOR_THREAD_NAME: &str = "kytrix-compositor";

pub(crate) const MOTION_FRAME_INTERVAL: Duration = Duration::from_micros(8_333);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct CompositorCounters {
    pub frames: u64,
    pub absorbed: u64,
    pub encoded_chunks: usize,
    pub reused_segments: usize,
    pub inbox_latency: Duration,
    pub encode: Duration,
    pub motion_frames: u64,
    pub motion_cpu_evaluations: u64,
}

impl CompositorCounters {
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn encoded_on_compositor(&self) -> bool {
        self.encoded_chunks > 0
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct MotionReport {
    pub done: bool,
    pub generation: u64,
    pub values: smallvec::SmallVec<[(u32, f32); 4]>,
    pub layers: smallvec::SmallVec<[(u32, f32); 4]>,
    pub translates: smallvec::SmallVec<[(u32, [f32; 2]); 8]>,
    pub scales: smallvec::SmallVec<[(u32, [f32; 2]); 8]>,
    pub scrolls: smallvec::SmallVec<[(u32, [f32; 2]); 4]>,
    pub scroll_revision: u64,
}

impl MotionReport {
    #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
    pub(crate) fn from_gpu(report: &crate::render::motion_gpu::GpuMotionReport) -> Self {
        Self {
            done: report.done,
            generation: report.generation,
            values: report.values.clone(),
            layers: report.layers.clone(),
            translates: report.translates.clone(),
            scales: report.scales.clone(),
            scrolls: smallvec::SmallVec::new(),
            scroll_revision: 0,
        }
    }

    pub(crate) fn value_for(&self, effect: u32) -> Option<f32> {
        self.values
            .iter()
            .find(|(index, _)| *index == effect)
            .map(|(_, value)| *value)
    }

    pub(crate) fn layer_value_for(&self, layer_slot: u32) -> Option<f32> {
        self.layers
            .iter()
            .find(|(index, _)| *index == layer_slot)
            .map(|(_, value)| *value)
    }

    pub(crate) fn translate_for(&self, slot: u32) -> Option<[f32; 2]> {
        self.translates
            .iter()
            .find(|(index, _)| *index == slot)
            .map(|(_, value)| *value)
    }

    pub(crate) fn scale_for(&self, slot: u32) -> Option<[f32; 2]> {
        self.scales
            .iter()
            .find(|(index, _)| *index == slot)
            .map(|(_, value)| *value)
    }

    pub(crate) fn scroll_for(&self, slot: u32) -> Option<[f32; 2]> {
        self.scrolls
            .iter()
            .find(|(index, _)| *index == slot)
            .map(|(_, value)| *value)
    }
}

pub(crate) struct CompositorInbox {
    state: Mutex<InboxState>,
    condvar: Condvar,
}

pub(crate) enum InboxWait {
    Batch(Vec<(WindowId, SceneDelta)>),
    Timeout,
    Closed,
}

struct InboxState {
    pending: Vec<(WindowId, SceneDelta)>,
    absorbed: u64,
    closed: bool,
}

impl CompositorInbox {
    pub(crate) fn new() -> Self {
        Self {
            state: Mutex::new(InboxState {
                pending: Vec::new(),
                absorbed: 0,
                closed: false,
            }),
            condvar: Condvar::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, InboxState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn publish(&self, window: WindowId, delta: SceneDelta) -> Option<bool> {
        let mut state = self.lock();
        if state.closed {
            return None;
        }
        let covered = match state.pending.iter_mut().find(|(id, _)| *id == window) {
            Some((_, pending)) => {
                let previous = std::mem::replace(pending, delta);
                absorb(previous, pending);
                state.absorbed = state.absorbed.saturating_add(1);
                true
            }
            None => {
                state.pending.push((window, delta));
                false
            }
        };
        drop(state);
        self.condvar.notify_all();
        Some(covered)
    }

    pub(crate) fn take_until(&self, deadline: Option<Instant>) -> InboxWait {
        let mut state = self.lock();
        loop {
            if state.closed {
                return InboxWait::Closed;
            }
            if !state.pending.is_empty() {
                return InboxWait::Batch(std::mem::take(&mut state.pending));
            }
            state = match deadline {
                None => self
                    .condvar
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner),
                Some(deadline) => {
                    let now = Instant::now();
                    if now >= deadline {
                        return InboxWait::Timeout;
                    }
                    let (guard, outcome) = self
                        .condvar
                        .wait_timeout(state, deadline - now)
                        .unwrap_or_else(PoisonError::into_inner);
                    if outcome.timed_out() && guard.pending.is_empty() {
                        return InboxWait::Timeout;
                    }
                    guard
                }
            };
        }
    }

    #[cfg(test)]
    pub(crate) fn take_blocking(&self) -> Option<Vec<(WindowId, SceneDelta)>> {
        match self.take_until(None) {
            InboxWait::Batch(batch) => Some(batch),
            InboxWait::Timeout | InboxWait::Closed => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn has_pending(&self) -> bool {
        !self.lock().pending.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn absorbed(&self) -> u64 {
        self.lock().absorbed
    }

    pub(crate) fn close(&self) {
        self.lock().closed = true;
        self.condvar.notify_all();
    }

    pub(crate) fn reopen(&self) {
        self.lock().closed = false;
    }

    fn clear(&self) {
        self.lock().pending.clear();
    }
}

struct CompositorShared {
    inbox: CompositorInbox,
    sinks: Mutex<ahash::HashMap<WindowId, Arc<dyn FrameSink>>>,
    join: Mutex<Option<JoinHandle<()>>>,
    counters: Mutex<CompositorCounters>,
    error: Mutex<Option<EngineError>>,
    running: AtomicBool,
    reports: Mutex<ahash::HashMap<WindowId, MotionReport>>,
    completed: Mutex<Vec<WindowId>>,
    resets: Mutex<ahash::HashSet<WindowId>>,
    waker: Mutex<Option<Arc<crate::platform::dispatcher::Dispatcher>>>,
}

impl CompositorShared {
    fn lock_sinks(&self) -> MutexGuard<'_, ahash::HashMap<WindowId, Arc<dyn FrameSink>>> {
        self.sinks.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn publish_frame(&self, window: WindowId, request: FrameRequest) -> bool {
        let sink = self.lock_sinks().get(&window).map(Arc::clone);
        match sink {
            Some(sink) => sink.submit(request),
            None => false,
        }
    }

    fn record(&self, frame: (ComposeStats, Duration, Duration)) {
        let (stats, inbox_latency, encode) = frame;
        let mut counters = self.counters.lock().unwrap_or_else(PoisonError::into_inner);
        counters.frames = counters.frames.saturating_add(1);
        counters.encoded_chunks = stats.encoded_chunks;
        counters.reused_segments = stats.reused_segments;
        counters.inbox_latency = inbox_latency;
        counters.encode = encode;
    }

    fn note_motion_frame(&self) {
        let mut counters = self.counters.lock().unwrap_or_else(PoisonError::into_inner);
        counters.motion_frames = counters.motion_frames.saturating_add(1);
    }

    fn note_cpu_evaluations(&self, evaluations: u64) {
        if evaluations == 0 {
            return;
        }
        let mut counters = self.counters.lock().unwrap_or_else(PoisonError::into_inner);
        counters.motion_cpu_evaluations =
            counters.motion_cpu_evaluations.saturating_add(evaluations);
    }

    fn store_report(&self, window: WindowId, report: MotionReport) {
        self.reports
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(window, report);
    }

    fn report(&self, window: WindowId) -> Option<MotionReport> {
        self.reports
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&window)
            .cloned()
    }

    #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
    fn merge_gpu_report(&self, window: WindowId, report: MotionReport) {
        let mut reports = self.reports.lock().unwrap_or_else(PoisonError::into_inner);
        match reports.get_mut(&window) {
            Some(existing) => {
                let scrolls = std::mem::take(&mut existing.scrolls);
                let scroll_revision = existing.scroll_revision;
                *existing = report;
                existing.scrolls = scrolls;
                existing.scroll_revision = scroll_revision;
            }
            None => {
                reports.insert(window, report);
            }
        }
    }

    fn store_scroll_report(
        &self,
        window: WindowId,
        scrolls: smallvec::SmallVec<[(u32, [f32; 2]); 4]>,
        scroll_revision: u64,
    ) {
        let mut reports = self.reports.lock().unwrap_or_else(PoisonError::into_inner);
        let entry = reports.entry(window).or_default();
        entry.scrolls = scrolls;
        entry.scroll_revision = scroll_revision;
    }

    fn complete_motion(&self, window: WindowId) {
        let mut completed = self
            .completed
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if !completed.contains(&window) {
            completed.push(window);
        }
        drop(completed);
        self.wake_ui();
    }

    fn wake_ui(&self) {
        let waker = self
            .waker
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(Arc::clone);
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    fn wake_ui_thumb_frame(&self) {
        let waker = self
            .waker
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(Arc::clone);
        if let Some(waker) = waker {
            waker.push(crate::platform::dispatcher::UserTask::new(|app| {
                app.request_frame_hook();
            }));
        }
    }

    fn take_resets(&self) -> Vec<WindowId> {
        let mut resets = self.resets.lock().unwrap_or_else(PoisonError::into_inner);
        std::mem::take(&mut *resets).into_iter().collect()
    }

    fn forget_window(&self, window: WindowId) {
        self.reports
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&window);
        self.completed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|id| *id != window);
    }

    fn take_error(&self) -> Option<EngineError> {
        self.error
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    fn set_error(&self, error: EngineError) {
        let mut slot = self.error.lock().unwrap_or_else(PoisonError::into_inner);
        if slot.is_none() {
            *slot = Some(error);
        }
    }
}

#[derive(Clone)]
pub(crate) struct CompositorHandle {
    shared: Arc<CompositorShared>,
}

impl CompositorHandle {
    fn new() -> Self {
        Self {
            shared: Arc::new(CompositorShared {
                inbox: CompositorInbox::new(),
                sinks: Mutex::new(ahash::HashMap::default()),
                join: Mutex::new(None),
                counters: Mutex::new(CompositorCounters::default()),
                error: Mutex::new(None),
                running: AtomicBool::new(false),
                reports: Mutex::new(ahash::HashMap::default()),
                completed: Mutex::new(Vec::new()),
                resets: Mutex::new(ahash::HashSet::default()),
                waker: Mutex::new(None),
            }),
        }
    }

    pub(crate) fn set_waker(&self, waker: Arc<crate::platform::dispatcher::Dispatcher>) {
        *self
            .shared
            .waker
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(waker);
    }

    pub(crate) fn motion_report(&self, window: WindowId) -> Option<MotionReport> {
        self.shared
            .reports
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&window)
            .cloned()
    }

    pub(crate) fn clear_motion_report(&self, window: WindowId) {
        self.shared
            .reports
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&window);
    }

    #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
    pub(crate) fn publish_gpu_report(&self, window: WindowId, report: MotionReport) {
        self.shared.merge_gpu_report(window, report);
    }

    pub(crate) fn take_motion_completion(&self, window: WindowId) -> bool {
        let mut completed = self
            .shared
            .completed
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        match completed.iter().position(|id| *id == window) {
            Some(index) => {
                completed.remove(index);
                true
            }
            None => false,
        }
    }

    pub(crate) fn register(self: &Arc<Self>, window: WindowId, sink: Arc<dyn FrameSink>) {
        self.shared.lock_sinks().insert(window, sink);
        self.shared.forget_window(window);
        self.shared
            .resets
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(window);
        self.ensure_running();
    }

    pub(crate) fn unregister(&self, window: WindowId) {
        let empty = {
            let mut sinks = self.shared.lock_sinks();
            sinks.remove(&window);
            sinks.is_empty()
        };
        self.shared.forget_window(window);
        if empty {
            self.shutdown();
        }
    }

    pub(crate) fn publish(&self, delta: SceneDelta) -> Result<(), EngineError> {
        let window = delta.header.window;
        if self.shared.inbox.publish(window, delta).is_some() {
            return Ok(());
        }
        let detail = SmolStr::new_static("compositor inbox closed while a window is registered");
        self.shared.set_error(EngineError::FramePipeline {
            detail: detail.clone(),
        });
        Err(EngineError::FramePipeline { detail })
    }

    pub(crate) fn take_error(&self) -> Option<EngineError> {
        self.shared.take_error()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn counters(&self) -> CompositorCounters {
        *self
            .shared
            .counters
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    #[cfg(all(windows, feature = "perf-probe"))]
    pub(crate) fn motion_counters(&self) -> (u64, u64) {
        let counters = self
            .shared
            .counters
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        (counters.motion_frames, counters.motion_cpu_evaluations)
    }

    #[cfg(test)]
    pub(crate) fn is_running(&self) -> bool {
        self.shared.running.load(Ordering::Acquire)
    }

    pub(crate) fn supervise(self: &Arc<Self>) -> Result<bool, EngineError> {
        if !self.shared.running.load(Ordering::Acquire) {
            return Ok(false);
        }
        let finished = self
            .shared
            .join
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .is_some_and(JoinHandle::is_finished);
        if !finished {
            return Ok(false);
        }
        self.shared.inbox.clear();
        self.shared.running.store(false, Ordering::Release);
        self.ensure_running();
        if !self.shared.running.load(Ordering::Acquire) {
            return Err(EngineError::FramePipeline {
                detail: SmolStr::new_static(
                    "compositor thread exited unexpectedly and could not be restarted",
                ),
            });
        }
        Ok(true)
    }

    fn ensure_running(self: &Arc<Self>) {
        if self.shared.running.swap(true, Ordering::AcqRel) {
            return;
        }
        let mut join = self
            .shared
            .join
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(handle) = join.take() {
            let _ = handle.join();
        }
        self.shared.inbox.reopen();
        let shared = Arc::clone(&self.shared);
        match thread::Builder::new()
            .name(COMPOSITOR_THREAD_NAME.into())
            .spawn(move || run(shared))
        {
            Ok(handle) => *join = Some(handle),
            Err(error) => {
                self.shared.running.store(false, Ordering::Release);
                eprintln!("kytrix: compositor thread spawn failed: {error}");
            }
        }
    }

    pub(crate) fn shutdown(&self) {
        self.shared.inbox.close();
        let handle = self
            .shared
            .join
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(handle) = handle {
            let _ = handle.join();
        }
        self.shared.running.store(false, Ordering::Release);
    }
}

pub(crate) fn compositor() -> &'static Arc<CompositorHandle> {
    static HANDLE: std::sync::OnceLock<Arc<CompositorHandle>> = std::sync::OnceLock::new();
    HANDLE.get_or_init(|| Arc::new(CompositorHandle::new()))
}

fn run(shared: Arc<CompositorShared>) {
    serve(&shared);
}

fn serve(shared: &Arc<CompositorShared>) {
    let mut composers: ahash::HashMap<WindowId, WindowComposer> = ahash::HashMap::default();
    let mut motion_deadline: Option<Instant> = None;
    loop {
        let batch = match shared.inbox.take_until(motion_deadline) {
            InboxWait::Closed => break,
            InboxWait::Timeout => Vec::new(),
            InboxWait::Batch(batch) => batch,
        };
        for window in shared.take_resets() {
            composers.remove(&window);
        }
        if !batch.is_empty() {
            let encoding_started = Instant::now();
            let inbox_latency = batch
                .iter()
                .map(|(_, delta)| delta.header.published_at)
                .min()
                .map_or(Duration::ZERO, |published| {
                    encoding_started.saturating_duration_since(published)
                });
            let mut last_stats: Option<ComposeStats> = None;
            for (window, delta) in batch {
                let gpu_motion = shared
                    .lock_sinks()
                    .get(&window)
                    .is_some_and(|sink| sink.gpu_motion());
                let composer = composers
                    .entry(window)
                    .or_insert_with(|| WindowComposer::with_gpu_motion(gpu_motion));
                let composed = composer.compose(&delta, crate::paint::color::ColorResolver);
                shared.note_cpu_evaluations(composer.take_cpu_evaluations());
                match composed {
                    Ok(composed) => {
                        last_stats = Some(composed.stats);
                        let request = FrameRequest::from_header(delta.header, composed.payload);
                        shared.publish_frame(window, request);
                    }
                    Err(error) => {
                        shared.set_error(error);
                        composers.remove(&window);
                    }
                }
            }
            let encode = encoding_started.elapsed();
            let retired: Vec<WindowId> = {
                let sinks = shared.lock_sinks();
                composers
                    .keys()
                    .copied()
                    .filter(|window| sinks.get(window).is_none_or(|sink| !sink.is_alive()))
                    .collect()
            };
            for window in retired {
                composers.remove(&window);
            }
            if let Some(stats) = last_stats {
                shared.record((stats, inbox_latency, encode));
            }
        }
        motion_deadline = tick_motion(shared, &mut composers);
    }
    composers.clear();
}

fn tick_motion(
    shared: &Arc<CompositorShared>,
    composers: &mut ahash::HashMap<WindowId, WindowComposer>,
) -> Option<Instant> {
    let windows: Vec<WindowId> = composers
        .iter()
        .filter(|(_, composer)| composer.motion_active())
        .map(|(window, _)| *window)
        .collect();
    if windows.is_empty() {
        return None;
    }
    let now = Instant::now();
    let mut next: Option<Instant> = None;
    for window in windows {
        let Some(composer) = composers.get_mut(&window) else {
            continue;
        };
        if composer.gpu_motion() {
            let scroll_done = composer.scroll_finished(now);
            let motion_done = composer.motion_table_empty()
                || shared.report(window).is_some_and(|report| {
                    report.done && report.generation == composer.motion_generation()
                });
            if motion_done && scroll_done {
                composer.set_motion(std::sync::Arc::new(
                    crate::render::motion::MotionTable::default(),
                ));
                composer.set_scroll_slides(std::sync::Arc::from([]));
                shared.complete_motion(window);
                continue;
            }
            let Some(frame) = composer.motion_frame(now) else {
                let deadline = now + MOTION_FRAME_INTERVAL;
                next = Some(next.map_or(deadline, |current| current.min(deadline)));
                continue;
            };
            shared.store_scroll_report(window, frame.scrolls.clone(), frame.scroll_revision);
            let request = FrameRequest::from_header(frame.header, frame.payload);
            shared.publish_frame(window, request);
            shared.note_motion_frame();
            if composer.wants_thumb_frame() {
                shared.wake_ui_thumb_frame();
            }
            let deadline = now + MOTION_FRAME_INTERVAL;
            next = Some(next.map_or(deadline, |current| current.min(deadline)));
            continue;
        }
        let Some(frame) = composer.motion_frame(now) else {
            shared.note_cpu_evaluations(composer.take_cpu_evaluations());
            let deadline = now + MOTION_FRAME_INTERVAL;
            next = Some(next.map_or(deadline, |current| current.min(deadline)));
            continue;
        };
        shared.note_cpu_evaluations(composer.take_cpu_evaluations());
        shared.store_report(
            window,
            MotionReport {
                done: frame.done,
                generation: composer.motion_generation(),
                values: frame.values.clone(),
                layers: smallvec::SmallVec::new(),
                translates: frame.translates.clone(),
                scales: frame.scales.clone(),
                scrolls: frame.scrolls.clone(),
                scroll_revision: frame.scroll_revision,
            },
        );
        let request = FrameRequest::from_header(frame.header, frame.payload);
        shared.publish_frame(window, request);
        shared.note_motion_frame();
        if composer.wants_thumb_frame() {
            shared.wake_ui_thumb_frame();
        }
        if frame.done {
            composer.set_motion(std::sync::Arc::new(
                crate::render::motion::MotionTable::default(),
            ));
            composer.set_scroll_slides(std::sync::Arc::from([]));
            shared.complete_motion(window);
        } else {
            let deadline = now + MOTION_FRAME_INTERVAL;
            next = Some(next.map_or(deadline, |current| current.min(deadline)));
        }
    }
    next
}

pub(crate) struct CompositorTicket {
    window: WindowId,
}

impl CompositorTicket {
    pub(crate) fn new(window: WindowId) -> Self {
        Self { window }
    }
}

impl Drop for CompositorTicket {
    fn drop(&mut self) {
        compositor().unregister(self.window);
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::{
            Arc, Mutex, PoisonError,
            atomic::{AtomicUsize, Ordering},
        },
        time::{Duration, Instant},
    };

    use super::{CompositorHandle, CompositorInbox, FrameRequest, FrameSink, compositor};
    #[cfg(target_os = "linux")]
    use crate::math::LogicalSize;
    use crate::{
        math::{DevicePixelRatio, DeviceRect, dp, px},
        render::{
            chain::Palettes,
            compositor::{DamageRects, Plan},
            delta::{FrameHeader, SceneDelta},
        },
        window::{FrameIndex, WindowId},
    };

    fn header(index: u32) -> FrameHeader {
        FrameHeader {
            window: WindowId::from_raw(1),
            index: FrameIndex::from_raw(index),
            plan: Plan::Partial(DamageRects::new()),
            surface: (8, 8),
            scale: DevicePixelRatio::ONE,
            #[cfg(target_os = "linux")]
            surface_local: LogicalSize::new(px(8.0), px(8.0)),
            #[cfg(target_os = "linux")]
            buffer_scale: 1,
            published_at: std::time::Instant::now(),
        }
    }

    fn delta(index: u32) -> SceneDelta {
        SceneDelta::empty(header(index))
    }

    #[test]
    fn the_inbox_keeps_one_frame_per_window() {
        let inbox = CompositorInbox::new();
        let window = WindowId::from_raw(1);
        assert_eq!(inbox.publish(window, delta(1)), Some(false));
        assert_eq!(inbox.publish(window, delta(2)), Some(true), "覆盖已有帧");
        assert_eq!(inbox.absorbed(), 1);
        let batch = inbox.take_blocking().expect("有待处理帧");
        assert_eq!(batch.len(), 1, "同一窗口只占一个槽");
        assert_eq!(batch[0].0, window);
        assert_eq!(batch[0].1.header.index.get(), 2, "最新序号胜出");
        assert!(!inbox.has_pending());
    }

    #[test]
    fn the_inbox_keeps_the_newest_scroll_offset() {
        let inbox = CompositorInbox::new();
        let window = WindowId::from_raw(1);
        let scroll = |index: u32, y: f32| {
            let mut delta = delta(index);
            delta.scroll.push(crate::render::delta::ScrollDelta {
                slot: 0,
                parent: 0,
                offset: crate::math::LogicalPoint::new(px(0.0), px(y)),
                own_viewport: DeviceRect::new(dp(0), dp(0), dp(8), dp(8)),
                clean: true,
            });
            delta
        };
        assert_eq!(inbox.publish(window, scroll(1, -10.0)), Some(false));
        assert_eq!(
            inbox.publish(window, scroll(2, -20.0)),
            Some(true),
            "覆盖已有帧"
        );
        assert_eq!(
            inbox.publish(window, scroll(3, -30.0)),
            Some(true),
            "再覆盖一帧"
        );
        let batch = inbox.take_blocking().expect("有待处理帧");
        assert_eq!(batch.len(), 1);
        let merged = &batch[0].1;
        assert_eq!(merged.scroll.len(), 1, "同槽只留一条");
        assert_eq!(
            merged.scroll[0].offset.y,
            px(-30.0),
            "同槽偏移必须是最新值（旧实现冻结在 −10）"
        );
    }

    #[test]
    fn different_windows_have_independent_slots() {
        let inbox = CompositorInbox::new();
        assert_eq!(inbox.publish(WindowId::from_raw(1), delta(1)), Some(false));
        assert_eq!(inbox.publish(WindowId::from_raw(2), delta(1)), Some(false));
        let batch = inbox.take_blocking().expect("两帧");
        assert_eq!(batch.len(), 2);
    }

    #[test]
    fn closing_the_inbox_wakes_the_thread() {
        let shared = Arc::new(CompositorInbox::new());
        let waiter = Arc::clone(&shared);
        let join = std::thread::spawn(move || waiter.take_blocking());
        std::thread::sleep(Duration::from_millis(10));
        shared.close();
        assert!(join.join().expect("join").is_none());
    }

    #[test]
    fn the_thread_shuts_down_and_can_be_restarted() {
        let handle = Arc::new(CompositorHandle::new());
        let sink = Arc::new(CountingSink::default());
        handle.register(WindowId::from_raw(7), sink.clone());
        assert!(handle.is_running(), "注册之后线程必须在跑");
        handle.unregister(WindowId::from_raw(7));
        assert!(!handle.is_running(), "最后一个窗口注销 ⇒ 线程已退出");
        handle.register(WindowId::from_raw(8), sink);
        assert!(handle.is_running());
        handle.shutdown();
        assert!(!handle.is_running());
    }

    #[test]
    fn the_process_compositor_is_a_singleton() {
        let first = compositor();
        let second = compositor();
        assert!(std::ptr::eq(first, second));
    }

    #[test]
    fn the_compositor_never_waits_for_a_vsync_before_encoding() {
        let handle = Arc::new(CompositorHandle::new());
        let sink = Arc::new(RecordingSink::default());
        let window = WindowId::from_raw(13);
        handle.register(window, sink.clone());
        let started = Instant::now();
        for index in 1..=30u32 {
            let mut delta = SceneDelta::empty(header(index));
            delta.header.window = window;
            delta.full = false;
            let before = sink.submitted.load(Ordering::Acquire);
            handle.publish(delta).expect("publish");
            let deadline = Instant::now() + Duration::from_secs(2);
            while sink.submitted.load(Ordering::Acquire) == before && Instant::now() < deadline {
                std::thread::sleep(Duration::from_micros(50));
            }
            assert_eq!(
                sink.submitted.load(Ordering::Acquire),
                before + 1,
                "第 {index} 笔 delta 必须被合成并交付"
            );
        }
        let elapsed = started.elapsed();
        let counters = handle.counters();
        handle.unregister(window);
        assert!(
            elapsed < Duration::from_millis(300),
            "30 笔串行 delta 的合成总时长 {elapsed:?} 必须只含编码成本；\
             若 ≈30×16.7 ms 说明合成线程又在等 vsync（旧实现 500 ms 起）"
        );
        assert_eq!(counters.frames, 30, "每笔 delta 都必须产生一帧");
        assert!(
            counters.inbox_latency < Duration::from_millis(20),
            "入队→开始编码只剩调度延迟：{:?}",
            counters.inbox_latency
        );
    }

    #[test]
    fn a_dead_compositor_thread_is_restarted_by_supervise() {
        let handle = Arc::new(CompositorHandle::new());
        let sink = Arc::new(RecordingSink::default());
        let window = WindowId::from_raw(11);
        handle.register(window, sink.clone());
        assert!(handle.is_running(), "注册之后线程必须在跑");

        handle.shutdown();
        let finished = std::thread::spawn(|| {});
        while !finished.is_finished() {
            std::thread::yield_now();
        }
        *handle
            .shared
            .join
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(finished);
        handle.shared.running.store(true, Ordering::Release);

        assert!(
            handle.supervise().expect("supervise"),
            "线程静默死亡 ⇒ 必须重启并返回「刚重启」"
        );
        assert!(handle.is_running(), "重启之后线程必须在跑");

        let mut delta = SceneDelta::empty(header(2));
        delta.header.window = window;
        delta.full = true;
        handle.publish(delta).expect("publish after restart");
        let deadline = Instant::now() + Duration::from_secs(2);
        while sink.submitted.load(Ordering::Acquire) == 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        let delivered = sink.submitted.load(Ordering::Acquire);
        handle.unregister(window);
        assert!(delivered >= 1, "重启后的线程必须继续交付帧");
    }

    #[test]
    fn supervise_is_a_no_op_for_a_healthy_or_stopped_compositor() {
        let handle = Arc::new(CompositorHandle::new());
        assert!(!handle.supervise().expect("未启动"), "未启动 ⇒ 不重启");
        let window = WindowId::from_raw(12);
        handle.register(window, Arc::new(CountingSink::default()));
        assert!(!handle.supervise().expect("健康"), "健康线程 ⇒ 不重启");
        handle.shutdown();
        assert!(!handle.supervise().expect("已关闭"), "有序关闭 ⇒ 不重启");
    }

    #[test]
    fn publishing_into_a_closed_inbox_is_an_error() {
        let handle = Arc::new(CompositorHandle::new());
        handle.shared.inbox.close();
        let mut delta = SceneDelta::empty(header(1));
        delta.full = true;
        assert!(handle.publish(delta).is_err(), "关闭的邮箱不得静默接受");
        assert!(
            handle.take_error().is_some(),
            "错误必须登记到合成侧错误槽（下一帧 `App::frame` 冒泡）"
        );
    }

    #[derive(Default)]
    struct CountingSink {
        submitted: AtomicUsize,
    }

    impl FrameSink for CountingSink {
        fn submit(&self, _request: FrameRequest) -> bool {
            self.submitted.fetch_add(1, Ordering::AcqRel);
            true
        }

        fn is_alive(&self) -> bool {
            true
        }
    }

    #[test]
    fn a_published_delta_reaches_the_sink() {
        let handle = Arc::new(CompositorHandle::new());
        let sink = Arc::new(RecordingSink::default());
        handle.register(WindowId::from_raw(3), sink.clone());
        let mut delta = SceneDelta::empty(header(1));
        delta.header.window = WindowId::from_raw(3);
        delta.full = true;
        handle.publish(delta).expect("publish");
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while sink.submitted.load(Ordering::Acquire) == 0 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        handle.unregister(WindowId::from_raw(3));
        assert!(
            sink.submitted.load(Ordering::Acquire) >= 1,
            "合成线程必须在 2 s 内交付一帧"
        );
    }

    #[derive(Default)]
    struct RecordingSink {
        submitted: AtomicUsize,
    }

    impl FrameSink for RecordingSink {
        fn submit(&self, request: FrameRequest) -> bool {
            assert_eq!(request.surface, (8, 8), "头部必须原样过线");
            self.submitted.fetch_add(1, Ordering::AcqRel);
            true
        }

        fn is_alive(&self) -> bool {
            true
        }
    }

    #[derive(Default)]
    struct MotionSink {
        frames: Mutex<Vec<(Vec<f32>, usize)>>,
        epochs: Mutex<Vec<u32>>,
    }

    impl MotionSink {
        fn frames(&self) -> Vec<(Vec<f32>, usize)> {
            self.frames
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        }

        fn count(&self) -> usize {
            self.frames
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .len()
        }
    }

    impl FrameSink for MotionSink {
        fn submit(&self, request: FrameRequest) -> bool {
            let alphas = request
                .payload
                .palette()
                .map(|palette| palette.alphas().to_vec())
                .unwrap_or_default();
            let chunks = request.payload.chunks().len();
            self.epochs
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(
                    request
                        .payload
                        .palette()
                        .map_or(0, |palette| palette.epoch()),
                );
            self.frames
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((alphas, chunks));
            true
        }

        fn is_alive(&self) -> bool {
            true
        }
    }

    fn motion_window_delta(window: WindowId, start: Instant) -> SceneDelta {
        let mut delta = SceneDelta::empty(header(1));
        delta.header.window = window;
        delta.full = true;
        let palettes = Palettes::for_test(&[1.0], &[1]);
        delta.palette = Some(crate::render::chain::PaletteUpdate {
            values: Arc::new(palettes),
            delta: crate::render::chain::PaletteDelta::default(),
        });
        delta.motion = Some(Arc::new(crate::render::motion::MotionTable::new(
            vec![crate::render::motion::MotionTrack {
                binding: crate::render::motion::MotionBinding::Alpha {
                    effect: 0,
                    local: 1.0,
                    divisor: 1.0,
                    alpha: Arc::from(vec![0]),
                    linear_up: Arc::from(vec![0]),
                },
                value: crate::render::motion::MotionValue::Scalar { from: 1.0, to: 0.0 },
                start,
                curve: crate::interaction::MotionCurve::Tween {
                    duration: Duration::from_millis(60),
                    easing: crate::interaction::Easing::Linear,
                },
            }],
            1,
        )));
        delta
    }

    #[test]
    fn motion_frames_follow_the_curve_without_any_new_delta() {
        let handle = Arc::new(CompositorHandle::new());
        let sink = Arc::new(MotionSink::default());
        let window = WindowId::from_raw(31);
        handle.register(window, sink.clone());
        let start = Instant::now();
        handle
            .publish(motion_window_delta(window, start))
            .expect("publish");
        let deadline = Instant::now() + Duration::from_secs(2);
        while sink.count() < 4 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        let frames = sink.frames();
        let counters = handle.counters();
        handle.unregister(window);
        assert!(
            counters.motion_frames >= 3,
            "计数器必须记录动画帧（实际 {}）",
            counters.motion_frames
        );
        assert!(
            frames.len() >= 4,
            "一次 delta 之后合成线程必须按 120 Hz 固定间隔轮询求值出帧（8.33 ms，与 vsync 解耦）（实际 {} 帧）",
            frames.len()
        );
        let motion: Vec<f32> = frames
            .iter()
            .skip(1)
            .filter_map(|(alphas, _)| alphas.first().copied())
            .collect();
        assert!(
            motion.windows(2).all(|pair| pair[1] <= pair[0]),
            "调色板 α 必须沿曲线单调下降：{motion:?}"
        );
        assert!(
            motion.iter().any(|alpha| *alpha < 0.999),
            "中间帧必须真的插值：{motion:?}"
        );
        assert!(
            motion.iter().any(|alpha| *alpha > 0.001),
            "不能只出终点帧：{motion:?}"
        );
        for (_, chunks) in &frames {
            assert_eq!(*chunks, 0, "动画面不得重传任何 chunk");
        }
        let epochs = sink
            .epochs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        assert!(
            epochs
                .iter()
                .skip(1)
                .all(|epoch| *epoch >= crate::render::motion::MOTION_EPOCH_BASE),
            "动画帧的 palette epoch 必须落在高半区（不能与 UI epoch 撞号）：{epochs:?}"
        );
        assert!(
            epochs.windows(2).skip(1).all(|pair| pair[0] != pair[1]),
            "每个动画帧都必须换 epoch（否则 GPU 不重传调色板）"
        );
    }

    #[test]
    fn a_finished_motion_track_reports_completion_and_stops() {
        let handle = Arc::new(CompositorHandle::new());
        let sink = Arc::new(MotionSink::default());
        let window = WindowId::from_raw(32);
        handle.register(window, sink.clone());
        handle
            .publish(motion_window_delta(window, Instant::now()))
            .expect("publish");
        let deadline = Instant::now() + Duration::from_secs(2);
        while !handle
            .motion_report(window)
            .is_some_and(|report| report.done)
            && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(1));
        }
        let report = handle.motion_report(window).expect("must report");
        assert!(report.done, "到终点必须报告 done");
        assert_eq!(report.value_for(0), Some(0.0), "报告值必须是终值");
        std::thread::sleep(Duration::from_millis(40));
        let settled = sink.count();
        std::thread::sleep(Duration::from_millis(40));
        let after = sink.count();
        handle.unregister(window);
        assert_eq!(after, settled, "结束之后不得继续出动画帧");
    }

    #[test]
    fn an_idle_compositor_delivers_nothing() {
        let handle = Arc::new(CompositorHandle::new());
        let sink = Arc::new(CountingSink::default());
        handle.register(WindowId::from_raw(4), sink.clone());
        std::thread::sleep(Duration::from_millis(60));
        assert_eq!(sink.submitted.load(Ordering::Acquire), 0, "空闲不得出帧");
        let counters = handle.counters();
        assert_eq!(counters.frames, 0);
        handle.unregister(WindowId::from_raw(4));
    }

    #[test]
    fn a_scroll_frame_reports_zero_encoded_chunks() {
        let handle = Arc::new(CompositorHandle::new());
        let sink = Arc::new(CountingSink::default());
        handle.register(WindowId::from_raw(5), sink.clone());
        let mut first = SceneDelta::empty(header(1));
        first.header.window = WindowId::from_raw(5);
        first.full = true;
        handle.publish(first).expect("publish");
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while sink.submitted.load(Ordering::Acquire) == 0 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        let mut scrolled = SceneDelta::empty(header(2));
        scrolled.header.window = WindowId::from_raw(5);
        scrolled.scroll.push(crate::render::delta::ScrollDelta {
            slot: 0,
            parent: 0,
            offset: crate::math::LogicalPoint::new(px(0.0), px(-8.0)),
            own_viewport: DeviceRect::new(dp(0), dp(0), dp(8), dp(8)),
            clean: true,
        });
        handle.publish(scrolled).expect("publish");
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while sink.submitted.load(Ordering::Acquire) < 2 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        let counters = handle.counters();
        handle.unregister(WindowId::from_raw(5));
        assert!(
            sink.submitted.load(Ordering::Acquire) >= 2,
            "滚动帧必须被分发"
        );
        assert_eq!(counters.encoded_chunks, 0, "滚动帧不得编码任何 chunk");
        assert!(!counters.encoded_on_compositor());
    }

    #[derive(Default)]
    struct GpuMotionSink {
        frames: Mutex<Vec<(bool, u32, usize)>>,
    }

    impl GpuMotionSink {
        fn frames(&self) -> Vec<(bool, u32, usize)> {
            self.frames
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        }

        fn count(&self) -> usize {
            self.frames
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .len()
        }
    }

    impl FrameSink for GpuMotionSink {
        fn submit(&self, request: FrameRequest) -> bool {
            let motion = request.payload.motion().is_some();
            let epoch = request
                .payload
                .palette()
                .map_or(0, |palette| palette.epoch());
            let chunks = request.payload.chunks().len();
            self.frames
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((motion, epoch, chunks));
            true
        }

        fn is_alive(&self) -> bool {
            true
        }

        fn gpu_motion(&self) -> bool {
            true
        }
    }

    #[test]
    fn gpu_motion_frames_never_evaluate_tracks_on_the_cpu_and_wait_for_the_gpu_report() {
        let handle = Arc::new(CompositorHandle::new());
        let sink = Arc::new(GpuMotionSink::default());
        let window = WindowId::from_raw(51);
        handle.register(window, sink.clone());
        handle
            .publish(motion_window_delta(window, Instant::now()))
            .expect("publish");
        let deadline = Instant::now() + Duration::from_secs(2);
        while sink.count() < 4 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        let frames = sink.frames();
        assert!(
            frames.len() >= 3,
            "GPU 轨道路径必须继续按 120 Hz 出帧（实际 {}）",
            frames.len()
        );
        assert_eq!(
            handle.counters().motion_cpu_evaluations,
            0,
            "GPU 轨道路径禁止任何 CPU 求值"
        );
        assert!(
            frames.iter().all(|(motion, _, _)| *motion),
            "每个动画帧都必须携带 GPU 轨道计划：{frames:?}"
        );
        assert!(
            frames
                .iter()
                .all(|(_, epoch, _)| *epoch < crate::render::motion::MOTION_EPOCH_BASE),
            "GPU 帧不得在 CPU 侧 patch 调色板（epoch 必须停在 UI 世代）：{frames:?}"
        );
        assert!(
            frames.iter().all(|(_, _, chunks)| *chunks == 0),
            "动画面不得重传 chunk"
        );
        handle.publish_gpu_report(
            window,
            super::MotionReport {
                done: true,
                generation: 1,
                ..super::MotionReport::default()
            },
        );
        let mut completed = false;
        while Instant::now() < deadline {
            if handle.take_motion_completion(window) {
                completed = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(completed, "GPU 报告 done 之后合成线程必须结束动画并唤醒 UI");
        let settled = sink.count();
        std::thread::sleep(Duration::from_millis(40));
        handle.unregister(window);
        assert_eq!(sink.count(), settled, "结束之后不得继续出动画帧");
    }

    #[test]
    fn gpu_motion_on_a_layer_transform_stays_on_the_gpu_table_without_cpu_evaluation() {
        let handle = Arc::new(CompositorHandle::new());
        let sink = Arc::new(GpuMotionSink::default());
        let window = WindowId::from_raw(52);
        handle.register(window, sink.clone());
        let start = Instant::now();
        let mut delta = motion_window_delta(window, start);
        let bounds = crate::math::LogicalRect::new(px(0.0), px(0.0), px(64.0), px(64.0));
        delta.layers = Some(Arc::from(vec![crate::render::layer::LayerOp {
            effect: crate::render::chain::EffectId::new(0, 1),
            base: crate::paint::scene::ChainId::NONE,
            transform: crate::render::chain::TransformId::new(0, 1),
            pivot: [0.0, 0.0],
            clip: crate::render::chain::ClipId::NONE,
            target: crate::render::layer::LayerTarget::bucket(
                bounds,
                crate::math::DevicePixelRatio::ONE,
            ),
            composite: 1.0,
            alpha_animated: false,
            transform_animated: false,
            depth: 0,
            nested: 0,
            parent: 0,
            bounds,
            origin: [0.0, 0.0],
            content_epoch: 0,
            structure_epoch: 0,
            cache: false,
            content: smallvec::SmallVec::new(),
        }]));
        delta.motion = Some(Arc::new(crate::render::motion::MotionTable::new(
            vec![crate::render::motion::MotionTrack {
                binding: crate::render::motion::MotionBinding::LayerTranslate { slot: 1 },
                value: crate::render::motion::MotionValue::DevicePair {
                    from: [0.0, 0.0],
                    to: [16.0, 0.0],
                },
                start,
                curve: crate::interaction::MotionCurve::Tween {
                    duration: Duration::from_millis(60),
                    easing: crate::interaction::Easing::Linear,
                },
            }],
            2,
        )));
        handle.publish(delta).expect("publish");
        let deadline = Instant::now() + Duration::from_secs(2);
        while sink.count() < 3 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        let frames = sink.frames();
        let counters = handle.counters();
        handle.unregister(window);
        assert_eq!(
            counters.motion_cpu_evaluations, 0,
            "层变换槽位的轨道必须走 GPU 层变换表（禁止任何 CPU 求值）"
        );
        assert!(
            frames.iter().all(|(motion, _, _)| *motion),
            "GPU 动画面必须全部携带 GPU 轨道计划：{frames:?}"
        );
        assert!(
            frames.iter().all(|(_, _, chunks)| *chunks == 0),
            "GPU 层变换动画面不得重传任何 chunk（只写 GPU 表）：{frames:?}"
        );
        assert!(
            frames
                .iter()
                .all(|(_, epoch, _)| *epoch < crate::render::motion::MOTION_EPOCH_BASE),
            "GPU 动画面不得在 CPU 侧 patch 调色板（epoch 必须停在 UI 世代）：{frames:?}"
        );
    }
}
