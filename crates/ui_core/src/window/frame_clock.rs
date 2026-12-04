use std::{
    sync::{Arc, Mutex, MutexGuard, PoisonError},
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
    #[cfg(test)]
    completion_deadline: Option<Instant>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct FrameClock(Arc<Mutex<FrameClockState>>);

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
        state.requested = false;
        state.sequence = state.sequence.saturating_add(1);
        state.pending = Some(BeginFrame {
            present_deadline: vsync_at + period,
            sequence: state.sequence,
        });
        true
    }

    pub(crate) fn peek_begin_frame(&self) -> Option<BeginFrame> {
        self.lock().pending
    }

    pub(crate) fn take_begin_frame(&self) -> Option<BeginFrame> {
        self.lock().pending.take()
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

    #[cfg(test)]
    pub(crate) fn set_completion_deadline(&self, deadline: Option<Instant>) {
        self.lock().completion_deadline = deadline;
    }

    #[cfg(test)]
    pub(crate) fn next_completion_deadline(&self) -> Option<Instant> {
        self.lock().completion_deadline
    }

    fn lock(&self) -> MutexGuard<'_, FrameClockState> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::FrameClock;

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
    fn the_completion_deadline_is_independent_of_vsync_and_pause() {
        let clock = FrameClock::default();
        let t0 = Instant::now();
        let completion = t0 + Duration::from_millis(250);
        assert_eq!(clock.next_completion_deadline(), None);
        clock.set_completion_deadline(Some(completion));
        clock.note_vsync(t0 + PERIOD, PERIOD);
        assert_eq!(clock.next_completion_deadline(), Some(completion));
        clock.set_animating(true);
        clock.note_vsync(t0 + PERIOD * 2, PERIOD);
        clock.pause();
        assert_eq!(
            clock.next_completion_deadline(),
            Some(completion),
            "pause 不得清掉完成期限"
        );
        clock.set_completion_deadline(None);
        assert_eq!(clock.next_completion_deadline(), None);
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
}
