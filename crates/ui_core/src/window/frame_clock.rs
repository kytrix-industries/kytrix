use std::{
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BeginFrame {
    present_deadline: Instant,
    sequence: u64,
}

impl BeginFrame {
    pub(crate) fn present_deadline(self) -> Instant {
        self.present_deadline
    }

    pub(crate) fn sequence(self) -> u64 {
        self.sequence
    }
}

#[derive(Debug, Default)]
struct FrameClockState {
    requested: bool,
    animating: bool,
    paused: bool,
    pending: Option<BeginFrame>,
    sequence: u64,
}

#[derive(Debug, Default)]
struct FrameClockCounters {
    produced: AtomicU64,
    superseded: AtomicU64,
    taken: AtomicU64,
}

#[cfg(any(test, feature = "perf-probe"))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct FrameClockCounterSnapshot {
    pub produced: u64,
    pub superseded: u64,
    pub taken: u64,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct FrameClock {
    state: Arc<Mutex<FrameClockState>>,
    counters: Arc<FrameClockCounters>,
}

impl FrameClock {
    pub(crate) fn request_frame(&self) -> bool {
        let mut state = self.lock();
        if state.requested {
            return false;
        }
        state.requested = true;
        true
    }

    pub(crate) fn set_animating(&self, animating: bool) -> bool {
        let mut state = self.lock();
        if state.animating == animating {
            return false;
        }
        state.animating = animating;
        true
    }

    #[cfg(test)]
    pub(crate) fn is_animating(&self) -> bool {
        self.lock().animating
    }

    #[cfg(test)]
    pub(crate) fn is_paused(&self) -> bool {
        self.lock().paused
    }

    pub(crate) fn needs_begin_frame(&self) -> bool {
        let state = self.lock();
        !state.paused && (state.requested || state.animating)
    }

    pub(crate) fn note_vsync(&self, vsync_at: Instant, period: Duration) -> bool {
        let mut state = self.lock();
        if state.paused || (!state.requested && !state.animating) {
            return false;
        }
        if state.pending.is_some() {
            self.counters.superseded.fetch_add(1, Ordering::Relaxed);
        }
        state.requested = false;
        state.sequence = state.sequence.saturating_add(1);
        state.pending = Some(BeginFrame {
            present_deadline: vsync_at + period,
            sequence: state.sequence,
        });
        self.counters.produced.fetch_add(1, Ordering::Relaxed);
        true
    }

    pub(crate) fn peek_begin_frame(&self) -> Option<BeginFrame> {
        self.lock().pending
    }

    pub(crate) fn take_begin_frame(&self) -> Option<BeginFrame> {
        let pending = self.lock().pending.take();
        if pending.is_some() {
            self.counters.taken.fetch_add(1, Ordering::Relaxed);
        }
        pending
    }

    #[cfg(any(test, feature = "perf-probe"))]
    pub(crate) fn counters(&self) -> FrameClockCounterSnapshot {
        FrameClockCounterSnapshot {
            produced: self.counters.produced.load(Ordering::Relaxed),
            superseded: self.counters.superseded.load(Ordering::Relaxed),
            taken: self.counters.taken.load(Ordering::Relaxed),
        }
    }

    pub(crate) fn pause(&self) -> bool {
        let mut state = self.lock();
        let changed = !state.paused;
        state.paused = true;
        state.pending = None;
        state.requested = false;
        changed
    }

    pub(crate) fn resume(&self) -> bool {
        let mut state = self.lock();
        let changed = state.paused;
        state.paused = false;
        changed
    }

    fn lock(&self) -> MutexGuard<'_, FrameClockState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{FrameClock, FrameClockCounterSnapshot};
    use crate::{
        interaction::{AnimationSpec, Easing},
        render::motion::{MotionBinding, MotionTable, MotionTrack, MotionValue},
    };

    const PERIOD: Duration = Duration::from_millis(8);

    #[test]
    fn requests_between_vsyncs_coalesce_into_a_single_begin_frame() {
        let clock = FrameClock::default();
        let t0 = Instant::now();
        clock.request_frame();
        clock.request_frame();
        clock.request_frame();
        clock.note_vsync(t0, PERIOD);
        let frame = clock.take_begin_frame().expect("请求后第一拍必须产帧");
        assert_eq!(frame.sequence(), 1);
        assert_eq!(frame.present_deadline(), t0 + PERIOD);
        assert!(
            clock.take_begin_frame().is_none(),
            "一次请求只能产一个 token"
        );
        clock.note_vsync(t0 + PERIOD, PERIOD);
        assert!(
            clock.take_begin_frame().is_none(),
            "请求已合并消费，没有新请求不得再产帧"
        );
    }

    #[test]
    fn a_vsync_without_work_produces_no_begin_frame() {
        let clock = FrameClock::default();
        let t0 = Instant::now();
        for step in 0..3 {
            clock.note_vsync(t0 + PERIOD * step, PERIOD);
        }
        assert!(clock.take_begin_frame().is_none(), "无工作不得产帧");
    }

    #[test]
    fn needs_begin_frame_tracks_requests_animation_and_pause() {
        let clock = FrameClock::default();
        assert!(!clock.needs_begin_frame(), "空闲时钟不得要求产帧");
        assert!(clock.request_frame());
        assert!(!clock.request_frame(), "重复请求必须合并");
        assert!(clock.needs_begin_frame());
        clock.note_vsync(Instant::now(), PERIOD);
        let _ = clock.take_begin_frame();
        assert!(!clock.needs_begin_frame(), "请求已被 vsync 消费");
        assert!(clock.set_animating(true));
        assert!(!clock.set_animating(true));
        assert!(clock.needs_begin_frame(), "animating 必须持续产帧");
        assert!(clock.pause());
        assert!(!clock.needs_begin_frame(), "pause 期间不得要求产帧");
        assert!(clock.resume());
        assert!(!clock.resume());
        assert!(clock.needs_begin_frame(), "resume 后 animating 恢复产帧");
    }

    #[test]
    fn an_animating_clock_produces_one_begin_frame_per_vsync() {
        let clock = FrameClock::default();
        let t0 = Instant::now();
        assert!(!clock.is_animating());
        clock.set_animating(true);
        assert!(clock.is_animating());
        for step in 0..3 {
            let vsync = t0 + PERIOD * step;
            clock.note_vsync(vsync, PERIOD);
            let frame = clock
                .take_begin_frame()
                .expect("animating 时每个 vsync 必须产帧");
            assert_eq!(frame.sequence(), u64::from(step) + 1);
            assert_eq!(frame.present_deadline(), vsync + PERIOD);
        }
        clock.set_animating(false);
        assert!(!clock.is_animating());
        clock.note_vsync(t0 + PERIOD * 3, PERIOD);
        assert!(
            clock.take_begin_frame().is_none(),
            "停止 animating 后不得产帧"
        );
    }

    #[test]
    fn present_deadline_is_one_period_after_the_vsync() {
        let clock = FrameClock::default();
        let vsync_at = Instant::now() + Duration::from_millis(3);
        let period = Duration::from_millis(16);
        clock.request_frame();
        clock.note_vsync(vsync_at, period);
        let frame = clock.take_begin_frame().expect("请求后必须产帧");
        assert_eq!(frame.present_deadline(), vsync_at + period);
    }

    #[test]
    fn an_unconsumed_begin_frame_is_replaced_by_the_latest_vsync() {
        let clock = FrameClock::default();
        let t0 = Instant::now();
        clock.set_animating(true);
        clock.note_vsync(t0, PERIOD);
        clock.note_vsync(t0 + PERIOD, PERIOD);
        let frame = clock.take_begin_frame().expect("必须有待取 token");
        assert_eq!(frame.sequence(), 2, "未取走的旧 token 被最新 vsync 替换");
        assert_eq!(frame.present_deadline(), t0 + PERIOD * 2);
        assert!(clock.take_begin_frame().is_none());
    }

    #[test]
    fn a_new_request_with_a_pending_token_coalesces_into_one_latest_frame() {
        let clock = FrameClock::default();
        let t0 = Instant::now();
        clock.request_frame();
        clock.note_vsync(t0, PERIOD);
        clock.request_frame();
        clock.note_vsync(t0 + PERIOD, PERIOD);
        let frame = clock.take_begin_frame().expect("必须有待取 token");
        assert_eq!(frame.sequence(), 2);
        assert_eq!(frame.present_deadline(), t0 + PERIOD * 2);
        assert!(
            clock.take_begin_frame().is_none(),
            "两次请求只保留一个最新 token"
        );
        clock.note_vsync(t0 + PERIOD * 2, PERIOD);
        assert!(clock.take_begin_frame().is_none(), "请求已被消费");
    }

    #[test]
    fn a_request_queued_before_pause_does_not_survive_resume() {
        let clock = FrameClock::default();
        let t0 = Instant::now();
        clock.request_frame();
        clock.pause();
        assert!(clock.is_paused());
        clock.resume();
        assert!(!clock.is_paused());
        clock.note_vsync(t0, PERIOD);
        assert!(
            clock.take_begin_frame().is_none(),
            "pause 必须清掉排队的请求"
        );
        clock.request_frame();
        clock.note_vsync(t0 + PERIOD, PERIOD);
        assert!(
            clock.take_begin_frame().is_some(),
            "resume 后新请求照常产帧"
        );
    }

    #[test]
    fn a_request_during_pause_takes_effect_once_after_resume() {
        let clock = FrameClock::default();
        let t0 = Instant::now();
        clock.pause();
        clock.request_frame();
        clock.note_vsync(t0, PERIOD);
        assert!(clock.take_begin_frame().is_none(), "pause 期间不得产帧");
        clock.note_vsync(t0 + PERIOD, PERIOD);
        assert!(
            clock.take_begin_frame().is_none(),
            "pause 期间保留的请求不得提前产帧"
        );
        clock.resume();
        clock.note_vsync(t0 + PERIOD * 2, PERIOD);
        let frame = clock
            .take_begin_frame()
            .expect("resume 后保留的请求必须产一帧");
        assert_eq!(frame.sequence(), 1);
        assert_eq!(frame.present_deadline(), t0 + PERIOD * 3);
        clock.note_vsync(t0 + PERIOD * 3, PERIOD);
        assert!(clock.take_begin_frame().is_none(), "保留的请求只产一帧");
    }

    #[test]
    fn pausing_stops_animating_frames_until_resume() {
        let clock = FrameClock::default();
        let t0 = Instant::now();
        clock.set_animating(true);
        clock.note_vsync(t0, PERIOD);
        clock.pause();
        assert!(
            clock.take_begin_frame().is_none(),
            "pause 必须清掉待取 token"
        );
        clock.note_vsync(t0 + PERIOD, PERIOD);
        assert!(clock.take_begin_frame().is_none(), "pause 期间不得产帧");
        clock.resume();
        clock.note_vsync(t0 + PERIOD * 2, PERIOD);
        let frame = clock
            .take_begin_frame()
            .expect("resume 后 animating 恢复产帧");
        assert_eq!(frame.sequence(), 2, "pause 不得重置 sequence");
        assert_eq!(frame.present_deadline(), t0 + PERIOD * 3);
    }

    #[test]
    fn sequences_increase_strictly_across_request_animation_and_resume() {
        let clock = FrameClock::default();
        let t0 = Instant::now();
        let mut sequences: Vec<u64> = Vec::new();
        clock.request_frame();
        clock.note_vsync(t0, PERIOD);
        sequences.push(clock.take_begin_frame().expect("请求产帧").sequence());
        clock.set_animating(true);
        clock.note_vsync(t0 + PERIOD, PERIOD);
        sequences.push(clock.take_begin_frame().expect("animating 产帧").sequence());
        clock.pause();
        clock.resume();
        clock.note_vsync(t0 + PERIOD * 2, PERIOD);
        sequences.push(clock.take_begin_frame().expect("resume 后产帧").sequence());
        clock.set_animating(false);
        clock.request_frame();
        clock.note_vsync(t0 + PERIOD * 3, PERIOD);
        sequences.push(clock.take_begin_frame().expect("请求产帧").sequence());
        assert_eq!(sequences, vec![1, 2, 3, 4]);
    }

    #[test]
    fn the_clock_handle_is_shared_across_threads() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<FrameClock>();
        let clock = FrameClock::default();
        clock.request_frame();
        let worker = clock.clone();
        let frame = std::thread::spawn(move || {
            worker.note_vsync(Instant::now(), PERIOD);
            worker.take_begin_frame()
        })
        .join()
        .expect("clock worker");
        let frame = frame.expect("工作线程必须产帧");
        assert_eq!(frame.sequence(), 1);
        assert!(
            clock.take_begin_frame().is_none(),
            "clone 与原始句柄共享同一份状态"
        );
    }

    #[test]
    fn jittered_high_refresh_vsync_sequences_sample_the_curve_at_actual_deadlines() {
        let start = Instant::now();
        let duration = Duration::from_secs(1);
        let table = MotionTable::new(vec![MotionTrack {
            binding: MotionBinding::Alpha {
                effect: 0,
                local: 1.0,
                divisor: 1.0,
                alpha: std::sync::Arc::<[u32]>::from([0u32]),
                linear_up: std::sync::Arc::<[u32]>::from([]),
            },
            value: MotionValue::Scalar { from: 1.0, to: 0.0 },
            start,
            curve: AnimationSpec::Tween {
                duration,
                easing: Easing::Linear,
            }
            .curve(),
        }]);
        let jitter_ms = [0.0f64, 0.5, 0.1, 0.7, 0.2, 0.6];
        for refresh in [144u32, 120, 60] {
            let clock = FrameClock::default();
            let period = Duration::from_secs_f64(1.0 / f64::from(refresh));
            clock.set_animating(true);
            let mut vsyncs: Vec<Instant> = Vec::new();
            let mut nominal = start;
            let mut step = 0usize;
            while nominal < start + Duration::from_millis(1100) {
                let jitter = jitter_ms[step % jitter_ms.len()];
                vsyncs.push(nominal + Duration::from_secs_f64(jitter / 1000.0));
                step += 1;
                nominal += period;
                if step.is_multiple_of(43) {
                    nominal += period;
                }
            }
            let mut previous_value: Option<f32> = None;
            let mut previous_deadline: Option<Instant> = None;
            let mut deltas: Vec<f64> = Vec::new();
            let mut deadline_gaps: Vec<f64> = Vec::new();
            let mut sampled = 0usize;
            for vsync in &vsyncs {
                if !clock.note_vsync(*vsync, period) {
                    continue;
                }
                let frame = clock
                    .take_begin_frame()
                    .expect("animating 必须逐 vsync 产帧");
                let deadline = frame.present_deadline();
                assert_eq!(
                    deadline.saturating_duration_since(*vsync),
                    period,
                    "refresh={refresh} BeginFrame 必须先固定一个刷新周期的呈现延迟"
                );
                let elapsed = deadline.saturating_duration_since(start);
                if elapsed > duration {
                    break;
                }
                let value = table.evaluate(deadline).value_for(0).expect("轨道值");
                let independent = 1.0 - elapsed.as_secs_f32() / duration.as_secs_f32();
                assert!(
                    (value - independent).abs() < 1e-4,
                    "refresh={refresh} 第 {step} 帧必须精确采样实际 deadline：{value} vs {independent}"
                );
                if let (Some(previous), Some(last_deadline)) = (previous_value, previous_deadline) {
                    let gap = deadline
                        .saturating_duration_since(last_deadline)
                        .as_secs_f64();
                    deltas.push(f64::from(previous - value));
                    deadline_gaps.push(gap);
                }
                previous_value = Some(value);
                previous_deadline = Some(deadline);
                sampled += 1;
            }
            assert!(
                sampled + 8 >= refresh as usize,
                "refresh={refresh} 1s 内必须采样接近 refresh 次（实际 {sampled}，跳过 vsync 与截止帧占余量）"
            );
            let min_gap = deadline_gaps.iter().copied().fold(f64::MAX, f64::min);
            let max_gap = deadline_gaps.iter().copied().fold(0.0f64, f64::max);
            assert!(
                max_gap - min_gap > 1e-4,
                "refresh={refresh} 抖动后的 deadline 间隔必须保留真实抖动（{min_gap}..{max_gap}），不得被量化"
            );
            let span: f64 = deadline_gaps.iter().sum();
            let total: f64 = deltas.iter().sum::<f64>();
            let expected_total = span / duration.as_secs_f64();
            assert!(
                (total - expected_total).abs() < 1e-4,
                "refresh={refresh} 累积采样进度必须等于实际经过时间（{total} vs {expected_total}）"
            );
            for (delta, gap) in deltas.iter().zip(deadline_gaps.iter()) {
                let velocity = delta / gap;
                let expected_velocity = 1.0 / duration.as_secs_f64();
                assert!(
                    (velocity - expected_velocity).abs() < 1e-3,
                    "refresh={refresh} 每帧采样速度必须与连续时间一致（{velocity} vs {expected_velocity}），无 24Hz 阶梯"
                );
                assert!(
                    *delta > 0.0,
                    "refresh={refresh} 每帧必须真实推进，不得出现零增量阶梯"
                );
            }
        }
    }

    #[test]
    fn the_token_counters_separate_produced_superseded_and_taken_frames() {
        let clock = FrameClock::default();
        let t0 = Instant::now();
        let before = clock.counters();
        clock.set_animating(true);
        clock.note_vsync(t0, PERIOD);
        clock.note_vsync(t0 + PERIOD, PERIOD);
        let superseded_once = clock.counters();
        assert_eq!(superseded_once.produced - before.produced, 2);
        assert_eq!(superseded_once.superseded - before.superseded, 1);
        assert_eq!(superseded_once.taken - before.taken, 0);
        assert!(clock.take_begin_frame().is_some());
        let taken_once = clock.counters();
        assert_eq!(taken_once.taken - before.taken, 1);
        assert_eq!(
            taken_once.produced - before.produced,
            2,
            "取走 token 不得改变产出计数"
        );
        assert_eq!(
            FrameClockCounterSnapshot::default().produced,
            0,
            "默认计数必须从零开始"
        );
    }
}
