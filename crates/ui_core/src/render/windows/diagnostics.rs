use std::{
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

const TICK_GAP_SAMPLES: usize = 256;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Diagnostics {
    pub frame_wait_timeouts: u64,
    pub present_budget_timeouts: u64,
    pub present_failed: u64,
    pub present_retries: u64,
    pub occluded_skips: u64,
    pub device_recoveries: u64,
    pub composition_recoveries: u64,
    pub display_recoveries: u64,
    pub atlas_deferred_rebuilds: u64,
    pub resize_fallbacks: u64,
    pub op_visits: u64,
    pub op_replay_budget: u64,
    pub compositor_clock_ticks: u64,
    pub compositor_clock_used: u64,
    pub ticks_synthetic: u64,
    pub frame_id_gaps: u64,
    pub clock_timeouts: u64,
    pub clock_anomalies: u64,
    pub target_mismatch: u64,
    pub occluded_waits: u64,
    pub late_deadlines: u64,
    pub tick_gap_p50_us: u64,
    pub tick_gap_p99_us: u64,
    pub period_us: u64,
    pub debug_warnings: u64,
    pub debug_errors: u64,
    pub debug_corruption: u64,
}

static FRAME_WAIT_TIMEOUTS: AtomicU64 = AtomicU64::new(0);
static PRESENT_BUDGET_TIMEOUTS: AtomicU64 = AtomicU64::new(0);
static PRESENT_FAILED: AtomicU64 = AtomicU64::new(0);
static PRESENT_RETRIES: AtomicU64 = AtomicU64::new(0);
static OCCLUDED_SKIPS: AtomicU64 = AtomicU64::new(0);
static DEVICE_RECOVERIES: AtomicU64 = AtomicU64::new(0);
static COMPOSITION_RECOVERIES: AtomicU64 = AtomicU64::new(0);
static DISPLAY_RECOVERIES: AtomicU64 = AtomicU64::new(0);
static ATLAS_DEFERRED_REBUILDS: AtomicU64 = AtomicU64::new(0);
static RESIZE_FALLBACKS: AtomicU64 = AtomicU64::new(0);
static OP_VISITS: AtomicU64 = AtomicU64::new(0);
static OP_REPLAY_BUDGET: AtomicU64 = AtomicU64::new(0);
static COMPOSITOR_CLOCK_TICKS: AtomicU64 = AtomicU64::new(0);
static COMPOSITOR_CLOCK_USES: AtomicU64 = AtomicU64::new(0);
static TICKS_SYNTHETIC: AtomicU64 = AtomicU64::new(0);
static FRAME_ID_GAPS: AtomicU64 = AtomicU64::new(0);
static CLOCK_TIMEOUTS: AtomicU64 = AtomicU64::new(0);
static CLOCK_ANOMALIES: AtomicU64 = AtomicU64::new(0);
static TARGET_MISMATCH: AtomicU64 = AtomicU64::new(0);
static OCCLUDED_WAITS: AtomicU64 = AtomicU64::new(0);
static LATE_DEADLINES: AtomicU64 = AtomicU64::new(0);
static PRESENT_PERIOD_NANOS: AtomicU64 = AtomicU64::new(0);
static TICK_GAPS: Mutex<TickGaps> = Mutex::new(TickGaps::new());

struct TickGaps {
    samples: [u32; TICK_GAP_SAMPLES],
    next: usize,
    len: usize,
}

impl TickGaps {
    const fn new() -> Self {
        Self {
            samples: [0; TICK_GAP_SAMPLES],
            next: 0,
            len: 0,
        }
    }

    fn push(&mut self, gap_us: u32) {
        self.samples[self.next] = gap_us;
        self.next = (self.next + 1) % TICK_GAP_SAMPLES;
        self.len = (self.len + 1).min(TICK_GAP_SAMPLES);
    }

    fn percentiles(&self) -> (u64, u64) {
        if self.len == 0 {
            return (0, 0);
        }
        let mut sorted = [0u32; TICK_GAP_SAMPLES];
        sorted[..self.len].copy_from_slice(&self.samples[..self.len]);
        let samples = &mut sorted[..self.len];
        samples.sort_unstable();
        (percentile(samples, 50), percentile(samples, 99))
    }
}

fn percentile(samples: &[u32], percent: usize) -> u64 {
    let index = (samples.len() * percent / 100).min(samples.len() - 1);
    u64::from(samples[index])
}

pub(crate) fn frame_wait_timeout() {
    FRAME_WAIT_TIMEOUTS.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn present_budget_timeout() {
    PRESENT_BUDGET_TIMEOUTS.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn present_failed() {
    PRESENT_FAILED.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn present_retried() {
    PRESENT_RETRIES.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn occluded_skipped() {
    OCCLUDED_SKIPS.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn device_recovered() {
    DEVICE_RECOVERIES.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn composition_recovered() {
    COMPOSITION_RECOVERIES.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn display_recovered() {
    DISPLAY_RECOVERIES.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn atlas_deferred_rebuild() {
    ATLAS_DEFERRED_REBUILDS.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn resize_fallback() {
    RESIZE_FALLBACKS.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn op_visits(visited: u32, budget: u32) {
    OP_VISITS.fetch_add(u64::from(visited), Ordering::Relaxed);
    OP_REPLAY_BUDGET.fetch_add(u64::from(budget), Ordering::Relaxed);
}

pub(crate) fn compositor_clock_used() {
    COMPOSITOR_CLOCK_USES.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn compositor_clock_tick() {
    COMPOSITOR_CLOCK_TICKS.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn synthetic_tick() {
    TICKS_SYNTHETIC.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn frame_id_gaps(gaps: u64) {
    FRAME_ID_GAPS.fetch_add(gaps, Ordering::Relaxed);
}

pub(crate) fn clock_timeout() {
    CLOCK_TIMEOUTS.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn clock_anomaly() {
    CLOCK_ANOMALIES.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn target_mismatch() {
    TARGET_MISMATCH.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn occluded_wait() {
    OCCLUDED_WAITS.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn late_deadline() {
    LATE_DEADLINES.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn clock_period(period: Duration) {
    let nanos = u64::try_from(period.as_nanos()).unwrap_or(u64::MAX).max(1);
    PRESENT_PERIOD_NANOS.store(nanos, Ordering::Relaxed);
}

pub(crate) fn clock_tick_gap(gap: Duration) {
    let micros = u32::try_from(gap.as_micros()).unwrap_or(u32::MAX);
    let mut gaps = TICK_GAPS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    gaps.push(micros);
}

pub(crate) fn snapshot() -> Diagnostics {
    let debug = super::debug::message_counts();
    let (tick_gap_p50_us, tick_gap_p99_us) = TICK_GAPS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .percentiles();
    Diagnostics {
        frame_wait_timeouts: FRAME_WAIT_TIMEOUTS.load(Ordering::Relaxed),
        present_budget_timeouts: PRESENT_BUDGET_TIMEOUTS.load(Ordering::Relaxed),
        present_failed: PRESENT_FAILED.load(Ordering::Relaxed),
        present_retries: PRESENT_RETRIES.load(Ordering::Relaxed),
        occluded_skips: OCCLUDED_SKIPS.load(Ordering::Relaxed),
        device_recoveries: DEVICE_RECOVERIES.load(Ordering::Relaxed),
        composition_recoveries: COMPOSITION_RECOVERIES.load(Ordering::Relaxed),
        display_recoveries: DISPLAY_RECOVERIES.load(Ordering::Relaxed),
        atlas_deferred_rebuilds: ATLAS_DEFERRED_REBUILDS.load(Ordering::Relaxed),
        resize_fallbacks: RESIZE_FALLBACKS.load(Ordering::Relaxed),
        op_visits: OP_VISITS.load(Ordering::Relaxed),
        op_replay_budget: OP_REPLAY_BUDGET.load(Ordering::Relaxed),
        compositor_clock_ticks: COMPOSITOR_CLOCK_TICKS.load(Ordering::Relaxed),
        compositor_clock_used: COMPOSITOR_CLOCK_USES.load(Ordering::Relaxed),
        ticks_synthetic: TICKS_SYNTHETIC.load(Ordering::Relaxed),
        frame_id_gaps: FRAME_ID_GAPS.load(Ordering::Relaxed),
        clock_timeouts: CLOCK_TIMEOUTS.load(Ordering::Relaxed),
        clock_anomalies: CLOCK_ANOMALIES.load(Ordering::Relaxed),
        target_mismatch: TARGET_MISMATCH.load(Ordering::Relaxed),
        occluded_waits: OCCLUDED_WAITS.load(Ordering::Relaxed),
        late_deadlines: LATE_DEADLINES.load(Ordering::Relaxed),
        tick_gap_p50_us,
        tick_gap_p99_us,
        period_us: PRESENT_PERIOD_NANOS.load(Ordering::Relaxed) / 1_000,
        debug_warnings: debug.warning,
        debug_errors: debug.error,
        debug_corruption: debug.corruption,
    }
}

impl Diagnostics {
    pub(crate) fn describe(&self) -> smol_str::SmolStr {
        smol_str::format_smolstr!(
            "wait_timeouts={} present_budget_timeouts={} present_failed={} present_retries={} occluded_skips={} device_recoveries={} composition_recoveries={} display_recoveries={} atlas_deferred={} resize_fallbacks={} op_visits={}/{} clock_ticks={} compositor_clock_used={} ticks_synthetic={} frame_id_gaps={} clock_timeouts={} clock_anomalies={} target_mismatch={} occluded_waits={} late_deadlines={} tick_gap(p50/p99)={}/{}us period={}us debug(w/e/c)={}/{}/{}",
            self.frame_wait_timeouts,
            self.present_budget_timeouts,
            self.present_failed,
            self.present_retries,
            self.occluded_skips,
            self.device_recoveries,
            self.composition_recoveries,
            self.display_recoveries,
            self.atlas_deferred_rebuilds,
            self.resize_fallbacks,
            self.op_visits,
            self.op_replay_budget,
            self.compositor_clock_ticks,
            self.compositor_clock_used,
            self.ticks_synthetic,
            self.frame_id_gaps,
            self.clock_timeouts,
            self.clock_anomalies,
            self.target_mismatch,
            self.occluded_waits,
            self.late_deadlines,
            self.tick_gap_p50_us,
            self.tick_gap_p99_us,
            self.period_us,
            self.debug_warnings,
            self.debug_errors,
            self.debug_corruption
        )
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{Diagnostics, snapshot};

    #[test]
    fn the_snapshot_is_monotonic_and_describable() {
        let first = snapshot();
        super::frame_wait_timeout();
        super::occluded_skipped();
        super::present_retried();
        super::display_recovered();
        super::compositor_clock_used();
        super::compositor_clock_tick();
        super::synthetic_tick();
        super::frame_id_gaps(2);
        super::clock_timeout();
        super::clock_anomaly();
        super::target_mismatch();
        super::occluded_wait();
        super::late_deadline();
        super::present_budget_timeout();
        super::clock_period(Duration::from_nanos(16_666_667));
        super::clock_tick_gap(Duration::from_millis(16));
        super::clock_tick_gap(Duration::from_millis(17));
        let second = snapshot();
        assert!(second.frame_wait_timeouts > first.frame_wait_timeouts);
        assert!(second.occluded_skips > first.occluded_skips);
        assert!(second.present_retries > first.present_retries);
        assert!(
            second.display_recoveries > first.display_recoveries,
            "显示恢复必须进诊断快照"
        );
        assert!(second.compositor_clock_ticks > first.compositor_clock_ticks);
        assert!(second.compositor_clock_used > first.compositor_clock_used);
        assert!(second.ticks_synthetic > first.ticks_synthetic);
        assert_eq!(
            second.frame_id_gaps - first.frame_id_gaps,
            2,
            "跳帧数必须按差值累加"
        );
        assert!(second.clock_timeouts > first.clock_timeouts);
        assert!(second.clock_anomalies > first.clock_anomalies);
        assert!(second.target_mismatch > first.target_mismatch);
        assert!(second.occluded_waits > first.occluded_waits);
        assert!(second.late_deadlines > first.late_deadlines);
        assert!(second.present_budget_timeouts > first.present_budget_timeouts);
        assert_eq!(second.period_us, 16_666);
        assert!(second.tick_gap_p50_us >= 16, "{second:?}");
        assert!(second.tick_gap_p99_us >= second.tick_gap_p50_us);

        let text = second.describe();
        for needle in [
            "wait_timeouts=",
            "present_budget_timeouts=",
            "op_visits=",
            "occluded_skips=",
            "display_recoveries=",
            "clock_ticks=",
            "compositor_clock_used=",
            "clock_anomalies=",
            "target_mismatch=",
            "tick_gap(p50/p99)=",
            "period=",
            "debug(w/e/c)=",
        ] {
            assert!(text.contains(needle), "missing {needle} in {text}");
        }
        assert_eq!(Diagnostics::default().op_visits, 0);
    }
}
