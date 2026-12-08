use std::{
    mem::size_of,
    sync::OnceLock,
    time::{Duration, Instant},
};

use windows::Win32::{
    Foundation::{HANDLE, HWND},
    Graphics::{
        DirectComposition::{
            COMPOSITION_FRAME_ID_CONFIRMED, COMPOSITION_FRAME_ID_CREATED, COMPOSITION_FRAME_STATS,
            COMPOSITION_STATS_MAX_TARGETS, COMPOSITION_TARGET_ID, DCompositionGetFrameId,
            DCompositionGetStatistics, DCompositionGetTargetStatistics,
            DCompositionWaitForCompositorClock,
        },
        Dwm::{DWM_TIMING_INFO, DwmGetCompositionTimingInfo},
    },
    System::{
        Performance::{QueryPerformanceCounter, QueryPerformanceFrequency},
        Threading::{INFINITE, WaitForMultipleObjects},
    },
};

use super::display;
use crate::{
    platform::windows::display_config::{self, DisplaySource},
    render::windows::diagnostics,
    window::pacer::{self, TargetKey, Timeline, WaitPlan, WaitWake},
};

const QPC_LEAD_LIMIT_SECS: f64 = 1.0;
const DISPLAY_RETRY_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TimelineObservation {
    pub presentation: Option<Timeline>,
    pub global: Option<Timeline>,
    pub degraded: bool,
}

#[derive(Clone, Copy, Debug, Default)]
struct DisplayCache {
    epoch: u64,
    monitor: isize,
    source: Option<DisplaySource>,
    retried_at: Option<Instant>,
}

pub(crate) struct CompositorClock {
    frequency: i64,
    anchor: OnceLock<(i64, Instant)>,
    suspended: bool,
    suspended_frame_id: Option<u64>,
    display: DisplayCache,
    created: Option<u64>,
    cached: Option<(u64, u64, TimelineObservation)>,
    last_global: Option<Timeline>,
    targets: [COMPOSITION_TARGET_ID; COMPOSITION_STATS_MAX_TARGETS as usize],
}

impl CompositorClock {
    pub(crate) fn new() -> Self {
        let mut frequency = 0i64;
        let frequency =
            unsafe { QueryPerformanceFrequency(&mut frequency) }.map_or(0, |()| frequency);
        Self {
            frequency,
            anchor: OnceLock::new(),
            suspended: false,
            suspended_frame_id: None,
            display: DisplayCache::default(),
            created: None,
            cached: None,
            last_global: None,
            targets: [COMPOSITION_TARGET_ID::default(); COMPOSITION_STATS_MAX_TARGETS as usize],
        }
    }

    pub(crate) fn suspended(&self) -> bool {
        self.suspended
    }

    pub(crate) fn invalidate_display(&mut self) {
        self.display = DisplayCache::default();
    }

    pub(crate) fn wait(&self, handles: &[HANDLE], plan: &WaitPlan) -> WaitWake {
        let result = if plan.clock() {
            let timeout = plan.timeout().unwrap_or(pacer::DEFAULT_PERIOD);
            unsafe {
                DCompositionWaitForCompositorClock(
                    Some(handles),
                    pacer::wait_timeout_millis(timeout),
                )
            }
        } else {
            let timeout = plan.timeout().map_or(INFINITE, pacer::wait_timeout_millis);
            unsafe { WaitForMultipleObjects(handles, false, timeout) }.0
        };
        pacer::classify_wait(result, plan)
    }

    pub(crate) fn note_wake(&mut self, wake: WaitWake) {
        match wake {
            WaitWake::Occluded => {
                self.suspended = true;
                self.suspended_frame_id =
                    unsafe { DCompositionGetFrameId(COMPOSITION_FRAME_ID_CREATED) }.ok();
            }
            WaitWake::Clock
            | WaitWake::Work
            | WaitWake::Completion
            | WaitWake::PresentBudget
            | WaitWake::Stop => self.suspended = false,
            WaitWake::Timeout | WaitWake::Failed(_) => {}
        }
    }

