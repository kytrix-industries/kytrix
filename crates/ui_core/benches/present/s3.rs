use std::{
    cell::RefCell,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use smol_str::SmolStr;
use ui_core::{
    app::{App, AppHandle, Application},
    error::EngineError,
    event::{InputEvent, Modifiers, PointerButton},
    interaction::{VirtualList, VirtualListConfig},
    math::{LogicalPoint, LogicalSize, px},
    node::{builder::NodeBuilder, id::NodeId, tree::NodeTree},
    paint::{
        color::Color,
        style::{Clip, PaintSpec, StylePatch},
        style_builder::StyleBuilder,
    },
    text::{TextStylePatch, TextWrap},
    window::{
        FramePresentation, PresentFlip, WindowId, WindowOptions, resources::WindowResourceState,
    },
};
use windows::Win32::Graphics::Dwm::DwmFlush;

const VIEWPORT: LogicalSize = LogicalSize::new(px(800.0), px(600.0));
const SELECTOR_ITEMS: usize = 10_000;
const ROW_EXTENT: f32 = 30.0;
const ROW_INSET_Y: f32 = 15.0;
const DEFAULT_WARMUP: usize = 32;
const DEFAULT_SAMPLES: usize = 1_000;
const PHASE_STEPS: usize = 16;
const FALLBACK_PERIOD_NS: u128 = 16_666_667;
const WAKE_INTERVAL: Duration = Duration::from_millis(1);
const PRESENT_POLL: Duration = Duration::from_millis(1);
const SAMPLE_TIMEOUT: Duration = Duration::from_millis(1_500);
const WARMUP_RECOVERY_LIMIT: u32 = 8;
const RECORDED_RECOVERY_LIMIT: u32 = 64;
const READY_WAIT_LIMIT: Duration = Duration::from_secs(5);
const DWM_FLUSH_DIAGNOSTIC_FRAMES: u64 = 8;
const HZ_60_BUCKET: (f32, f32) = (55.0, 65.0);
const HZ_120_BUCKET: (f32, f32) = (110.0, 130.0);
const SUPPORTED_REFRESH_RATES: [f32; 2] = [60.0, 120.0];
const STORM_EVENTS: u64 = 8_192;
const STORM_BATCH: u64 = 32;
const STORM_DURATION: Duration = Duration::from_millis(2_000);
const RESIDUAL_LIMIT_NS: u64 = 100_000;
const EXIT_OK: i32 = 0;
const EXIT_FAILED: i32 = 3;

fn color(rgba: [u8; 4]) -> Color {
    Color::from_rgba8(rgba)
}

fn row_center(index: usize) -> LogicalPoint {
    LogicalPoint::new(px(400.0), px(index as f32 * ROW_EXTENT + ROW_INSET_Y))
}

fn refresh_bucket(hz: f32) -> Option<&'static str> {
    if (HZ_60_BUCKET.0..=HZ_60_BUCKET.1).contains(&hz) {
        Some("60hz")
    } else if (HZ_120_BUCKET.0..=HZ_120_BUCKET.1).contains(&hz) {
        Some("120hz")
    } else {
        None
    }
}

fn text_style(size: f32) -> TextStylePatch {
    TextStylePatch::new(px(size)).with_wrap(TextWrap::NoWrap)
}

fn nanos(duration: Duration) -> u64 {
    u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX)
}

fn percentile(sorted: &[u64], fraction: f64) -> u64 {
    let Some(last) = sorted.len().checked_sub(1) else {
        return 0;
    };
    let rank = (fraction * sorted.len() as f64).ceil() as usize;
    sorted[rank.clamp(1, last + 1) - 1]
}

fn sorted(values: impl Iterator<Item = u64>) -> Vec<u64> {
    let mut values: Vec<u64> = values.collect();
    values.sort_unstable();
    values
}

fn sorted_signed(values: impl Iterator<Item = i64>) -> Vec<i64> {
    let mut values: Vec<i64> = values.collect();
    values.sort_unstable();
    values
}

fn percentile_signed(sorted_values: &[i64], fraction: f64) -> i64 {
    let Some(last) = sorted_values.len().checked_sub(1) else {
        return 0;
    };
    let rank = (fraction * sorted_values.len() as f64).ceil() as usize;
    sorted_values[rank.clamp(1, last + 1) - 1]
}

fn residual_p95(run: &Run) -> Option<u64> {
    let values = sorted(
        run.samples
            .iter()
            .map(|sample| sample.residual_ns.unsigned_abs()),
    );
    values.last().map(|_| percentile(&values, 0.95))
}

fn signed_residual(flip_ns: u64, phase_ns: u64, period_ns: u128) -> i64 {
    let period = period_ns.max(1);
    let offset = (u128::from(flip_ns) + u128::from(phase_ns)) % period;
    let half = period / 2;
    let value = if offset > half {
        offset - period
    } else {
        offset
    };
    i64::try_from(value).unwrap_or(0)
}

fn format_signed(ns: i64) -> String {
    if ns < 0 {
        format!("-{}", format_duration(ns.unsigned_abs()))
    } else {
        format!("+{}", format_duration(u64::try_from(ns).unwrap_or(0)))
    }
}

fn process_cpu_time() -> Option<Duration> {
    use windows::Win32::{
        Foundation::FILETIME,
        System::Threading::{GetCurrentProcess, GetProcessTimes},
    };
    let mut creation = FILETIME::default();
    let mut exit = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    unsafe {
        GetProcessTimes(
            GetCurrentProcess(),
            &mut creation,
            &mut exit,
            &mut kernel,
            &mut user,
        )
    }
    .ok()?;
    Some(Duration::from_nanos(
        filetime_nanos(kernel).saturating_add(filetime_nanos(user)),
    ))
}

