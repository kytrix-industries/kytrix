use std::time::{Duration, Instant};

pub(crate) const MIN_PERIOD: Duration = Duration::from_nanos(2_083_333);
pub(crate) const MAX_PERIOD: Duration = Duration::from_nanos(41_666_667);
pub(crate) const DEFAULT_PERIOD_NANOS: u64 = 16_666_667;
pub(crate) const DEFAULT_PERIOD: Duration = Duration::from_nanos(DEFAULT_PERIOD_NANOS);
pub(crate) const MIN_DEADLINE_LEAD: Duration = Duration::from_millis(2);
pub(crate) const MIN_WAIT_TIMEOUT: Duration = Duration::from_millis(1);
pub(crate) const MAX_WAIT_TIMEOUT: Duration = Duration::from_millis(100);
pub(crate) const PRESENT_FLIP_POLL: Duration = Duration::from_millis(4);
pub(crate) const OCCLUDED_POLL: Duration = Duration::from_millis(250);

const WAIT_OBJECT_0: u32 = 0;
const WAIT_TIMEOUT: u32 = 0x102;
const STATUS_GRAPHICS_PRESENT_OCCLUDED: u32 = 0xC01E_0006;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Timeline {
    pub target_at: Instant,
    pub period: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TimelineSource {
    Presentation,
    Global,
    Fallback,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TimelineChoice {
    pub timeline: Timeline,
    pub source: TimelineSource,
    pub mismatch: bool,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct TargetKey {
    pub adapter_low: u32,
    pub adapter_high: i32,
    pub source_id: u32,
    pub target_id: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TargetMatch {
    Exact(usize),
    SourceOnly(usize),
    Unmatched,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FrameAdvance {
    pub frame_id: u64,
    pub skipped: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ClockTick {
    pub vsync_at: Instant,
    pub period: Duration,
    pub late_advance: u64,
    pub synthetic: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WaitHandle {
    Work,
    Completion,
    PresentBudget,
    Stop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WaitWake {
    Clock,
    Work,
    Completion,
    PresentBudget,
    Stop,
    Timeout,
    Occluded,
    Failed(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WaitPlan {
    handles: [WaitHandle; 4],
    len: u8,
    clock: bool,
    timeout: Option<Duration>,
}

impl WaitPlan {
    pub(crate) fn handles(&self) -> &[WaitHandle] {
        &self.handles[..usize::from(self.len)]
    }

    pub(crate) fn clock(&self) -> bool {
        self.clock
    }

    pub(crate) fn timeout(&self) -> Option<Duration> {
        self.timeout
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Pacer {
    frame_ids: FrameIdTracker,
    last_period: Duration,
    last_target: Option<Instant>,
    frame_id_gaps: u64,
}

impl Pacer {
    pub(crate) fn new(period: Duration) -> Self {
        Self {
            frame_ids: FrameIdTracker::default(),
            last_period: normalize_period(period).unwrap_or(DEFAULT_PERIOD),
            last_target: None,
            frame_id_gaps: 0,
        }
    }

    pub(crate) fn last_period(&self) -> Duration {
        self.last_period
    }

    pub(crate) fn observe_frame_id(&mut self, frame_id: u64) -> Option<FrameAdvance> {
        let advance = self.frame_ids.observe(frame_id)?;
        self.frame_id_gaps = self.frame_id_gaps.saturating_add(advance.skipped);
        Some(advance)
    }

    pub(crate) fn take_frame_id_gaps(&mut self) -> u64 {
        core::mem::take(&mut self.frame_id_gaps)
    }

    pub(crate) fn park(&mut self) {
        self.frame_ids = FrameIdTracker::default();
    }

    pub(crate) fn tick(&mut self, choice: TimelineChoice, now: Instant) -> Option<ClockTick> {
        let period = choice.timeline.period;
        let (vsync_at, late_advance) = align_target(choice.timeline.target_at, period, now);
        if self.last_target.is_some_and(|last| vsync_at <= last) {
            return None;
        }
        self.last_target = Some(vsync_at);
        self.last_period = period;
        Some(ClockTick {
            vsync_at,
            period,
            late_advance,
            synthetic: false,
        })
    }

    pub(crate) fn timeout_tick(&mut self, now: Instant) -> Option<ClockTick> {
        if self.last_target.is_some_and(|last| last > now) {
            return None;
        }
        self.last_target = Some(now);
        Some(ClockTick {
            vsync_at: now,
            period: self.last_period,
            late_advance: 0,
            synthetic: true,
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PresentBudget {
    deferrals: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PresentBudgetDecision {
    Ready,
    Deferred,
    Forced,
}

impl PresentBudget {
    pub(crate) fn observe(&mut self, ready: bool) -> PresentBudgetDecision {
        if ready {
            self.deferrals = 0;
            return PresentBudgetDecision::Ready;
        }
        self.deferrals = self.deferrals.saturating_add(1);
        if self.deferrals > MAX_PRESENT_BUDGET_DEFERRALS {
            self.deferrals = 0;
            return PresentBudgetDecision::Forced;
        }
        PresentBudgetDecision::Deferred
    }
}

const MAX_PRESENT_BUDGET_DEFERRALS: u32 = 2;
const MISMATCH_TOLERANCE: Duration = Duration::from_millis(2);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct FrameIdTracker {
    last: Option<u64>,
}

impl FrameIdTracker {
    fn observe(&mut self, frame_id: u64) -> Option<FrameAdvance> {
        match self.last {
            Some(last) if frame_id <= last => None,
            Some(last) => {
                self.last = Some(frame_id);
                Some(FrameAdvance {
                    frame_id,
                    skipped: frame_id - last - 1,
                })
            }
            None => {
                self.last = Some(frame_id);
                Some(FrameAdvance {
                    frame_id,
                    skipped: 0,
                })
            }
        }
    }
}

pub(crate) fn normalize_period(period: Duration) -> Option<Duration> {
    if period.is_zero() {
        return None;
    }
    Some(period.clamp(MIN_PERIOD, MAX_PERIOD))
}

pub(crate) fn period_from_hz(hz: f32) -> Option<Duration> {
    period_from_hz_f64(f64::from(hz))
}

pub(crate) fn period_from_hz_f64(hz: f64) -> Option<Duration> {
    if !hz.is_finite() || hz <= 0.0 {
        return None;
    }
    let nanos = 1_000_000_000.0 / hz;
    if !(1.0..=1_000_000_000.0).contains(&nanos) {
        return None;
    }
    normalize_period(Duration::from_nanos(nanos.round() as u64))
}

pub(crate) fn clock_active(needs_begin_frame: bool, visible: bool, paused: bool) -> bool {
    needs_begin_frame && visible && !paused
}

pub(crate) fn pacing_timeout(period: Duration) -> Duration {
    normalize_period(period)
        .unwrap_or(DEFAULT_PERIOD)
        .saturating_mul(2)
        .clamp(MIN_WAIT_TIMEOUT, MAX_WAIT_TIMEOUT)
}

pub(crate) fn wait_timeout_millis(timeout: Duration) -> u32 {
    let millis = timeout.as_nanos().div_ceil(1_000_000);
    u32::try_from(millis.min(u128::from(u32::MAX)))
        .unwrap_or(u32::MAX)
        .max(1)
}

pub(crate) fn wait_plan(
    clock: bool,
    has_budget: bool,
    pending_frame: bool,
    flips_awaiting: bool,
    period: Duration,
) -> WaitPlan {
    let include_budget = has_budget && pending_frame;
    let handles = if include_budget {
        [
            WaitHandle::Work,
            WaitHandle::Completion,
            WaitHandle::PresentBudget,
            WaitHandle::Stop,
        ]
    } else {
        [
            WaitHandle::Work,
            WaitHandle::Completion,
            WaitHandle::Stop,
            WaitHandle::Stop,
        ]
    };
    let len = if include_budget { 4 } else { 3 };
    let (clock, timeout) = if clock {
        (true, Some(pacing_timeout(period)))
    } else if pending_frame {
        (false, Some(pacing_timeout(period)))
    } else if flips_awaiting {
        (false, Some(PRESENT_FLIP_POLL))
    } else {
        (false, None)
    };
    WaitPlan {
        handles,
        len,
        clock,
        timeout,
    }
}

pub(crate) fn occluded_wait_plan() -> WaitPlan {
    WaitPlan {
        handles: [
            WaitHandle::Work,
            WaitHandle::Completion,
            WaitHandle::Stop,
            WaitHandle::Stop,
        ],
        len: 3,
        clock: false,
        timeout: Some(OCCLUDED_POLL),
    }
}

pub(crate) fn classify_wait(result: u32, plan: &WaitPlan) -> WaitWake {
    if result == WAIT_TIMEOUT {
        return WaitWake::Timeout;
    }
    if result == STATUS_GRAPHICS_PRESENT_OCCLUDED {
        return WaitWake::Occluded;
    }
    let Some(index) = result.checked_sub(WAIT_OBJECT_0) else {
        return WaitWake::Failed(result);
    };
    let len = u32::from(plan.len);
    if plan.clock && index == len {
        return WaitWake::Clock;
    }
    let Some(handle) = plan.handles().get(index as usize) else {
        return WaitWake::Failed(result);
    };
    match handle {
        WaitHandle::Work => WaitWake::Work,
        WaitHandle::Completion => WaitWake::Completion,
        WaitHandle::PresentBudget => WaitWake::PresentBudget,
        WaitHandle::Stop => WaitWake::Stop,
    }
}

pub(crate) fn choose_timeline(
    presentation: Option<Timeline>,
    global: Option<Timeline>,
    last_period: Duration,
    now: Instant,
) -> TimelineChoice {
    match (
        presentation.and_then(valid_timeline),
        global.and_then(valid_timeline),
    ) {
        (Some(presentation), Some(global)) => TimelineChoice {
            mismatch: presentation.period.abs_diff(global.period) > MISMATCH_TOLERANCE,
            timeline: presentation,
            source: TimelineSource::Presentation,
        },
        (Some(presentation), None) => TimelineChoice {
            timeline: presentation,
            source: TimelineSource::Presentation,
            mismatch: false,
        },
        (None, Some(global)) => TimelineChoice {
            timeline: global,
            source: TimelineSource::Global,
            mismatch: false,
        },
        (None, None) => TimelineChoice {
            timeline: Timeline {
                target_at: now,
                period: normalize_period(last_period).unwrap_or(DEFAULT_PERIOD),
            },
            source: TimelineSource::Fallback,
            mismatch: false,
        },
    }
}

pub(crate) fn match_target(targets: &[TargetKey], wanted: TargetKey) -> TargetMatch {
    let mut source_only = None;
    for (index, target) in targets.iter().enumerate() {
        if target.adapter_low != wanted.adapter_low
            || target.adapter_high != wanted.adapter_high
            || target.source_id != wanted.source_id
        {
            continue;
        }
        if target.target_id == wanted.target_id {
            return TargetMatch::Exact(index);
        }
        source_only.get_or_insert(index);
    }
    source_only.map_or(TargetMatch::Unmatched, TargetMatch::SourceOnly)
}

fn valid_timeline(timeline: Timeline) -> Option<Timeline> {
    Some(Timeline {
        target_at: timeline.target_at,
        period: normalize_period(timeline.period)?,
    })
}

pub(crate) fn align_target(target_at: Instant, period: Duration, now: Instant) -> (Instant, u64) {
    let deadline = target_at + period;
    let minimum = now + MIN_DEADLINE_LEAD;
    if deadline >= minimum {
        return (target_at, 0);
    }
    let deficit = minimum.duration_since(deadline);
    let advance = deficit.as_nanos().div_ceil(period.as_nanos().max(1));
    let advance = u32::try_from(advance).unwrap_or(u32::MAX);
    let aligned = target_at
        .checked_add(period.saturating_mul(advance))
        .unwrap_or(minimum);
    (aligned, u64::from(advance))
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{
        DEFAULT_PERIOD, FrameAdvance, MAX_PERIOD, MAX_WAIT_TIMEOUT, MIN_DEADLINE_LEAD, MIN_PERIOD,
        Pacer, STATUS_GRAPHICS_PRESENT_OCCLUDED, TargetKey, TargetMatch, Timeline, TimelineSource,
        WAIT_TIMEOUT, WaitHandle, WaitWake, choose_timeline, classify_wait, clock_active,
        match_target, normalize_period, occluded_wait_plan, pacing_timeout, period_from_hz,
        wait_plan, wait_timeout_millis,
    };

    const PERIOD_60: Duration = Duration::from_nanos(16_666_667);
    const PERIOD_120: Duration = Duration::from_nanos(8_333_333);
    const PERIOD_144: Duration = Duration::from_nanos(6_944_444);

    fn timeline(target_at: Instant, period: Duration) -> Timeline {
        Timeline { target_at, period }
    }

    fn pacing() -> super::WaitPlan {
        wait_plan(true, true, true, false, PERIOD_60)
    }

    #[test]
    fn a_stable_clock_produces_one_tick_per_period() {
        let start = Instant::now();
        let mut pacer = Pacer::new(PERIOD_60);
        let mut tokens = 0usize;
        for step in 0..4u64 {
            let frame_id = step + 1;
            let target_at = start + PERIOD_60 * (step as u32 + 1);
            let advance = pacer.observe_frame_id(frame_id).expect("新帧号必须推进");
            assert_eq!(advance.skipped, 0);
            let choice = choose_timeline(
                Some(timeline(target_at, PERIOD_60)),
                None,
                PERIOD_60,
                target_at,
            );
            let tick = pacer.tick(choice, target_at).expect("新目标必须产拍");
            assert_eq!(tick.vsync_at, target_at);
            assert_eq!(tick.period, PERIOD_60);
            assert_eq!(tick.late_advance, 0, "目标时刻在未来不得前移");
            assert!(!tick.synthetic);
            assert_eq!(pacer.last_period(), PERIOD_60);
            tokens += 1;
        }
        assert_eq!(tokens, 4, "每个新帧号恰好一个 token");
        assert_eq!(pacer.take_frame_id_gaps(), 0);
    }

    #[test]
    fn a_handle_wake_does_not_steal_the_clock_tick() {
        let mut pacer = Pacer::new(PERIOD_60);
        let first = pacer.observe_frame_id(7).expect("首拍");
        assert_eq!(
            first,
            FrameAdvance {
                frame_id: 7,
                skipped: 0
            }
        );
        assert!(
            pacer.observe_frame_id(7).is_none(),
            "work 事件与时钟同时就绪时不得重复推进同一帧号"
        );
        let second = pacer.observe_frame_id(8).expect("下一帧号仍必须产拍");
        assert_eq!(second.skipped, 0);
        assert!(pacer.observe_frame_id(6).is_none(), "陈旧帧号不得回退状态");
        assert_eq!(pacer.take_frame_id_gaps(), 0);
        let plan = pacing();
        let count = u32::try_from(plan.handles().len()).expect("handle count");
        assert_eq!(classify_wait(0, &plan), WaitWake::Work);
        assert_eq!(
            classify_wait(super::WAIT_OBJECT_0 + count, &plan),
            WaitWake::Clock,
            "WAIT_OBJECT_0 + count 才是时钟拍"
        );
    }

    #[test]
    fn skipped_frame_ids_merge_into_one_token() {
        let start = Instant::now();
        let mut pacer = Pacer::new(PERIOD_60);
        pacer.observe_frame_id(1).expect("首拍");
        let advance = pacer.observe_frame_id(5).expect("跳帧后仍需产拍");
        assert_eq!(advance.frame_id, 5);
        assert_eq!(advance.skipped, 3, "2/3/4 三拍被合并进一个 token");
        assert_eq!(
            pacer.take_frame_id_gaps(),
            3,
            "frame_id_gaps 必须累计跳过的帧号"
        );
        assert_eq!(pacer.take_frame_id_gaps(), 0, "计数取走后清零");
        assert!(pacer.observe_frame_id(5).is_none());
        let choice = choose_timeline(Some(timeline(start, PERIOD_60)), None, PERIOD_60, start);
        let tick = pacer.tick(choice, start).expect("首拍必须产拍");
        assert!(!tick.synthetic, "帧号追赶快进仍是真实时钟拍");
    }

    #[test]
    fn a_timeout_produces_a_synthetic_tick() {
        let start = Instant::now();
        let mut pacer = Pacer::new(PERIOD_120);
        let now = start + Duration::from_millis(9);
        let tick = pacer.timeout_tick(now).expect("超时必须合成一拍");
        assert!(tick.synthetic, "超时必须标记合成拍");
        assert_eq!(tick.vsync_at, now);
        assert_eq!(tick.period, PERIOD_120, "合成拍沿用最近一次真实周期");
        assert_eq!(tick.late_advance, 0);

        let target_at = start + PERIOD_120 * 2;
        let advance = pacer.observe_frame_id(42).expect("超时后的真实时钟拍");
        assert_eq!(advance.skipped, 0);
        let choice = choose_timeline(
            Some(timeline(target_at, PERIOD_120)),
            None,
            PERIOD_120,
            target_at,
        );
        let tick = pacer.tick(choice, target_at).expect("新目标必须产拍");
        assert!(!tick.synthetic, "真实拍必须重新锁定");
        assert_eq!(tick.vsync_at, target_at);
        assert_eq!(tick.period, PERIOD_120);
        assert_eq!(pacer.take_frame_id_gaps(), 0);
    }

    #[test]
    fn an_idle_pacer_never_waits_on_the_clock() {
        assert!(!clock_active(false, true, false), "无产帧需求不得等时钟");
        assert!(!clock_active(true, false, false), "不可见不得等时钟");
        assert!(!clock_active(true, true, true), "暂停不得等时钟");
        assert!(clock_active(true, true, false));

        let parked = wait_plan(false, true, false, false, PERIOD_60);
        assert!(!parked.clock(), "Parked 不得使用合成器时钟等待");
        assert_eq!(parked.timeout(), None, "Parked 必须 INFINITE（0 周期唤醒）");
        assert_eq!(
            parked.handles(),
            &[WaitHandle::Work, WaitHandle::Completion, WaitHandle::Stop],
            "Parked 只等工作/完成/停止，预算 handle 不得造成唤醒"
        );
        let bounded = wait_plan(false, true, false, true, PERIOD_60);
        assert!(!bounded.clock());
        assert_eq!(bounded.timeout(), Some(super::PRESENT_FLIP_POLL));
    }

    #[test]
    fn resume_produces_the_first_tick_immediately() {
        let start = Instant::now();
        let mut pacer = Pacer::new(PERIOD_60);
        pacer.observe_frame_id(2).expect("暂停前的最后一拍");
        assert!(!clock_active(true, true, true), "暂停时不得进入 Pacing");
        let target_at = start + PERIOD_60 * 4;
        let advance = pacer
            .observe_frame_id(3)
            .expect("恢复后首拍必须立即产 token");
        assert_eq!(advance.skipped, 0);
        let choice = choose_timeline(
            Some(timeline(target_at, PERIOD_60)),
            None,
            PERIOD_60,
            target_at,
        );
        let tick = pacer.tick(choice, target_at).expect("新目标必须产拍");
        assert_eq!(tick.vsync_at, target_at);
        assert_eq!(tick.late_advance, 0);
        assert_eq!(pacer.take_frame_id_gaps(), 0);
    }

    #[test]
    fn period_changes_take_effect_on_the_next_tick() {
        let start = Instant::now();
        let mut pacer = Pacer::new(PERIOD_60);
        let transitions = [
            (1u64, PERIOD_120),
            (2, PERIOD_144),
            (3, PERIOD_60),
            (4, PERIOD_120),
        ];
        for (frame_id, period) in transitions {
            let target_at = start + Duration::from_millis(50) * (frame_id as u32);
            let advance = pacer.observe_frame_id(frame_id).expect("周期切换拍");
            assert_eq!(advance.skipped, 0);
            let choice =
                choose_timeline(Some(timeline(target_at, period)), None, period, target_at);
            let tick = pacer.tick(choice, target_at).expect("新目标必须产拍");
            assert_eq!(tick.period, period, "新周期必须立即生效");
            assert_eq!(
                tick.vsync_at + tick.period,
                target_at + period,
                "present_deadline 必须等于 targetTime + 新周期"
            );
            assert_eq!(pacer.last_period(), period);
            let plan = wait_plan(true, true, false, false, period);
            assert_eq!(plan.timeout(), Some(pacing_timeout(period)));
        }
        let synthetic = pacer
            .timeout_tick(start + Duration::from_millis(300))
            .expect("合成拍");
        assert_eq!(synthetic.period, PERIOD_120, "合成拍沿用最近的真实周期");
    }

    #[test]
    fn a_past_target_time_advances_to_the_minimum_lead() {
        let now = Instant::now();
        let mut pacer = Pacer::new(PERIOD_60);
        let target_at = now - PERIOD_60 * 5;
        pacer.observe_frame_id(9).expect("首拍");
        let choice = choose_timeline(Some(timeline(target_at, PERIOD_60)), None, PERIOD_60, now);
        let tick = pacer.tick(choice, now).expect("过去目标必须前移产拍");
        assert!(tick.late_advance > 0, "过去的目标时刻必须前移");
        assert!(
            tick.vsync_at + tick.period >= now + MIN_DEADLINE_LEAD,
            "present_deadline 必须前移到 now + 2ms 之后"
        );
        assert_eq!(
            tick.vsync_at,
            target_at + PERIOD_60 * u32::try_from(tick.late_advance).expect("k"),
            "前移必须按整数个周期"
        );
        assert_eq!(tick.late_advance, 5, "deficit = 4P + 2ms ⇒ 最小 k = 5");
        let future = choose_timeline(
            Some(timeline(now + PERIOD_60 * 3, PERIOD_60)),
            None,
            PERIOD_60,
            now,
        );
        assert_eq!(
            pacer.tick(future, now).expect("未来目标").late_advance,
            0,
            "未来目标时刻不得前移"
        );
    }

    #[test]
    fn per_target_timelines_win_and_mismatches_are_classified() {
        let now = Instant::now();
        let target = timeline(now + PERIOD_144, PERIOD_144);
        let global = timeline(now + PERIOD_60, PERIOD_60);
        let choice = choose_timeline(Some(target), Some(global), PERIOD_60, now);
        assert_eq!(
            choice.source,
            TimelineSource::Presentation,
            "有 per-target 必须优先"
        );
        assert_eq!(choice.timeline, target);
        assert!(
            choice.mismatch,
            "两个时间基准偏差超过 deadline 容差必须计 target_mismatch"
        );

        let same_period = timeline(target.target_at, PERIOD_144);
        let choice = choose_timeline(Some(target), Some(same_period), PERIOD_144, now);
        assert_eq!(choice.source, TimelineSource::Presentation);
        assert!(!choice.mismatch, "同一基准同一周期不得计不一致");

        let within_tolerance = timeline(
            target.target_at + Duration::from_millis(1),
            PERIOD_144 + Duration::from_millis(1),
        );
        let choice = choose_timeline(Some(target), Some(within_tolerance), PERIOD_144, now);
        assert!(!choice.mismatch, "容差内的周期偏差不得计不一致");

        let choice = choose_timeline(None, Some(global), PERIOD_60, now);
        assert_eq!(
            choice.source,
            TimelineSource::Global,
            "per-target 缺失回退全局"
        );
        assert!(!choice.mismatch);

        let choice = choose_timeline(None, None, PERIOD_120, now);
        assert_eq!(
            choice.source,
            TimelineSource::Fallback,
            "全部缺失回退最后周期"
        );
        assert_eq!(choice.timeline.target_at, now);
        assert_eq!(choice.timeline.period, PERIOD_120);

        let padded = timeline(now, Duration::from_secs(10));
        let choice = choose_timeline(Some(padded), None, PERIOD_60, now);
        assert_eq!(choice.timeline.period, MAX_PERIOD, "异常慢周期必须 clamp");
    }

    #[test]
    fn per_target_identity_matches_by_luid_and_source_id() {
        let wanted = TargetKey {
            adapter_low: 0x1234,
            adapter_high: 0x0000_0001,
            source_id: 2,
            target_id: 7,
        };
        let targets = [
            TargetKey {
                adapter_low: 0x9999,
                adapter_high: 1,
                source_id: 2,
                target_id: 7,
            },
            TargetKey {
                adapter_low: 0x1234,
                adapter_high: 1,
                source_id: 3,
                target_id: 9,
            },
            TargetKey {
                adapter_low: 0x1234,
                adapter_high: 1,
                source_id: 2,
                target_id: 8,
            },
            TargetKey {
                adapter_low: 0x1234,
                adapter_high: 1,
                source_id: 2,
                target_id: 7,
            },
        ];
        assert_eq!(match_target(&targets, wanted), TargetMatch::Exact(3));
        let source_only = TargetKey {
            target_id: 99,
            ..wanted
        };
        assert_eq!(
            match_target(&targets, source_only),
            TargetMatch::SourceOnly(2),
            "target id 不同但 LUID+source id 命中时按 source 回退"
        );
        let other_source = TargetKey {
            source_id: 9,
            ..wanted
        };
        assert_eq!(match_target(&targets, other_source), TargetMatch::Unmatched);
        let other_adapter = TargetKey {
            adapter_high: 2,
            ..wanted
        };
        assert_eq!(
            match_target(&targets, other_adapter),
            TargetMatch::Unmatched
        );
        assert_eq!(match_target(&[], wanted), TargetMatch::Unmatched);
    }

    #[test]
    fn wait_results_are_classified() {
        let plan = pacing();
        let handles = plan.handles();
        assert_eq!(handles[0], WaitHandle::Work);
        assert_eq!(classify_wait(0, &plan), WaitWake::Work);
        assert_eq!(classify_wait(1, &plan), WaitWake::Completion);
        assert_eq!(classify_wait(2, &plan), WaitWake::PresentBudget);
        assert_eq!(classify_wait(3, &plan), WaitWake::Stop);
        assert_eq!(classify_wait(4, &plan), WaitWake::Clock);
        assert_eq!(classify_wait(WAIT_TIMEOUT, &plan), WaitWake::Timeout);
        assert_eq!(
            classify_wait(STATUS_GRAPHICS_PRESENT_OCCLUDED, &plan),
            WaitWake::Occluded
        );
        assert_eq!(
            classify_wait(0x8000_0001, &plan),
            WaitWake::Failed(0x8000_0001)
        );
        let parked = wait_plan(false, false, false, false, PERIOD_60);
        assert_eq!(classify_wait(0, &parked), WaitWake::Work);
        assert_eq!(classify_wait(2, &parked), WaitWake::Stop);
        assert_eq!(
            classify_wait(3, &parked),
            WaitWake::Failed(3),
            "非时钟等待不得把 WAIT_OBJECT_0+count 当时钟拍"
        );
        let occluded = occluded_wait_plan();
        assert_eq!(occluded.timeout(), Some(super::OCCLUDED_POLL));
        assert!(!occluded.clock());
        assert_eq!(classify_wait(WAIT_TIMEOUT, &occluded), WaitWake::Timeout);
    }

    #[test]
    fn pacing_waits_are_bounded_and_budget_handles_are_explicit() {
        assert_eq!(
            wait_timeout_millis(pacing_timeout(PERIOD_60)),
            34,
            "60Hz 必须有界覆盖 2 个周期"
        );
        assert_eq!(wait_timeout_millis(pacing_timeout(PERIOD_144)), 14);
        assert_eq!(wait_timeout_millis(pacing_timeout(Duration::ZERO)), 34);
        assert_eq!(
            wait_timeout_millis(pacing_timeout(Duration::from_millis(1))),
            5,
            "极短周期必须 clamp 到 24..480Hz 后再取超时"
        );
        assert_eq!(wait_timeout_millis(MAX_WAIT_TIMEOUT), 100);
        let plan = wait_plan(true, true, true, false, PERIOD_60);
        assert!(plan.clock());
        assert_eq!(
            plan.handles(),
            &[
                WaitHandle::Work,
                WaitHandle::Completion,
                WaitHandle::PresentBudget,
                WaitHandle::Stop
            ],
            "有待呈现帧时预算才进入等待集合（无帧时消费预算会饿死下一次 present）"
        );
        let clock_only = wait_plan(true, true, false, false, PERIOD_60);
        assert!(clock_only.clock());
        assert_eq!(
            clock_only.handles(),
            &[WaitHandle::Work, WaitHandle::Completion, WaitHandle::Stop],
            "没有待呈现帧时不得等待/消费 present 预算"
        );
        let pending = wait_plan(false, true, true, false, PERIOD_60);
        assert_eq!(
            pending.timeout(),
            Some(super::pacing_timeout(PERIOD_60)),
            "待呈现帧等待预算时必须有界（≤100ms）以便设备丢失检测"
        );
        assert!(!pending.clock());
        assert!(
            pending.handles().contains(&WaitHandle::PresentBudget),
            "待呈现帧必须能被预算唤醒"
        );
        let no_budget = wait_plan(true, false, false, true, PERIOD_60);
        assert_eq!(
            no_budget.handles(),
            &[WaitHandle::Work, WaitHandle::Completion, WaitHandle::Stop]
        );
    }

    #[test]
    fn a_target_is_served_by_at_most_one_token() {
        let start = Instant::now();
        let mut pacer = Pacer::new(PERIOD_60);
        let target = start + PERIOD_60;
        let choice = choose_timeline(Some(timeline(target, PERIOD_60)), None, PERIOD_60, start);
        assert!(pacer.tick(choice, start).is_some(), "首个目标必须产 token");
        assert!(
            pacer
                .tick(choice, start + Duration::from_millis(1))
                .is_none(),
            "同一目标不得重复产 token（handle 唤醒与时钟拍竞争）"
        );
        assert!(
            pacer
                .timeout_tick(start + Duration::from_millis(1))
                .is_none(),
            "已排到未来目标时超时不得重复合成 token"
        );
        let next = choose_timeline(
            Some(timeline(target + PERIOD_60, PERIOD_60)),
            None,
            PERIOD_60,
            start,
        );
        assert!(
            pacer.tick(next, start + PERIOD_60).is_some(),
            "下一目标必须继续产 token"
        );
    }

    #[test]
    fn a_four_handle_clock_plan_classifies_the_clock_tick() {
        let plan = wait_plan(true, true, true, false, PERIOD_60);
        assert_eq!(plan.handles().len(), 4);
        assert_eq!(
            classify_wait(super::WAIT_OBJECT_0 + 4, &plan),
            WaitWake::Clock,
            "4 句柄计划下 WAIT_OBJECT_0+4 必须是时钟拍"
        );
        assert_eq!(
            classify_wait(super::WAIT_OBJECT_0 + 3, &plan),
            WaitWake::Stop
        );
    }

    #[test]
    fn a_lost_budget_signal_cannot_starve_the_next_present() {
        let mut budget = super::PresentBudget::default();
        assert_eq!(
            budget.observe(true),
            super::PresentBudgetDecision::Ready,
            "预算就绪必须直接放行"
        );
        assert_eq!(
            budget.observe(false),
            super::PresentBudgetDecision::Deferred,
            "首次未就绪先 defer（不得丢帧）"
        );
        assert_eq!(
            budget.observe(false),
            super::PresentBudgetDecision::Deferred
        );
        assert_eq!(
            budget.observe(false),
            super::PresentBudgetDecision::Forced,
            "连续 defer 后必须强制一次 Present，避免预算信号丢失后永久饿死"
        );
        assert_eq!(
            budget.observe(true),
            super::PresentBudgetDecision::Ready,
            "恢复后信用清零"
        );
    }

    #[test]
    fn a_stalled_target_falls_back_to_a_synthetic_tick() {
        let start = Instant::now();
        let mut pacer = Pacer::new(PERIOD_60);
        let target = start + PERIOD_60;
        let choice = choose_timeline(Some(timeline(target, PERIOD_60)), None, PERIOD_60, start);
        assert!(pacer.tick(choice, start).is_some());
        assert!(
            pacer
                .tick(choice, start + Duration::from_millis(1))
                .is_none(),
            "目标未前进时 tick 不得重复产 token"
        );
        let stalled_at = start + PERIOD_60 * 3;
        assert!(
            pacer.timeout_tick(stalled_at).is_some(),
            "目标长期不前进时必须能合成一拍兜底"
        );
    }

    #[test]
    fn parking_does_not_count_idle_frame_ids_as_merged_ticks() {
        let mut pacer = Pacer::new(PERIOD_60);
        pacer.observe_frame_id(10).expect("首拍");
        pacer.park();
        let advance = pacer.observe_frame_id(500).expect("恢复首拍");
        assert_eq!(advance.skipped, 0, "Parked 期间的帧号不得计入跳帧");
        assert_eq!(pacer.take_frame_id_gaps(), 0);
    }

    #[test]
    fn period_helpers_normalize_and_clamp() {
        assert_eq!(normalize_period(PERIOD_60), Some(PERIOD_60));
        assert_eq!(normalize_period(Duration::ZERO), None);
        assert_eq!(normalize_period(Duration::from_nanos(1)), Some(MIN_PERIOD));
        assert_eq!(normalize_period(Duration::from_secs(1)), Some(MAX_PERIOD));
        assert_eq!(period_from_hz(60.0), Some(PERIOD_60));
        assert_eq!(period_from_hz(0.0), None);
        assert_eq!(period_from_hz(f32::NAN), None);
        assert_eq!(period_from_hz(f32::INFINITY), None);
        assert_eq!(period_from_hz(1.0), Some(MAX_PERIOD));
        assert_eq!(period_from_hz(1e9), Some(MIN_PERIOD));
        assert_eq!(period_from_hz(144.0), Some(PERIOD_144));
        assert_eq!(DEFAULT_PERIOD, PERIOD_60);
    }
}