    pub(crate) fn poll_resumed(&mut self) -> bool {
        if !self.suspended {
            return false;
        }
        let current = unsafe { DCompositionGetFrameId(COMPOSITION_FRAME_ID_CREATED) }.ok();
        let resumed = match (self.suspended_frame_id, current) {
            (Some(suspended), Some(current)) => current != suspended,
            _ => false,
        };
        if resumed {
            self.suspended = false;
            self.suspended_frame_id = None;
        }
        resumed
    }

    pub(crate) fn observe_created(&mut self) -> Option<u64> {
        match unsafe { DCompositionGetFrameId(COMPOSITION_FRAME_ID_CREATED) } {
            Ok(frame_id) => {
                self.created = Some(frame_id);
                Some(frame_id)
            }
            Err(_) => {
                diagnostics::clock_anomaly();
                None
            }
        }
    }

    pub(crate) fn created(&self) -> Option<u64> {
        self.created
    }

    pub(crate) fn observe(
        &mut self,
        hwnd: HWND,
        frame_id: u64,
        now: Instant,
    ) -> TimelineObservation {
        if self.frequency <= 0 || self.anchor().is_none() {
            return TimelineObservation {
                presentation: None,
                global: None,
                degraded: true,
            };
        }
        let anchor = self.anchor().expect("anchor was checked above");
        let Some(confirmed) = self.confirmed_frame_id() else {
            return TimelineObservation {
                presentation: None,
                global: self.extrapolated_global(now),
                degraded: true,
            };
        };
        if let Some((cached_created, cached_confirmed, observation)) = self.cached
            && cached_created == frame_id
            && cached_confirmed == confirmed
        {
            return observation;
        }
        let lag = frame_id.saturating_sub(confirmed);
        let mut stats = COMPOSITION_FRAME_STATS::default();
        let mut target_count = 0u32;
        let fetched = unsafe {
            DCompositionGetStatistics(
                confirmed,
                &mut stats,
                COMPOSITION_STATS_MAX_TARGETS,
                Some(self.targets.as_mut_ptr()),
                Some(&mut target_count),
            )
        };
        let (global, presentation, degraded) = if fetched.is_ok() {
            let target_count = target_count.min(COMPOSITION_STATS_MAX_TARGETS) as usize;
            let mut degraded = false;
            let global = self.global_timeline(&stats, lag, anchor, now, &mut degraded);
            let presentation = self.presentation_timeline(
                hwnd,
                confirmed,
                lag,
                target_count,
                anchor,
                now,
                &mut degraded,
            );
            (global, presentation, degraded)
        } else {
            (self.extrapolated_global(now), None, true)
        };
        let observation = TimelineObservation {
            presentation,
            global,
            degraded,
        };
        if !degraded {
            self.cached = Some((frame_id, confirmed, observation));
        }
        observation
    }