fn filetime_nanos(time: windows::Win32::Foundation::FILETIME) -> u64 {
    ((u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime)).saturating_mul(100)
}

fn format_duration(ns: u64) -> String {
    let value = ns as f64;
    if value >= 1e9 {
        format!("{:.2}s", value / 1e9)
    } else if value >= 1e6 {
        format!("{:.2}ms", value / 1e6)
    } else if value >= 1e3 {
        format!("{:.2}us", value / 1e3)
    } else {
        format!("{ns}ns")
    }
}

fn sleep_until(deadline: Instant) {
    loop {
        let now = Instant::now();
        if now >= deadline {
            return;
        }
        let remaining = deadline.saturating_duration_since(now);
        if remaining > Duration::from_micros(200) {
            std::thread::sleep(remaining - Duration::from_micros(200));
        } else {
            std::hint::spin_loop();
        }
    }
}

fn mount_selector(app: &mut App, window: WindowId) -> VirtualList {
    let root: NodeId = app.window(window).expect("window").tree().root();
    let mut style = StyleBuilder::new()
        .size(VIEWPORT.width, VIEWPORT.height)
        .relative()
        .build();
    style.clip = Clip::Bounds;
    let container = {
        let tree: &mut NodeTree = app.window_mut(window).expect("window").tree_mut();
        NodeBuilder::boxed()
            .style(style)
            .build(tree, root)
            .expect("selector container")
    };
    let list = app
        .make_virtual_list(
            window,
            container,
            VirtualListConfig {
                extent: px(ROW_EXTENT),
                extents: None,
                overscan: 2,
                content_width: None,
            },
        )
        .expect("selector virtual list");
    app.set_virtual_items(&list, SELECTOR_ITEMS, |index| {
        NodeBuilder::text(
            smol_str::format_smolstr!("instrument {index}"),
            text_style(12.0),
        )
        .paint(PaintSpec {
            background: color([0x18, 0x1C, 0x22, 0xFF]),
            ..PaintSpec::default()
        })
        .bind_style(|cx| StylePatch {
            background: cx
                .pressed()
                .within
                .then_some(color([0x46, 0x52, 0x68, 0xFF]))
                .or(cx.hover().within.then_some(color([0x26, 0x2C, 0x36, 0xFF]))),
            ..StylePatch::default()
        })
    })
    .expect("selector items");
    list
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EventKind {
    Move,
    Click,
}

impl EventKind {
    const fn label(self) -> &'static str {
        match self {
            Self::Move => "pointer_move",
            Self::Click => "pointer_click",
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct Sample {
    flip_ns: u64,
    lower_ns: u64,
    submit_ns: u64,
    action_ns: u64,
    publish_ns: u64,
    gpu_ns: u64,
    flip_lag_ns: u64,
    phase_ns: u64,
    residual_ns: i64,
    wall_ns: u64,
}

struct Run {
    kind: EventKind,
    target: usize,
    warmup: usize,
    injected: usize,
    discarded: u32,
    toggle: u32,
    samples: Vec<Sample>,
}

impl Run {
    fn new(kind: EventKind, target: usize, warmup: usize) -> Self {
        Self {
            kind,
            target,
            warmup,
            injected: 0,
            discarded: 0,
            toggle: 0,
            samples: Vec::with_capacity(target),
        }
    }

    fn next_event(&mut self) -> InputEvent {
        self.toggle = self.toggle.wrapping_add(1);
        match self.kind {
            EventKind::Move => {
                let row = if self.toggle % 2 == 1 { 0 } else { 1 };
                InputEvent::pointer_move(row_center(row), Modifiers::empty())
            }
            EventKind::Click if self.toggle % 2 == 1 => {
                InputEvent::pointer_down(row_center(0), PointerButton::Primary, Modifiers::empty())
            }
            EventKind::Click => {
                InputEvent::pointer_up(row_center(0), PointerButton::Primary, Modifiers::empty())
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Pending {
    injected_at: Instant,
    expect_index: u32,
    recorded: bool,
    deferrals_before: u64,
    phase_ns: u64,
    dwm_ns: Option<u64>,
    presentation_seen: bool,
}

#[derive(Clone, Copy, Debug)]
struct StormReport {
    injected: u64,
    frames: u64,
    elapsed: Duration,
    deferrals: u64,
    cpu: Duration,
}

struct Storm {
    injected: u64,
    frames_before: Option<u32>,
    deferrals_before: u64,
    started: Instant,
    cpu_started: Option<Duration>,
}

struct Driver {
    window: WindowId,
    requested_hz: Option<f32>,
    refresh_hz: Option<f32>,
    period_ns: u128,
    phase_step: usize,
    runs: Vec<Run>,
    run_index: usize,
    pending: Option<Pending>,
    anchor: Option<Instant>,
    last_injection: Option<Instant>,
    last_observe: Option<Instant>,
    finished: bool,
    refresh_skip: Option<String>,
    skip_reason: Option<String>,
    failure: Option<String>,
    resolved_flips: u64,
    lower_missing: u64,
    discarded: u32,
    warmup_lost: u32,
    recorded_lost: u32,
    warmup_restarts: u32,
    ready_wait: Option<Instant>,
    resume_after: Option<(u32, Instant)>,
    flip_before_completion: u64,
    presented_after_flip: u64,
    present_index_jumps: u64,
    deferrals: u64,
    storm: Option<Storm>,
    storm_report: Option<StormReport>,
    present_count_gaps: u64,
    last_present_count: Option<u32>,
    flushes: u64,
    flush_diagnostics: Vec<u64>,
}

impl Driver {
    fn new(window: WindowId, warmup: usize, samples: usize, requested_hz: Option<f32>) -> Self {
        Self {
            window,
            requested_hz,
            refresh_hz: None,
            period_ns: FALLBACK_PERIOD_NS,
            phase_step: 0,
            runs: vec![
                Run::new(EventKind::Move, samples, warmup),
                Run::new(EventKind::Click, samples, warmup),
            ],
            run_index: 0,
            pending: None,
            anchor: None,
            last_injection: None,
            last_observe: None,
            finished: false,
            refresh_skip: None,
            skip_reason: None,
            failure: None,
            resolved_flips: 0,
            lower_missing: 0,
            discarded: 0,
            warmup_lost: 0,
            recorded_lost: 0,
            warmup_restarts: 0,
            ready_wait: None,
            resume_after: None,
            flip_before_completion: 0,
            presented_after_flip: 0,
            present_index_jumps: 0,
            deferrals: 0,
            storm: None,
            storm_report: None,
            present_count_gaps: 0,
            last_present_count: None,
            flushes: 0,
            flush_diagnostics: Vec::new(),
        }
    }

    fn sync_display(&mut self, app: &App) {
        if self.refresh_hz.is_some() {
            return;
        }
        let hz = app.frame_refresh_hz(self.window);
        if let Some(requested) = self.requested_hz {
            let requested_bucket = refresh_bucket(requested).unwrap_or("?");
            let matches =
                hz.is_some_and(|measured| refresh_bucket(measured) == Some(requested_bucket));
            if !matches {
                let actual = hz.map_or_else(
                    || "不可用".to_owned(),
                    |measured| {
                        format!(
                            "{measured:.2} Hz（{}）",
                            refresh_bucket(measured).unwrap_or("other")
                        )
                    },
                );
                self.refresh_skip = Some(format!(
                    "请求 {requested:.0} Hz，但当前显示器实测 {actual}；本机没有可用的 {requested_bucket} 面板或无法设置该刷新率，不伪造 {requested_bucket} 行"
                ));
                return;
            }
        }
        self.refresh_hz = hz;
        if let Some(hz) = hz
            && hz.is_finite()
            && hz > 0.0
        {
            self.period_ns = (1_000_000_000.0 / f64::from(hz)).round() as u128;
        }
    }

    fn hz_bucket(&self) -> Option<&'static str> {
        refresh_bucket(self.refresh_hz?)
    }

    fn restart_warmup(&mut self) {
        if let Some(run) = self.runs.get_mut(self.run_index) {
            run.injected = 0;
        }
        self.warmup_restarts = self.warmup_restarts.saturating_add(1);
    }

    fn step(&mut self, app: &mut App) {
        if self.finished {
            return;
        }
        self.sync_display(app);
        if self.refresh_skip.is_some() {
            self.finish(app);
            return;
        }
        if let Some(pending) = self.pending {
            let exact = app.window(self.window).and_then(|window| {
                window
                    .recent_frame_presentations()
                    .find(|presentation| presentation.index.get() == pending.expect_index)
            });
            if let Some(presentation) = exact {
                self.observe(app, pending, presentation);
            } else if let Some(later) = app.window(self.window).and_then(|window| {
                window
                    .recent_frame_presentations()
                    .find(|presentation| presentation.index.get() > pending.expect_index)
            }) {
                let later_index = later.index.get();
                self.present_index_jumps = self.present_index_jumps.saturating_add(1);
                self.pending = None;
                self.resume_after = Some((pending.expect_index, Instant::now()));
                if pending.recorded {
                    self.recorded_lost = self.recorded_lost.saturating_add(1);
                    if self.recorded_lost > RECORDED_RECOVERY_LIMIT {
                        self.failure = Some(format!(
                            "注入帧 FrameIndex={} 没有 present 回执，窗口 presentation 已跳到 FrameIndex={later_index}（该帧被合成器丢弃或与后续帧合并）⇒ 连续 {} 帧没有可信的注入帧 flip 证据",
                            pending.expect_index, self.recorded_lost
                        ));
                        self.finish(app);
                        return;
                    }
                } else {
                    self.warmup_lost = self.warmup_lost.saturating_add(1);
                    if self.warmup_lost > WARMUP_RECOVERY_LIMIT {
                        self.skip_reason = Some(format!(
                            "预热阶段 {} 次注入帧都没有 present 回执（最后一次 FrameIndex={} 已跳到 {later_index}）⇒ 窗口 present 管线未稳定，S3 不测（不得伪造）",
                            self.warmup_lost, pending.expect_index
                        ));
                        self.finish(app);
                        return;
                    }
                    self.restart_warmup();
                }
                app.request_frame_hook();
                return;
            }
        }
        if self.finished {
            return;
        }
        if self.storm.is_some() {
            self.storm_step(app);
            return;
        }
        if self.pending.is_some() {
            let overdue = self
                .pending
                .as_ref()
                .is_some_and(|pending| pending.injected_at.elapsed() > SAMPLE_TIMEOUT);
            if overdue {
                let Some(pending) = self.pending.take() else {
                    return;
                };
                let expect = pending.expect_index;
                let seen = pending.presentation_seen;
                self.resume_after = Some((expect, Instant::now()));
                if !pending.recorded {
                    self.warmup_lost = self.warmup_lost.saturating_add(1);
                    if self.warmup_lost > WARMUP_RECOVERY_LIMIT {
                        self.skip_reason = Some(format!(
                            "预热阶段 {} 个注入帧在 {SAMPLE_TIMEOUT:?} 内没有拿到 flip 完成证据（最后一次 FrameIndex={expect}，present 回执{}）⇒ 没有可信的 flip 上屏时间戳，S3 不测（不得伪造）",
                            self.warmup_lost,
                            if seen {
                                "已到但 flip 未确认"
                            } else {
                                "未到"
                            }
                        ));
                        self.finish(app);
                        return;
                    }
                    self.restart_warmup();
                } else {
                    self.recorded_lost = self.recorded_lost.saturating_add(1);
                    if self.recorded_lost > RECORDED_RECOVERY_LIMIT {
                        self.failure = Some(format!(
                            "注入帧 FrameIndex={expect} 的 present 回执{}，但 {SAMPLE_TIMEOUT:?} 内没有 flip 完成证据（PresentCount/SyncQPCTime 未确认上屏：DWM 合成停顿 / 该帧被丢弃）⇒ 连续 {} 帧丢失",
                            if seen { "已到" } else { "未到" },
                            self.recorded_lost
                        ));
                        self.finish(app);
                        return;
                    }
                }
                app.request_frame_hook();
                return;
            }
            std::thread::sleep(PRESENT_POLL);
            app.request_frame_hook();
            return;
        }
        if let Some((index, since)) = self.resume_after {
            let committed = app
                .frame_index(self.window)
                .is_some_and(|current| current.get() >= index);
            if committed {
                self.resume_after = None;
            } else if since.elapsed() > SAMPLE_TIMEOUT * 2 {
                self.skip_reason = Some(format!(
                    "丢失的注入帧 FrameIndex={index} 之后 {SAMPLE_TIMEOUT:?} x2 内没有新的提交帧（窗口 present 管线停滞）⇒ 没有可信的 present 几何，S3 不测（不得伪造）"
                ));
                self.finish(app);
                return;
            } else {
                app.request_frame_hook();
                return;
            }
        }
        let resources = app
            .window(self.window)
            .map(|window| window.window_resources());
        if let Some(resources) = resources {
            match resources.state {
                WindowResourceState::Ready => {}
                WindowResourceState::Failed => {
                    self.skip_reason = Some(
                        "窗口渲染资源创建失败（present 管线不可用），S3 不测（不得伪造）"
                            .to_owned(),
                    );
                    self.finish(app);
                    return;
                }
                WindowResourceState::Absent | WindowResourceState::Pending => {
                    let started = *self.ready_wait.get_or_insert_with(Instant::now);
                    if started.elapsed() > READY_WAIT_LIMIT {
                        self.skip_reason = Some(format!(
                            "窗口渲染资源在 {READY_WAIT_LIMIT:?} 内没有就绪（state={:?}；present 管线不可用），S3 不测（不得伪造）",
                            resources.state
                        ));
                        self.finish(app);
                        return;
                    }
                    app.request_frame_hook();
                    return;
                }
            }
        }
        if let Some(run) = self.runs.get(self.run_index)
            && run.samples.len() >= run.target
        {
            self.run_index = self.run_index.saturating_add(1);
        }
        let Some(run) = self.runs.get(self.run_index) else {
            self.start_storm(app);
            return;
        };
        let warmup = run.injected < run.warmup;
        let event = {
            let run = &mut self.runs[self.run_index];
            run.injected = run.injected.saturating_add(1);
            run.next_event()
        };
        let phase_step = self.phase_step % PHASE_STEPS;
        self.phase_step = self.phase_step.wrapping_add(1);
        self.inject(app, event, !warmup, phase_step);
    }

    fn start_storm(&mut self, app: &mut App) {
        self.storm = Some(Storm {
            injected: 0,
            frames_before: app.frame_index(self.window).map(|index| index.get()),
            deferrals_before: app.frame_budget_deferrals(self.window),
            started: Instant::now(),
            cpu_started: process_cpu_time(),
        });
        app.request_frame_hook();
    }

    fn storm_step(&mut self, app: &mut App) {
        let Some(storm) = self.storm.as_mut() else {
            return;
        };
        for _ in 0..STORM_BATCH {
            if storm.injected >= STORM_EVENTS {
                break;
            }
            let row = (storm.injected as usize) % 2;
            let _ = app.inject_input(
                self.window,
                InputEvent::pointer_move(row_center(row), Modifiers::empty()),
            );
            storm.injected = storm.injected.saturating_add(1);
        }
        if storm.injected < STORM_EVENTS && storm.started.elapsed() < STORM_DURATION {
            app.request_frame_hook();
            return;
        }
        let Some(storm) = self.storm.take() else {
            return;
        };
        let frames = app
            .frame_index(self.window)
            .map(|index| index.get())
            .zip(storm.frames_before)
            .map_or(0, |(now, before)| u64::from(now.saturating_sub(before)));
        let deferrals = app
            .frame_budget_deferrals(self.window)
            .saturating_sub(storm.deferrals_before);
        let cpu = process_cpu_time()
            .zip(storm.cpu_started)
            .map_or(Duration::ZERO, |(after, before)| {
                after.saturating_sub(before)
            });
        self.storm_report = Some(StormReport {
            injected: storm.injected,
            frames,
            elapsed: storm.started.elapsed(),
            deferrals,
            cpu,
        });
        self.finish(app);
    }

    fn inject(&mut self, app: &mut App, event: InputEvent, record: bool, phase_step: usize) {
        let now = Instant::now();
        let anchor = self.anchor.unwrap_or(now);
        let offset = self.period_ns * phase_step as u128 / PHASE_STEPS as u128;
        let period = Duration::from_nanos(u64::try_from(self.period_ns).unwrap_or(u64::MAX));
        let mut deadline = anchor
            + period
            + period
            + Duration::from_nanos(u64::try_from(offset).unwrap_or(u64::MAX));
        if deadline <= now {
            deadline = now;
        }
        if let Some(last) = self.last_injection {
            let floor = last + period + period;
            deadline = deadline.max(floor);
        }
        sleep_until(deadline);
        let deferrals_before = app.frame_budget_deferrals(self.window);
        let expect_index = app
            .frame_index(self.window)
            .map_or(1, |index| index.get().saturating_add(1));
        let injected_at = Instant::now();
        app.inject_input(self.window, event);
        self.last_injection = Some(injected_at);
        self.pending = Some(Pending {
            injected_at,
            expect_index,
            recorded: record,
            deferrals_before,
            phase_ns: u64::try_from(
                injected_at.saturating_duration_since(anchor).as_nanos() % self.period_ns,
            )
            .unwrap_or(0),
            dwm_ns: None,
            presentation_seen: false,
        });
        app.request_frame_hook();
    }

    fn observe(&mut self, app: &mut App, mut pending: Pending, presentation: FramePresentation) {
        pending.presentation_seen = true;
        if pending.dwm_ns.is_none()
            && !pending.recorded
            && self.flushes < DWM_FLUSH_DIAGNOSTIC_FRAMES
        {
            self.flushes = self.flushes.saturating_add(1);
            let _ = unsafe { DwmFlush() };
            let shown_at = Instant::now();
            let dwm_ns = nanos(shown_at.saturating_duration_since(pending.injected_at));
            self.flush_diagnostics.push(dwm_ns);
            pending.dwm_ns = Some(dwm_ns);
        }
        let Some(flip) = presentation.flip else {
            self.pending = Some(pending);
            std::thread::sleep(PRESENT_POLL);
            app.request_frame_hook();
            return;
        };
        self.pending = None;
        self.resolved_flips = self.resolved_flips.saturating_add(1);
        self.finalize(app, pending, presentation, flip);
    }

    fn finalize(
        &mut self,
        app: &mut App,
        pending: Pending,
        presentation: FramePresentation,
        flip: PresentFlip,
    ) {
        let deferrals = app.frame_budget_deferrals(self.window);
        self.deferrals = self
            .deferrals
            .saturating_add(deferrals.saturating_sub(pending.deferrals_before));
        if let Some(previous) = self.last_present_count
            && flip.present_count != previous.wrapping_add(1)
        {
            self.present_count_gaps = self.present_count_gaps.saturating_add(1);
        }
        self.last_present_count = Some(flip.present_count);
        let profile = app
            .window(self.window)
            .and_then(|window| window.frame_profile_at(presentation.index));
        let input_frame = profile.is_some_and(|profile| profile.input_events > 0);
        let submit_ns = profile.map_or(0, |profile| profile.input_submit_ns);
        let action_ns = profile.map_or(0, |profile| profile.input_action_ns);
        if !pending.recorded {
            self.anchor = Some(flip.at);
            return;
        }
        if flip.at < presentation.completed_at {
            self.flip_before_completion = self.flip_before_completion.saturating_add(1);
            self.anchor = Some(flip.at);
            return;
        }
        if presentation
            .presented_at
            .is_some_and(|presented| presented > flip.at)
        {
            self.presented_after_flip = self.presented_after_flip.saturating_add(1);
            self.anchor = Some(flip.at);
            return;
        }
        let flip_ns = nanos(flip.at.saturating_duration_since(pending.injected_at));
        let lower_ns = presentation.presented_at.map_or(0, |at| {
            nanos(at.saturating_duration_since(pending.injected_at))
        });
        if presentation.presented_at.is_none() {
            self.lower_missing = self.lower_missing.saturating_add(1);
        }
        let residual_ns = signed_residual(flip_ns, pending.phase_ns, self.period_ns);
        let run_index = self.run_index;
        let mut finish_after = false;
        if let Some(run) = self.runs.get_mut(run_index) {
            if !input_frame {
                run.discarded = run.discarded.saturating_add(1);
                self.discarded = self.discarded.saturating_add(1);
                self.anchor = Some(flip.at);
                return;
            }
            if run.samples.len() < run.target {
                run.samples.push(Sample {
                    flip_ns,
                    lower_ns,
                    submit_ns,
                    action_ns,
                    publish_ns: nanos(
                        presentation
                            .published_at
                            .saturating_duration_since(pending.injected_at),
                    ),
                    gpu_ns: nanos(
                        presentation
                            .completed_at
                            .saturating_duration_since(presentation.published_at),
                    ),
                    flip_lag_ns: nanos(
                        flip.at.saturating_duration_since(presentation.completed_at),
                    ),
                    phase_ns: pending.phase_ns,
                    residual_ns,
                    wall_ns: self.last_observe.map_or(0, |at: Instant| {
                        nanos(pending.injected_at.saturating_duration_since(at))
                    }),
                });
            }
            finish_after = run.samples.len() >= run.target;
            self.anchor = Some(flip.at);
            self.last_observe = Some(Instant::now());
        }
        if finish_after {
            self.run_index = self.run_index.saturating_add(1);
            if self.run_index >= self.runs.len() {
                self.start_storm(app);
            }
        }
    }

    fn finish(&mut self, app: &mut App) {
        if self.finished {
            return;
        }
        self.finished = true;
        app.close_window(self.window);
    }

    fn print_header(&self) {
        println!(
            "# 口径: S3 = 注入时间戳 → flip 上屏时刻；真实窗口 + DComp flip swapchain（waitable + SetMaximumFrameLatency(1)）。上屏时刻 = Present1 之后 GetLastPresentCount 给出该帧 present id，再由 DXGI_FRAME_STATISTICS 的 (PresentCount, PresentRefreshCount)/(SyncRefreshCount, SyncQPCTime) 把该 present id 映射到物理 vsync 的 QPC 时间（经 QueryPerformanceCounter 锚点换算成 Instant）；DwmFlush 只作为上界诊断在 warmup 帧采样（逐帧 flush 自己会改变 DWM 合成相位、污染被测路径），DXGI presented_at 只保留下界诊断"
        );
        println!(
            "# flip 证据门禁: flip.at >= FramePresentation.completed_at 且 presented_at <= flip.at，否则该样本丢弃并计数（不得把 GPU 完成前/下界之后的时刻当成上屏证据）"
        );
        println!(
            "# 相位: 以最近一帧的真实 flip 时刻为锚点，{PHASE_STEPS} 等分 vsync 周期扫描注入相位；两次注入间隔 >= 2 个 vsync 周期，使每次注入都面对已排空 1-deep 的 present 管线（frame latency 1 + waitable），避免自身饱和把样本折叠成 2 个 vsync"
        );
        println!(
            "# 残差: residual = flip 距「注入相位对应的 vsync 栅格」的偏差（(injection→flip) + phase ≡ 0 mod period，允许 k 个 vsync）；门禁 p95 |residual| <= {}",
            format_duration(RESIDUAL_LIMIT_NS),
        );
        println!(
            "# 刷新率: requested={} measured_hz={} period={}；120Hz 场景必须实测落在 110..=130 Hz，否则打印 SKIP 120HZ 且不产出 120hz 行；xtask 以实测 period 判 60Hz p95<=period / p99<=2xperiod、120Hz p95<=8.3ms",
            self.requested_hz.map_or_else(
                || "未请求（按显示器实测分桶）".to_owned(),
                |hz| format!("{hz:.0}")
            ),
            self.refresh_hz.map_or_else(
                || "unavailable(按 60 Hz 相位扫描)".to_owned(),
                |hz| format!("{hz:.2}")
            ),
            format_duration(u64::try_from(self.period_ns).unwrap_or(u64::MAX)),
        );
    }

    fn report(&self, run_error: Option<&EngineError>) -> i32 {
        if let Some(reason) = self.refresh_skip.as_ref() {
            let label = match self.requested_hz.and_then(refresh_bucket) {
                Some("120hz") => "SKIP 120HZ",
                Some("60hz") => "SKIP 60HZ",
                _ => "SKIP REFRESH",
            };
            println!("{label} {reason}");
            return EXIT_OK;
        }
        if let Some(error) = run_error {
            println!(
                "SKIP S3 真实窗口/swapchain 路径不可用：{error}（无桌面会话或 D3D12/DComp 初始化失败；S3 需要真实 present，不得用离屏/虚拟时钟替代）"
            );
            return EXIT_OK;
        }
        let total: usize = self.runs.iter().map(|run| run.samples.len()).sum();
        if total == 0 {
            if let Some(reason) = self.skip_reason.as_ref() {
                println!("SKIP S3 {reason}");
                return EXIT_OK;
            }
            let reason = self.failure.clone().unwrap_or_else(|| {
                if self.warmup_lost > 0 || self.recorded_lost > 0 {
                    format!(
                        "{} 个注入帧没有可信的 flip 完成证据（warmup_lost={} recorded_lost={}）；没有采到任何真实 present 样本",
                        self.warmup_lost.saturating_add(self.recorded_lost),
                        self.warmup_lost,
                        self.recorded_lost
                    )
                } else if self.discarded > 0 {
                    format!(
                        "所有 present 样本都没有 input_events（输入帧被 pacing 推迟或折叠，丢弃 {} 帧）；没有采到任何真实 present 样本",
                        self.discarded
                    )
                } else {
                    "没有采到任何真实 present 样本".to_owned()
                }
            });
            println!("SKIP S3 {reason}");
            println!(
                "# S3 样本诊断: total=0 resolved_flips={} discarded={} warmup_lost={} recorded_lost={} warmup_restarts={} present_index_jumps={} flip_before_completion={} presented_after_flip={} lower_missing={} present_count_gaps={} deferrals={}",
                self.resolved_flips,
                self.discarded,
                self.warmup_lost,
                self.recorded_lost,
                self.warmup_restarts,
                self.present_index_jumps,
                self.flip_before_completion,
                self.presented_after_flip,
                self.lower_missing,
                self.present_count_gaps,
                self.deferrals,
            );
            return EXIT_OK;
        }
        self.print_runs();
        let failure = self
            .failure
            .clone()
            .or_else(|| self.skip_reason.clone())
            .or_else(|| self.residual_gate())
            .or_else(|| self.storm_gate());
        match failure {
            Some(failure) => {
                println!("FAIL S3 {failure}");
                EXIT_FAILED
            }
            None => EXIT_OK,
        }
    }

    fn residual_gate(&self) -> Option<String> {
        let mut worst: Option<(EventKind, u64)> = None;
        for run in &self.runs {
            let Some(residual) = residual_p95(run) else {
                continue;
            };
            if residual > RESIDUAL_LIMIT_NS && worst.is_none_or(|(_, previous)| residual > previous)
            {
                worst = Some((run.kind, residual));
            }
        }
        worst.map(|(kind, residual)| {
            format!(
                "{} 的 flip 相位残差 p95 |residual|={} 超过 {}：flip 时刻没有落在注入相位对应的 vsync 栅格上（上屏证据不可信）",
                kind.label(),
                format_duration(residual),
                format_duration(RESIDUAL_LIMIT_NS),
            )
        })
    }

    fn storm_gate(&self) -> Option<String> {
        let storm = self.storm_report?;
        let period = u32::try_from(self.period_ns).unwrap_or(u32::MAX);
        let periods = storm.elapsed.as_nanos() as f64 / f64::from(period);
        let max_frames = 2.0 * periods.ceil() + 2.0;
        (storm.frames as f64 > max_frames).then(|| {
            format!(
                "hover 风暴期间提交 {} 帧 > 2 个刷新周期（{:.0} 周期）的上限 {max_frames}：pacing 输入绕过仍在逐事件饱和",
                storm.frames,
                periods.ceil(),
            )
        })
    }

    fn print_runs(&self) {
        println!(
            "# 丢弃样本: {discarded}（该帧 FrameProfile 没有 input_events ⇒ 输入帧被 pacing 推迟或折叠，该样本不代表一次干净输入） flip_before_completion={} presented_after_flip={} present_index_jumps={} 累计 deferrals={} resolved_flips={} lower_missing={} present_count_gaps={} warmup_lost={} recorded_lost={} warmup_restarts={}",
            self.flip_before_completion,
            self.presented_after_flip,
            self.present_index_jumps,
            self.deferrals,
            self.resolved_flips,
            self.lower_missing,
            self.present_count_gaps,
            self.warmup_lost,
            self.recorded_lost,
            self.warmup_restarts,
            discarded = self.discarded,
        );
        if !self.flush_diagnostics.is_empty() {
            let flushes = sorted(self.flush_diagnostics.iter().copied());
            println!(
                "# DwmFlush 上界诊断(仅 warmup 采样 n={}，逐帧 flush 会改变 DWM 合成相位，不放进测量帧): p50={} min={} max={}",
                flushes.len(),
                format_duration(percentile(&flushes, 0.50)),
                format_duration(flushes.first().copied().unwrap_or(0)),
                format_duration(flushes.last().copied().unwrap_or(0)),
            );
        }
        for run in &self.runs {
            if run.samples.is_empty() {
                continue;
            }
            let count = run.samples.len();
            let flips = sorted(run.samples.iter().map(|sample| sample.flip_ns));
            let lowers = sorted(run.samples.iter().map(|sample| sample.lower_ns));
            let submits = sorted(run.samples.iter().map(|sample| sample.submit_ns));
            let actions = sorted(run.samples.iter().map(|sample| sample.action_ns));
            let publishes = sorted(run.samples.iter().map(|sample| sample.publish_ns));
            let gpus = sorted(run.samples.iter().map(|sample| sample.gpu_ns));
            let lags = sorted(run.samples.iter().map(|sample| sample.flip_lag_ns));
            let residuals = sorted_signed(run.samples.iter().map(|sample| sample.residual_ns));
            let abs_residuals = sorted(
                run.samples
                    .iter()
                    .map(|sample| sample.residual_ns.unsigned_abs()),
            );
            let p50 = percentile(&flips, 0.50);
            let p95 = percentile(&flips, 0.95);
            let p99 = percentile(&flips, 0.99);
            let submit_p50 = percentile(&submits, 0.50);
            let submit_p95 = percentile(&submits, 0.95);
            let action_p50 = percentile(&actions, 0.50);
            let action_p95 = percentile(&actions, 0.95);
            let residual_p50 = percentile_signed(&residuals, 0.50);
            let residual_p95 = percentile_signed(&residuals, 0.95);
            let residual_abs_p95 = percentile(&abs_residuals, 0.95);
            println!(
                "# S3 {} n={count} injected={} discarded={} period={}",
                run.kind.label(),
                run.injected,
                run.discarded,
                format_duration(u64::try_from(self.period_ns).unwrap_or(u64::MAX)),
            );
            println!(
                "#   端到端(flip 探针): p50={} p95={} p99={} max={}",
                format_duration(p50),
                format_duration(p95),
                format_duration(p99),
                format_duration(flips.last().copied().unwrap_or(0)),
            );
            println!(
                "#   端到端(下界 DXGI presented_at 诊断): p50={} p95={} p99={}",
                format_duration(percentile(&lowers, 0.50)),
                format_duration(percentile(&lowers, 0.95)),
                format_duration(percentile(&lowers, 0.99)),
            );
            println!(
                "#   分段 p50/p95: T(输入帧提交成本,不含应用逻辑)={}/{} | action(handler+focus repair,计入 U)={}/{} | 提交→发布={}/{} | 发布→GPU完成={}/{} | GPU完成→flip={}/{}",
                format_duration(submit_p50),
                format_duration(submit_p95),
                format_duration(action_p50),
                format_duration(action_p95),
                format_duration(percentile(&publishes, 0.50)),
                format_duration(percentile(&publishes, 0.95)),
                format_duration(percentile(&gpus, 0.50)),
                format_duration(percentile(&gpus, 0.95)),
                format_duration(percentile(&lags, 0.50)),
                format_duration(percentile(&lags, 0.95)),
            );
            println!(
                "#   相位残差: p50={} p95={} max|.|={}（门禁 p95 |residual| <= {}）",
                format_signed(residual_p50),
                format_signed(residual_p95),
                format_duration(abs_residuals.last().copied().unwrap_or(0)),
                format_duration(RESIDUAL_LIMIT_NS),
            );
            {
                let traced: Vec<String> = run
                    .samples
                    .iter()
                    .take(8)
                    .map(|sample| {
                        format!(
                            "phase={} wall={} T={} action={} pub={} gpu={} lag={} residual={} total={}",
                            format_duration(sample.phase_ns),
                            format_duration(sample.wall_ns),
                            format_duration(sample.submit_ns),
                            format_duration(sample.action_ns),
                            format_duration(sample.publish_ns),
                            format_duration(sample.gpu_ns),
                            format_duration(sample.flip_lag_ns),
                            format_signed(sample.residual_ns),
                            format_duration(sample.flip_ns),
                        )
                    })
                    .collect();
                for (index, line) in traced.iter().enumerate() {
                    println!("#   trace[{index}] {line}");
                }
            }
            println!(
                "SCENE S3_g7_present_{}_{} p50_ns={} p95_ns={} p99_ns={} frame_class=input uploaded_bytes=null allocs=null scanned=null emitted=null fanout=null epochs=null pending=null complete=null instances=null runs=null quads=null quadB=null geometry=null styles_ns=null samples={} period_ns={} input_submit_ns={} input_action_ns={} residual_ns={}",
                run.kind.label(),
                self.hz_bucket().unwrap_or("other"),
                p50,
                p95,
                p99,
                count,
                u64::try_from(self.period_ns).unwrap_or(u64::MAX),
                submit_p95,
                action_p95,
                residual_abs_p95,
            );
        }
        if let Some(storm) = self.storm_report {
            let period = u64::try_from(self.period_ns).unwrap_or(u64::MAX);
            let per_frame = if storm.frames == 0 {
                0.0
            } else {
                storm.injected as f64 / storm.frames as f64
            };
            let fps = if storm.elapsed.is_zero() {
                0.0
            } else {
                storm.frames as f64 / storm.elapsed.as_secs_f64()
            };
            let utilization = if storm.elapsed.is_zero() {
                0.0
            } else {
                storm.cpu.as_secs_f64() / storm.elapsed.as_secs_f64() * 100.0
            };
            let periods = storm.elapsed.as_nanos() as f64 / period as f64;
            println!(
                "# hover 风暴: injected={} 帧={} 时长={} fps={fps:.1} 每帧事件={per_frame:.1} deferrals={} CPU={} (单核 {utilization:.1}%) 门禁 帧 <= 2x周期({:.0})+2",
                storm.injected,
                storm.frames,
                format_duration(u64::try_from(storm.elapsed.as_nanos()).unwrap_or(u64::MAX)),
                storm.deferrals,
                format_duration(u64::try_from(storm.cpu.as_nanos()).unwrap_or(u64::MAX)),
                periods.ceil(),
            );
        }
    }
}

struct Config {
    warmup: usize,
    samples: usize,
    refresh_hz: Option<f32>,
}

fn parse_args() -> Config {
    let mut warmup = DEFAULT_WARMUP;
    let mut samples = DEFAULT_SAMPLES;
    let mut refresh_hz = None;
    let mut args = std::env::args().skip(1);
    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--warmup" => {
                warmup = args
                    .next()
                    .and_then(|value| value.parse().ok())
                    .expect("--warmup 需要一个帧数");
            }
            "--frames" | "--samples" => {
                samples = args
                    .next()
                    .and_then(|value| value.parse().ok())
                    .expect("--frames 需要一个帧数");
            }
            "--refresh" => {
                let value = args
                    .next()
                    .and_then(|value| value.parse::<f32>().ok())
                    .filter(|hz| SUPPORTED_REFRESH_RATES.contains(hz))
                    .expect("--refresh 需要 60 或 120");
                refresh_hz = Some(value);
            }
            "--bench" => {}
            other => {
                panic!("未知参数 {other}（支持 --warmup <n> / --frames <n> / --refresh <60|120>）")
            }
        }
    }
    assert!(samples > 0, "--frames 必须大于 0");
    Config {
        warmup,
        samples,
        refresh_hz,
    }
}

fn spawn_waker(handle: AppHandle, stop: Arc<AtomicBool>) -> Option<std::thread::JoinHandle<()>> {
    std::thread::Builder::new()
        .name("kytrix-s3-waker".to_owned())
        .spawn(move || {
            while !stop.load(Ordering::Acquire) {
                std::thread::sleep(WAKE_INTERVAL);
                handle.send(|app| app.request_frame_hook());
            }
        })
        .ok()
}

pub(crate) fn run() -> i32 {
    let config = parse_args();
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            println!("SKIP S3 tokio runtime 创建失败：{error}");
            return EXIT_OK;
        }
    };
    let mut app = App::new(runtime.handle().clone());
    let window = app.create_window(WindowOptions {
        title: SmolStr::new_static("kytrix S3 present latency"),
        size: VIEWPORT,
        position: Some(LogicalPoint::new(px(60.0), px(60.0))),
        always_on_top: true,
        background: color([0x10, 0x12, 0x16, 0xFF]),
        ..WindowOptions::default()
    });
    let _list: VirtualList = mount_selector(&mut app, window);
    let driver = Rc::new(RefCell::new(Driver::new(
        window,
        config.warmup,
        config.samples,
        config.refresh_hz,
    )));
    let hook_driver = Rc::clone(&driver);
    app.on_frame(move |app| {
        hook_driver.borrow_mut().step(app);
    });
    let handle = app.handle();
    let stop = Arc::new(AtomicBool::new(false));
    println!(
        "# build: perf-probe={} automation={} scene=G7 selector 10k 行",
        cfg!(feature = "perf-probe"),
        cfg!(feature = "automation"),
    );
    let waker = spawn_waker(handle, Arc::clone(&stop));
    let run_result = Application::new().run(app);
    stop.store(true, Ordering::Release);
    if let Some(waker) = waker {
        let _ = waker.join();
    }
    let state = driver.borrow();
    state.print_header();
    state.report(run_result.as_ref().err())
}
