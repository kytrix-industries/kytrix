use std::{
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Instant,
};

use serde::Serialize;

use crate::{
    app::App,
    window::{Window, WindowId},
};

const TICK_GAP_CAPACITY: usize = 256;
const PRESENT_INTERVAL_CAPACITY: usize = 1024;
const DEFAULT_PERIOD_US: u64 = 16_667;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct CompositorClockCounters {
    pub frame_wait_timeouts: u64,
    pub present_failed: u64,
    pub present_retries: u64,
    pub occluded_skips: u64,
    pub compositor_clock_used: u64,
    pub compositor_clock_ticks: u64,
    pub ticks_synthetic: u64,
    pub frame_id_gaps: u64,
    pub clock_timeouts: u64,
    pub clock_anomalies: u64,
    pub target_mismatch: u64,
    pub occluded_waits: u64,
    pub late_deadlines: u64,
    pub present_budget_timeouts: u64,
    pub tick_gap_p50_us: u64,
    pub tick_gap_p99_us: u64,
    pub period_us: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct AnimationCounters {
    pub animation_ticks: u64,
    pub last_tick_gap_us: u64,
    pub tick_gap_p50_us: u64,
    pub tick_gap_p99_us: u64,
    pub tick_time_anomalies: u64,
    pub hook_invocations: u64,
    pub frame_requests: u64,
    pub animations_running: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct BeginFrameCounters {
    pub produced: u64,
    pub taken: u64,
    pub superseded: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct FrameCounters {
    pub committed: u32,
    pub reported: u64,
    pub presented: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct PresentIntervalStats {
    pub samples: u64,
    pub p50_us: u64,
    pub p95_us: u64,
    pub p99_us: u64,
    pub max_us: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct RuntimeDiagnostics {
    pub compositor: CompositorClockCounters,
    pub animation: AnimationCounters,
    pub begin_frames: BeginFrameCounters,
    pub frames: FrameCounters,
    pub present: PresentIntervalStats,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct IntervalProfile {
    pub samples: u64,
    pub dropped: u64,
    pub clustered_runs: u64,
    pub max_us: u64,
}

pub const EVIDENCE_SCHEMA_VERSION: u32 = 1;

#[derive(Clone, Debug, Serialize)]
pub struct EvidenceReport {
    pub schema_version: u32,
    pub platform: &'static str,
    pub profile: &'static str,
    pub process_id: u32,
    pub window_width: f64,
    pub window_height: f64,
    pub refresh_hz: Option<f64>,
    pub phases: Vec<EvidencePhase>,
    pub checks: Vec<EvidenceCheck>,
    pub pass: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct EvidencePhase {
    pub name: &'static str,
    pub duration_ms: u64,
    pub frames_committed: u64,
    pub frames_presented: u64,
    pub presented_fps: f64,
    pub present_interval: PresentIntervalStats,
    pub drop_rate: f64,
    pub clustered_gaps: u64,
    pub first_frame_latency_us: Option<u64>,
    pub animation_advance: Option<f64>,
    pub started: RuntimeDiagnostics,
    pub finished: RuntimeDiagnostics,
}

#[derive(Clone, Debug, Serialize)]
pub struct EvidenceCheck {
    pub name: String,
    pub pass: bool,
    pub measured: f64,
    pub limit: f64,
    pub unit: &'static str,
}

#[derive(Debug)]
struct Samples<const N: usize> {
    values: [u32; N],
    next: usize,
    len: usize,
}

impl<const N: usize> Default for Samples<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> Samples<N> {
    const fn new() -> Self {
        Self {
            values: [0; N],
            next: 0,
            len: 0,
        }
    }

    fn push(&mut self, value: u32) {
        self.values[self.next] = value;
        self.next = (self.next + 1) % N;
        self.len = (self.len + 1).min(N);
    }

    fn clear(&mut self) {
        self.next = 0;
        self.len = 0;
    }

    fn sorted(&self) -> [u32; N] {
        let mut sorted = self.values;
        sorted[..self.len].sort_unstable();
        sorted
    }

    fn summary(&self) -> PresentIntervalStats {
        if self.len == 0 {
            return PresentIntervalStats::default();
        }
        let sorted = self.sorted();
        PresentIntervalStats {
            samples: self.len as u64,
            p50_us: u64::from(percentile(&sorted[..self.len], 50)),
            p95_us: u64::from(percentile(&sorted[..self.len], 95)),
            p99_us: u64::from(percentile(&sorted[..self.len], 99)),
            max_us: u64::from(sorted[self.len - 1]),
        }
    }

    fn percentiles(&self) -> (u64, u64) {
        if self.len == 0 {
            return (0, 0);
        }
        let sorted = self.sorted();
        (
            u64::from(percentile(&sorted[..self.len], 50)),
            u64::from(percentile(&sorted[..self.len], 99)),
        )
    }
}

fn percentile(samples: &[u32], percent: usize) -> u32 {
    let index = (samples.len() * percent / 100).min(samples.len() - 1);
    samples[index]
}

static ANIMATION_TICKS: AtomicU64 = AtomicU64::new(0);
static ANIMATION_TICK_ANOMALIES: AtomicU64 = AtomicU64::new(0);
static LAST_ANIMATION_TICK_GAP_US: AtomicU64 = AtomicU64::new(0);
static NOMINAL_PERIOD_US: AtomicU64 = AtomicU64::new(DEFAULT_PERIOD_US);
static ANIMATION_TICK_GAPS: Mutex<Samples<TICK_GAP_CAPACITY>> = Mutex::new(Samples::new());
static LAST_ANIMATION_TICK: Mutex<Option<Instant>> = Mutex::new(None);

pub(crate) fn note_animation_tick(frame_time: Instant) {
    ANIMATION_TICKS.fetch_add(1, Ordering::Relaxed);
    let mut last = LAST_ANIMATION_TICK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(previous) = last.replace(frame_time) else {
        return;
    };
    let gap_us = u32::try_from(frame_time.saturating_duration_since(previous).as_micros())
        .unwrap_or(u32::MAX);
    LAST_ANIMATION_TICK_GAP_US.store(u64::from(gap_us), Ordering::Relaxed);
    let nominal = NOMINAL_PERIOD_US.load(Ordering::Relaxed).max(1);
    if u64::from(gap_us) * 2 > nominal * 3 {
        ANIMATION_TICK_ANOMALIES.fetch_add(1, Ordering::Relaxed);
    }
    ANIMATION_TICK_GAPS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(gap_us);
}

#[cfg(windows)]
fn compositor_clock_counters() -> CompositorClockCounters {
    let diagnostics = crate::render::windows::diagnostics::snapshot();
    CompositorClockCounters {
        frame_wait_timeouts: diagnostics.frame_wait_timeouts,
        present_failed: diagnostics.present_failed,
        present_retries: diagnostics.present_retries,
        occluded_skips: diagnostics.occluded_skips,
        compositor_clock_used: diagnostics.compositor_clock_used,
        compositor_clock_ticks: diagnostics.compositor_clock_ticks,
        ticks_synthetic: diagnostics.ticks_synthetic,
        frame_id_gaps: diagnostics.frame_id_gaps,
        clock_timeouts: diagnostics.clock_timeouts,
        clock_anomalies: diagnostics.clock_anomalies,
        target_mismatch: diagnostics.target_mismatch,
        occluded_waits: diagnostics.occluded_waits,
        late_deadlines: diagnostics.late_deadlines,
        present_budget_timeouts: diagnostics.present_budget_timeouts,
        tick_gap_p50_us: diagnostics.tick_gap_p50_us,
        tick_gap_p99_us: diagnostics.tick_gap_p99_us,
        period_us: diagnostics.period_us,
    }
}

#[cfg(not(windows))]
fn compositor_clock_counters() -> CompositorClockCounters {
    CompositorClockCounters::default()
}

#[cfg(any(windows, target_os = "linux", target_os = "macos", test))]
fn begin_frame_counters(window: &Window) -> BeginFrameCounters {
    let counters = window.frame_clock().counters();
    BeginFrameCounters {
        produced: counters.produced,
        taken: counters.taken,
        superseded: counters.superseded,
    }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos", test)))]
fn begin_frame_counters(_window: &Window) -> BeginFrameCounters {
    BeginFrameCounters::default()
}

fn animation_counters(app: &App, window: WindowId) -> AnimationCounters {
    let (tick_gap_p50_us, tick_gap_p99_us) = ANIMATION_TICK_GAPS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .percentiles();
    AnimationCounters {
        animation_ticks: ANIMATION_TICKS.load(Ordering::Relaxed),
        last_tick_gap_us: LAST_ANIMATION_TICK_GAP_US.load(Ordering::Relaxed),
        tick_gap_p50_us,
        tick_gap_p99_us,
        tick_time_anomalies: ANIMATION_TICK_ANOMALIES.load(Ordering::Relaxed),
        hook_invocations: app.frame_hook_invocations(),
        frame_requests: app.frame_requests(),
        animations_running: app.animations_running(window),
    }
}

#[must_use]
pub fn collect(app: &App, window: WindowId) -> Option<RuntimeDiagnostics> {
    let target = app.window(window)?;
    Some(RuntimeDiagnostics {
        compositor: compositor_clock_counters(),
        animation: animation_counters(app, window),
        begin_frames: begin_frame_counters(target),
        frames: FrameCounters {
            committed: target.frame_index().get(),
            reported: 0,
            presented: 0,
        },
        present: PresentIntervalStats::default(),
    })
}

#[derive(Debug, Default)]
pub struct DiagnosticsSampler {
    last_completed_at: Option<Instant>,
    last_presented_at: Option<Instant>,
    reported: u64,
    presented: u64,
    intervals: Samples<PRESENT_INTERVAL_CAPACITY>,
    latency_trigger: Option<Instant>,
    first_frame_latency: Option<std::time::Duration>,
}

impl DiagnosticsSampler {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn presented(&self) -> u64 {
        self.presented
    }

    #[must_use]
    pub fn reported(&self) -> u64 {
        self.reported
    }

    pub fn mark_latency_trigger(&mut self, at: Instant) {
        self.latency_trigger = Some(at);
        self.first_frame_latency = None;
    }

    pub fn take_first_frame_latency(&mut self) -> Option<std::time::Duration> {
        self.first_frame_latency.take()
    }

    #[must_use]
    pub fn interval_profile(&self, period_us: u64) -> IntervalProfile {
        let period_us = period_us.max(1);
        let mut dropped = 0u64;
        let mut clustered_runs = 0u64;
        let mut run = 0u64;
        for value in self.intervals.values[..self.intervals.len].iter() {
            let long = u64::from(*value) * 2 > period_us * 3;
            if long {
                dropped += 1;
                run += 1;
            } else if run >= 2 {
                clustered_runs += 1;
                run = 0;
            } else {
                run = 0;
            }
        }
        if run >= 2 {
            clustered_runs += 1;
        }
        let stats = self.intervals.summary();
        IntervalProfile {
            samples: stats.samples,
            dropped,
            clustered_runs,
            max_us: stats.max_us,
        }
    }

    pub fn sample(&mut self, app: &App, window: WindowId) -> Option<RuntimeDiagnostics> {
        let target = app.window(window)?;
        self.observe(target);
        let compositor = compositor_clock_counters();
        if compositor.period_us > 0 {
            NOMINAL_PERIOD_US.store(compositor.period_us, Ordering::Relaxed);
        }
        Some(RuntimeDiagnostics {
            compositor,
            animation: animation_counters(app, window),
            begin_frames: begin_frame_counters(target),
            frames: FrameCounters {
                committed: target.frame_index().get(),
                reported: self.reported,
                presented: self.presented,
            },
            present: self.intervals.summary(),
        })
    }

    fn observe(&mut self, window: &Window) {
        for presentation in window.recent_frame_presentations() {
            if self
                .last_completed_at
                .is_none_or(|last| presentation.completed_at > last)
            {
                self.last_completed_at = Some(presentation.completed_at);
                self.reported = self.reported.saturating_add(1);
            }
            let Some(presented_at) = presentation.presented_at else {
                continue;
            };
            if self
                .last_presented_at
                .is_some_and(|last| presented_at <= last)
            {
                continue;
            }
            if let Some(trigger) = self.latency_trigger
                && presented_at > trigger
                && self.first_frame_latency.is_none()
            {
                self.first_frame_latency = Some(presented_at.saturating_duration_since(trigger));
                self.latency_trigger = None;
            }
            if let Some(last) = self.last_presented_at {
                let interval_us =
                    u32::try_from(presented_at.saturating_duration_since(last).as_micros())
                        .unwrap_or(u32::MAX);
                self.intervals.push(interval_us);
            }
            self.last_presented_at = Some(presented_at);
            self.presented = self.presented.saturating_add(1);
        }
    }

    pub fn restart_present_intervals(&mut self) {
        self.last_presented_at = None;
        self.intervals.clear();
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{
        ANIMATION_TICK_ANOMALIES, ANIMATION_TICKS, DiagnosticsSampler, PresentIntervalStats,
        Samples, collect, note_animation_tick,
    };
    use crate::{
        app::App,
        window::{FrameIndex, FramePresentation, Window, WindowId, WindowOptions},
    };

    fn window(bits: u32) -> Window {
        Window::new(WindowId::for_test(bits), WindowOptions::default())
    }

    fn presentation(index: u32, presented_at: Option<Instant>) -> FramePresentation {
        FramePresentation {
            index: FrameIndex::from_raw(index),
            published_at: Instant::now(),
            completed_at: Instant::now(),
            presented_at,
            flip: None,
            latency: Duration::ZERO,
        }
    }

    #[test]
    fn the_sampler_counts_new_presentations_and_intervals_from_timestamps() {
        let mut target = window(1);
        let mut sampler = DiagnosticsSampler::new();
        let base = Instant::now();
        target.note_frame_presentation(presentation(1, Some(base)));
        target.note_frame_presentation(presentation(2, Some(base + Duration::from_millis(16))));
        target.note_frame_presentation(presentation(3, Some(base + Duration::from_millis(33))));
        sampler.observe(&target);
        assert_eq!(sampler.presented(), 3, "三帧都必须计入 presented");
        let stats = sampler.intervals.summary();
        assert_eq!(stats.samples, 2, "三个呈现时间戳产生两个间隔");
        assert_eq!(stats.p50_us, 17_000);
        assert_eq!(stats.max_us, 17_000);

        target.note_frame_presentation(presentation(4, Some(base + Duration::from_millis(34))));
        sampler.observe(&target);
        assert_eq!(sampler.presented(), 4, "重复扫描不得重复计数");
        assert_eq!(sampler.intervals.summary().samples, 3);
    }

    #[test]
    fn a_presentation_without_a_timestamp_is_not_counted_until_it_arrives() {
        let mut target = window(2);
        let mut sampler = DiagnosticsSampler::new();
        let base = Instant::now();
        target.note_frame_presentation(presentation(1, None));
        sampler.observe(&target);
        assert_eq!(sampler.presented(), 0, "没有 presented_at 不能伪造呈现");
        target.note_frame_presentation(presentation(1, Some(base)));
        target.note_frame_presentation(presentation(2, Some(base + Duration::from_millis(16))));
        sampler.observe(&target);
        assert_eq!(sampler.presented(), 2);
        sampler.restart_present_intervals();
        assert_eq!(sampler.intervals.summary(), PresentIntervalStats::default());
    }

    #[test]
    fn the_sample_ring_reports_ordered_percentiles_and_max() {
        let mut samples = Samples::<8>::new();
        assert_eq!(samples.summary(), PresentIntervalStats::default());
        for value in [16_000u32, 17_000, 16_000, 33_000, 16_000, 100_000] {
            samples.push(value);
        }
        let summary = samples.summary();
        assert_eq!(summary.samples, 6);
        assert_eq!(summary.p50_us, 17_000);
        assert_eq!(summary.p99_us, 100_000);
        assert_eq!(summary.max_us, 100_000);
        samples.clear();
        assert_eq!(samples.summary().samples, 0);
        samples.push(16_000);
        assert_eq!(samples.summary().samples, 1);
    }

    #[test]
    fn interval_profiles_count_drops_and_clustered_runs() {
        let mut sampler = DiagnosticsSampler::new();
        for value in [16_000u32, 16_000, 16_000, 34_000, 34_000, 16_000, 16_000] {
            sampler.intervals.push(value);
        }
        let profile = sampler.interval_profile(16_667);
        assert_eq!(profile.samples, 7);
        assert_eq!(profile.dropped, 2, "两拍间隔即丢帧");
        assert_eq!(profile.clustered_runs, 1, "连续两个丢帧间隔算一次成簇空洞");
        assert_eq!(profile.max_us, 34_000);
        assert_eq!(sampler.interval_profile(16_667).samples, 7);
    }

    #[test]
    fn the_latency_latch_takes_the_first_presentation_after_the_trigger() {
        let mut target = window(3);
        let mut sampler = DiagnosticsSampler::new();
        let base = Instant::now();
        sampler.mark_latency_trigger(base);
        target.note_frame_presentation(presentation(1, Some(base + Duration::from_millis(20))));
        target.note_frame_presentation(presentation(2, Some(base + Duration::from_millis(36))));
        sampler.observe(&target);
        assert_eq!(
            sampler.take_first_frame_latency(),
            Some(Duration::from_millis(20)),
            "首次呈现必须取触发后的第一帧而非最后一帧"
        );
        assert_eq!(sampler.take_first_frame_latency(), None, "latch 只能取一次");
        sampler.mark_latency_trigger(base + Duration::from_millis(40));
        target.note_frame_presentation(presentation(3, Some(base + Duration::from_millis(52))));
        sampler.observe(&target);
        assert_eq!(
            sampler.take_first_frame_latency(),
            Some(Duration::from_millis(12))
        );
    }

    #[test]
    fn animation_ticks_record_gaps_and_flag_anomalies() {
        let ticks = ANIMATION_TICKS.load(std::sync::atomic::Ordering::Relaxed);
        let anomalies = ANIMATION_TICK_ANOMALIES.load(std::sync::atomic::Ordering::Relaxed);
        let base = Instant::now();
        note_animation_tick(base);
        note_animation_tick(base + Duration::from_millis(16));
        note_animation_tick(base + Duration::from_millis(32));
        note_animation_tick(base + Duration::from_millis(96));
        assert!(ANIMATION_TICKS.load(std::sync::atomic::Ordering::Relaxed) >= ticks + 4);
        assert!(
            ANIMATION_TICK_ANOMALIES.load(std::sync::atomic::Ordering::Relaxed) > anomalies,
            "64 ms 间隔必须计入 tick_time_anomalies"
        );
    }

    #[test]
    fn collecting_from_a_window_reports_zero_begin_frame_tokens_when_no_clock_feeds_it() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");
        let mut app = App::new(runtime.handle().clone());
        let id = app.create_window(WindowOptions::default());
        let diagnostics = collect(&app, id).expect("window diagnostics");
        assert_eq!(diagnostics.frames.committed, 0);
        assert_eq!(
            diagnostics.begin_frames.produced, 0,
            "没有合成器时钟投喂时不得凭空产出 BeginFrame token"
        );
        assert_eq!(diagnostics.frames.presented, 0);
        assert!(!diagnostics.animation.animations_running);
    }
}