    fn confirmed_frame_id(&self) -> Option<u64> {
        match unsafe { DCompositionGetFrameId(COMPOSITION_FRAME_ID_CONFIRMED) } {
            Ok(frame_id) => Some(frame_id),
            Err(_) => {
                diagnostics::clock_anomaly();
                None
            }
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

    fn global_timeline(
        &mut self,
        stats: &COMPOSITION_FRAME_STATS,
        lag: u64,
        anchor: (i64, Instant),
        now: Instant,
        degraded: &mut bool,
    ) -> Option<Timeline> {
        let period = match qpc_duration(stats.framePeriod, self.frequency) {
            Some(period) => period,
            None => {
                *degraded = true;
                self.dwm_period()
                    .or_else(|| self.last_global.map(|timeline| timeline.period))?
            }
        };
        let base = match qpc_instant(stats.targetTime, anchor.0, anchor.1, now, self.frequency) {
            Some(base) => base,
            None => {
                *degraded = true;
                self.last_global.map(|timeline| timeline.target_at)?
            }
        };
        let ahead = u32::try_from(lag).unwrap_or(u32::MAX);
        let target_at = frame_target(base, period, ahead)?;
        let timeline = Timeline { target_at, period };
        self.last_global = Some(timeline);
        Some(timeline)
    }

    fn presentation_timeline(
        &mut self,
        hwnd: HWND,
        confirmed: u64,
        lag: u64,
        target_count: usize,
        anchor: (i64, Instant),
        now: Instant,
        degraded: &mut bool,
    ) -> Option<Timeline> {
        let source = self.display_source(hwnd, now)?;
        let mut keys = [TargetKey::default(); COMPOSITION_STATS_MAX_TARGETS as usize];
        for (key, target) in keys.iter_mut().zip(self.targets[..target_count].iter()) {
            *key = TargetKey {
                adapter_low: target.displayAdapterLuid.LowPart,
                adapter_high: target.displayAdapterLuid.HighPart,
                source_id: target.vidPnSourceId,
                target_id: target.vidPnTargetId,
            };
        }
        let index = match pacer::match_target(&keys[..target_count], source.target_key()) {
            pacer::TargetMatch::Exact(index) | pacer::TargetMatch::SourceOnly(index) => index,
            pacer::TargetMatch::Unmatched => return None,
        };
        let Ok(stats) =
            (unsafe { DCompositionGetTargetStatistics(confirmed, &self.targets[index]) })
        else {
            return None;
        };
        let period = match qpc_duration(stats.vblankDuration, self.frequency) {
            Some(period) => period,
            None => {
                *degraded = true;
                return None;
            }
        };
        let base = qpc_instant(stats.presentTime, anchor.0, anchor.1, now, self.frequency)
            .or_else(|| {
                qpc_instant(
                    stats.presentedStats.time,
                    anchor.0,
                    anchor.1,
                    now,
                    self.frequency,
                )
            })?;
        let ahead = u32::try_from(lag.saturating_add(1)).unwrap_or(u32::MAX);
        let target_at = frame_target(base, period, ahead)?;
        Some(Timeline { target_at, period })
    }

    fn extrapolated_global(&self, now: Instant) -> Option<Timeline> {
        self.last_global.map(|timeline| Timeline {
            target_at: pacer::align_target(timeline.target_at, timeline.period, now).0,
            period: timeline.period,
        })
    }

    fn display_source(&mut self, hwnd: HWND, now: Instant) -> Option<DisplaySource> {
        let epoch = display::epoch();
        let monitor = display_config::monitor_handle(hwnd);
        let changed = epoch != self.display.epoch || monitor != self.display.monitor;
        let retry = self.display.source.is_none()
            && self
                .display
                .retried_at
                .is_none_or(|at| now.saturating_duration_since(at) >= DISPLAY_RETRY_INTERVAL);
        self.display.epoch = epoch;
        self.display.monitor = monitor;
        if changed || retry {
            self.display.retried_at = Some(now);
            self.display.source = display_config::display_source(hwnd);
        }
        self.display.source
    }

    fn dwm_period(&self) -> Option<Duration> {
        let mut info = DWM_TIMING_INFO {
            cbSize: size_of::<DWM_TIMING_INFO>() as u32,
            ..Default::default()
        };
        unsafe { DwmGetCompositionTimingInfo(HWND::default(), &mut info) }.ok()?;
        qpc_duration(info.qpcRefreshPeriod, self.frequency)
    }
}

fn frame_target(base: Instant, period: Duration, ahead: u32) -> Option<Instant> {
    base.checked_add(period.saturating_mul(ahead))
}

fn qpc_duration(ticks: u64, frequency: i64) -> Option<Duration> {
    if frequency <= 0 || ticks == 0 {
        return None;
    }
    let nanos = (ticks as f64 / frequency as f64) * 1_000_000_000.0;
    if !nanos.is_finite() || !(1.0..=1_000_000_000.0).contains(&nanos) {
        return None;
    }
    pacer::normalize_period(Duration::from_nanos(nanos.round() as u64))
}

fn qpc_instant(
    qpc: u64,
    anchor_qpc: i64,
    anchor: Instant,
    now: Instant,
    frequency: i64,
) -> Option<Instant> {
    if frequency <= 0 || qpc == 0 {
        return None;
    }
    let ticks = i64::try_from(qpc).ok()?.checked_sub(anchor_qpc)?;
    let seconds = ticks as f64 / frequency as f64;
    if !seconds.is_finite() {
        return None;
    }
    let instant = if seconds >= 0.0 {
        anchor.checked_add(Duration::from_secs_f64(seconds))?
    } else {
        anchor.checked_sub(Duration::from_secs_f64(-seconds))?
    };
    let lead = instant.saturating_duration_since(now);
    let age = now.saturating_duration_since(instant);
    (lead <= Duration::from_secs_f64(QPC_LEAD_LIMIT_SECS)
        && age <= Duration::from_secs_f64(QPC_LEAD_LIMIT_SECS))
    .then_some(instant)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{qpc_duration, qpc_instant};

    const FREQUENCY: i64 = 10_000_000;

    #[test]
    fn qpc_periods_convert_and_normalize_to_display_periods() {
        assert_eq!(
            qpc_duration(166_667, FREQUENCY),
            Some(Duration::from_nanos(16_666_700)),
            "60Hz 的 framePeriod 必须换算成 16.67ms"
        );
        assert_eq!(
            qpc_duration(69_444, FREQUENCY),
            Some(Duration::from_nanos(6_944_400))
        );
        assert_eq!(qpc_duration(0, FREQUENCY), None);
        assert_eq!(qpc_duration(166_667, 0), None);
        assert_eq!(
            qpc_duration(1, FREQUENCY),
            Some(super::pacer::MIN_PERIOD),
            "异常快的周期必须 clamp 到 480Hz"
        );
        assert_eq!(
            qpc_duration(FREQUENCY as u64 / 10, FREQUENCY),
            Some(super::pacer::MAX_PERIOD),
            "异常慢的周期必须 clamp 到 24Hz"
        );
    }

    #[test]
    fn qpc_instants_are_bounded_by_result_staleness_not_anchor_age() {
        let now = Instant::now();
        for anchor_age in [Duration::from_secs(2), Duration::from_secs(10)] {
            let anchor = now - anchor_age;
            let anchor_qpc = 5_000_000i64;
            let current = (anchor_qpc + anchor_age.as_secs() as i64 * FREQUENCY) as u64;
            let target = qpc_instant(
                current + FREQUENCY as u64 / 60,
                anchor_qpc,
                anchor,
                now,
                FREQUENCY,
            )
            .expect("锚点年龄不得导致换算失败");
            assert!(
                target
                    .saturating_duration_since(now)
                    .abs_diff(Duration::from_secs_f64(166_666.0 / 10_000_000.0))
                    < Duration::from_millis(1),
                "锚点 {anchor_age:?} 后目标时刻仍必须正确换算"
            );
            assert!(
                qpc_instant(current, anchor_qpc, anchor, now, FREQUENCY)
                    .is_some_and(|at| at.saturating_duration_since(now) < Duration::from_millis(1)),
                "进程运行超过锚点 {anchor_age:?} 后当前 QPC 仍必须换算成功"
            );
        }
        let anchor = now - Duration::from_secs(30);
        let anchor_qpc = 5_000_000i64;
        let current = (anchor_qpc + 30 * FREQUENCY) as u64;
        let target = qpc_instant(
            current + FREQUENCY as u64 / 60,
            anchor_qpc,
            anchor,
            now,
            FREQUENCY,
        )
        .expect("锚点 30s 后仍必须换算成功");
        let expected = Duration::from_secs_f64(166_666.0 / 10_000_000.0);
        assert_eq!(
            target.saturating_duration_since(now),
            expected,
            "QPC→Instant 必须先以锚点换算成单调时钟"
        );
        assert!(qpc_instant(0, anchor_qpc, anchor, now, FREQUENCY).is_none());
        assert!(
            qpc_instant(
                current + 2 * FREQUENCY as u64,
                anchor_qpc,
                anchor,
                now,
                FREQUENCY
            )
            .is_none(),
            "超过 1s 前瞻的统计必须拒绝（陈旧/异常帧号）"
        );
        assert!(
            qpc_instant(
                current - 2 * FREQUENCY as u64,
                anchor_qpc,
                anchor,
                now,
                FREQUENCY
            )
            .is_none(),
            "超过 1s 滞后的统计必须拒绝"
        );
    }
}
