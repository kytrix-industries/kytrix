use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

use smallvec::SmallVec;

use crate::window::WindowId;

#[derive(Clone, Debug, Default)]
pub(crate) struct MotionReport {
    pub done: bool,
    pub generation: u64,
    pub values: SmallVec<[(u32, f32); 4]>,
    pub layers: SmallVec<[(u32, f32); 4]>,
    pub translates: SmallVec<[(u32, [f32; 2]); 8]>,
    pub scales: SmallVec<[(u32, [f32; 2]); 8]>,
    pub scrolls: SmallVec<[(u32, [f32; 2]); 4]>,
    pub scroll_revision: u64,
}

impl MotionReport {
    pub(crate) fn from_gpu(report: &crate::render::motion_gpu::GpuMotionReport) -> Self {
        Self {
            done: report.done,
            generation: report.generation,
            values: report.values.clone(),
            layers: report.layers.clone(),
            translates: report.translates.clone(),
            scales: report.scales.clone(),
            scrolls: SmallVec::new(),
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

#[derive(Default)]
struct State {
    reports: ahash::HashMap<WindowId, MotionReport>,
    completed: Vec<WindowId>,
    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    motion_frames: u64,
    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    cpu_evaluations: u64,
}

fn state() -> &'static Mutex<State> {
    static STATE: OnceLock<Mutex<State>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(State::default()))
}

fn lock() -> MutexGuard<'static, State> {
    state().lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn motion_report(window: WindowId) -> Option<MotionReport> {
    lock().reports.get(&window).cloned()
}

pub(crate) fn clear_motion_report(window: WindowId) {
    lock().reports.remove(&window);
}

pub(crate) fn publish_gpu_report(window: WindowId, report: MotionReport) {
    let mut state = lock();
    match state.reports.get_mut(&window) {
        Some(existing) => {
            let scrolls = std::mem::take(&mut existing.scrolls);
            let scroll_revision = existing.scroll_revision;
            *existing = report;
            existing.scrolls = scrolls;
            existing.scroll_revision = scroll_revision;
        }
        None => {
            state.reports.insert(window, report);
        }
    }
}

pub(crate) fn store_scroll_report(
    window: WindowId,
    scrolls: SmallVec<[(u32, [f32; 2]); 4]>,
    scroll_revision: u64,
) {
    let mut state = lock();
    let entry = state.reports.entry(window).or_default();
    entry.scrolls = scrolls;
    entry.scroll_revision = scroll_revision;
}

pub(crate) fn take_motion_completion(window: WindowId) -> bool {
    let mut state = lock();
    match state.completed.iter().position(|id| *id == window) {
        Some(index) => {
            state.completed.remove(index);
            true
        }
        None => false,
    }
}

#[cfg(all(target_os = "windows", feature = "perf-probe"))]
pub(crate) fn motion_counters() -> (u64, u64) {
    let state = lock();
    (state.motion_frames, state.cpu_evaluations)
}

pub(crate) fn forget_window(window: WindowId) {
    let mut state = lock();
    state.reports.remove(&window);
    state.completed.retain(|id| *id != window);
}

#[cfg(all(test, windows))]
pub(crate) fn reset_for_test() {
    let mut state = lock();
    state.reports.clear();
    state.completed.clear();
    state.motion_frames = 0;
    state.cpu_evaluations = 0;
}

#[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
pub(crate) fn store_cpu_report(window: WindowId, report: MotionReport) {
    lock().reports.insert(window, report);
}

#[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
pub(crate) fn complete_motion(window: WindowId) {
    let mut state = lock();
    if !state.completed.contains(&window) {
        state.completed.push(window);
    }
}

#[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
pub(crate) fn note_motion_frame() {
    let mut state = lock();
    state.motion_frames = state.motion_frames.saturating_add(1);
}

#[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
pub(crate) fn note_cpu_evaluations(evaluations: u64) {
    if evaluations == 0 {
        return;
    }
    let mut state = lock();
    state.cpu_evaluations = state.cpu_evaluations.saturating_add(evaluations);
}
