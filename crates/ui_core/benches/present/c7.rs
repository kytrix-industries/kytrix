use std::{
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use smol_str::SmolStr;
use ui_core::{
    app::{AnimationCompletion, AnimationEndKind, App, AppHandle, Application, MotionProbeReport},
    error::EngineError,
    interaction::{AnimationSpec, AnimationTarget, Easing},
    math::{LogicalPoint, LogicalRect, LogicalSize, Vec2, px},
    node::{builder::NodeBuilder, id::NodeId},
    paint::{
        color::Color,
        style::{PaintSpec, Style},
        style_builder::StyleBuilder,
    },
    window::{FramePresentation, WindowId, WindowOptions, resources::WindowResourceState},
};
use windows::Win32::{
    Foundation::FILETIME,
    System::Threading::{GetCurrentProcess, GetProcessTimes},
};

const TITLE: &str = "kytrix C7 compute present";
const MOTION_MILLIS: u64 = 900;
const GROUP_TARGET: (f32, f32) = (168.0, 36.0);
const LEAF_TRANSLATE_TARGET: (f32, f32) = (96.0, 0.0);
const LEAF_SCALE_TARGET: f32 = 1.55;
const LEAF_OPACITY_TARGET: f32 = 0.15;
const FRAME_MILLIS: f32 = 8.333;
const OBSERVE_TICK: Duration = Duration::from_millis(2);
const QUIET_WINDOW: Duration = Duration::from_millis(140);
const HIT_AT: Duration = Duration::from_millis(420);
const SETTLE: Duration = Duration::from_millis(260);
const RESOURCE_TIMEOUT: Duration = Duration::from_secs(20);
const WARMUP_TIMEOUT: Duration = Duration::from_secs(12);
const HANDOFF_TIMEOUT: Duration = Duration::from_secs(12);
const DONE_TIMEOUT: Duration = Duration::from_secs(15);
const TOTAL_TIMEOUT: Duration = Duration::from_secs(60);
const SAMPLE_CAP: usize = 512;

const EXIT_OK: i32 = 0;
const EXIT_SKIPPED: i32 = 2;
const EXIT_FAILED: i32 = 3;

const COLOR_BACKGROUND: [u8; 4] = [0x0A, 0x0C, 0x10, 0xFF];
const COLOR_GROUP: [u8; 4] = [0x1C, 0x24, 0x30, 0xFF];
const COLOR_HIT_CHILD: [u8; 4] = [0xFF, 0x30, 0x40, 0xFF];
const COLOR_GROUP_CHILD: [u8; 4] = [0x30, 0xC0, 0x70, 0xFF];
const COLOR_TRANSLATE_LEAF: [u8; 4] = [0x30, 0x80, 0xFF, 0xFF];
const COLOR_SCALE_LEAF: [u8; 4] = [0xE0, 0xC0, 0x30, 0xFF];
const COLOR_OPACITY_LEAF: [u8; 4] = [0xD0, 0xD8, 0xE8, 0xFF];

fn color(rgba: [u8; 4]) -> Color {
    Color::from_rgba8(rgba)
}

fn nanos(duration: Duration) -> u64 {
    u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX)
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

fn percentile(sorted_values: &[u64], fraction: f64) -> u64 {
    let Some(last) = sorted_values.len().checked_sub(1) else {
        return 0;
    };
    let rank = (fraction * sorted_values.len() as f64).ceil() as usize;
    sorted_values[rank.clamp(1, last + 1) - 1]
}

fn filetime_nanos(time: FILETIME) -> u64 {
    (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime)
}

fn process_cpu_time() -> Option<Duration> {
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

fn rect_center(rect: LogicalRect) -> LogicalPoint {
    LogicalPoint::new(
        px(rect.origin.x.value() + rect.size.width.value() / 2.0),
        px(rect.origin.y.value() + rect.size.height.value() / 2.0),
    )
}

fn translate_of(visual: LogicalRect, layout: LogicalRect) -> (f32, f32) {
    (
        visual.origin.x.value() - layout.origin.x.value(),
        visual.origin.y.value() - layout.origin.y.value(),
    )
}

#[derive(Clone, Copy)]
struct Scene {
    hit_child: NodeId,
    translate_leaf: NodeId,
    scale_leaf: NodeId,
    opacity_leaf: NodeId,
}

fn absolute_box(left: f32, top: f32, width: f32, height: f32) -> Style {
    StyleBuilder::new()
        .absolute()
        .left(px(left))
        .top(px(top))
        .size(px(width), px(height))
        .build()
}

fn mount_scene(app: &mut App, window: WindowId) -> Scene {
    let root = app.window(window).expect("window").tree().root();
    let tree = app.window_mut(window).expect("window").tree_mut();
    let group = NodeBuilder::boxed()
        .style(absolute_box(56.0, 72.0, 150.0, 120.0))
        .paint(PaintSpec {
            background: color(COLOR_GROUP),
            ..PaintSpec::default()
        })
        .build(tree, root)
        .expect("layer group");
    let hit_child = NodeBuilder::boxed()
        .style(absolute_box(0.0, 0.0, 64.0, 44.0))
        .paint(PaintSpec {
            background: color(COLOR_HIT_CHILD),
            ..PaintSpec::default()
        })
        .build(tree, group)
        .expect("hit child");
    NodeBuilder::boxed()
        .style(absolute_box(0.0, 62.0, 64.0, 44.0))
        .paint(PaintSpec {
            background: color(COLOR_GROUP_CHILD),
            ..PaintSpec::default()
        })
        .build(tree, group)
        .expect("group child");
    let translate_leaf = NodeBuilder::boxed()
        .style(absolute_box(320.0, 72.0, 96.0, 64.0))
        .paint(PaintSpec {
            background: color(COLOR_TRANSLATE_LEAF),
            ..PaintSpec::default()
        })
        .build(tree, root)
        .expect("translate leaf");
    let scale_leaf = NodeBuilder::boxed()
        .style(absolute_box(320.0, 180.0, 80.0, 80.0))
        .paint(PaintSpec {
            background: color(COLOR_SCALE_LEAF),
            ..PaintSpec::default()
        })
        .build(tree, root)
        .expect("scale leaf");
    let opacity_leaf = NodeBuilder::boxed()
        .style(absolute_box(320.0, 300.0, 96.0, 64.0))
        .paint(PaintSpec {
            background: color(COLOR_OPACITY_LEAF),
            ..PaintSpec::default()
        })
        .build(tree, root)
        .expect("opacity leaf");
    Scene {
        hit_child,
        translate_leaf,
        scale_leaf,
        opacity_leaf,
    }
}

fn linear_spec() -> AnimationSpec {
    AnimationSpec::Tween {
        duration: Duration::from_millis(MOTION_MILLIS),
        easing: Easing::Linear,
    }
}

#[derive(Clone, Copy, Debug)]
struct PresentationSample {
    index: u32,
    published_at: Instant,
    presented_at: Option<Instant>,
    flip_present_count: Option<u32>,
    flip_at: Option<Instant>,
    latency: Duration,
    motion_phase: bool,
}

impl PresentationSample {
    fn key(entry: &FramePresentation) -> (u32, Instant) {
        (entry.index.get(), entry.published_at)
    }

    fn from_entry(entry: &FramePresentation, motion_phase: bool) -> Self {
        Self {
            index: entry.index.get(),
            published_at: entry.published_at,
            presented_at: entry.presented_at,
            flip_present_count: entry.flip.map(|flip| flip.present_count),
            flip_at: entry.flip.map(|flip| flip.at),
            latency: entry.latency,
            motion_phase,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct HitSample {
    elapsed: Duration,
    visual: LogicalRect,
    layout: LogicalRect,
    visual_hit: Option<NodeId>,
    layout_hit: Option<NodeId>,
    motion_frames_at_hit: u64,
    report_present: bool,
    report_generation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    WaitResources,
    Warmup,
    AwaitHandoff,
    QuietFlush,
    QuietWindow,
    ObserveMotion,
    Settle,
    Done,
}

struct C7 {
    window: WindowId,
    scene: Scene,
    size: LogicalSize,
    dpr: f32,
    phase: Phase,
    entered: Instant,
    deadline: Instant,
    warmup_base: Option<u32>,
    animation_started: Option<Instant>,
    baseline: Option<MotionProbeReport>,
    handoff_index: Option<u32>,
    quiet_flush_at: Option<Instant>,
    quiet_resume_at: Option<Instant>,
    strict_hooks: Option<u64>,
    strict_frames: Option<u32>,
    strict_motion_frames: Option<u64>,
    strict_result: Option<(u64, u32, u64)>,
    last_presentation: Option<FramePresentation>,
    presentations: Vec<PresentationSample>,
    motion_boundary: bool,
    frames_at_handoff: Option<u32>,
    hooks_at_handoff: Option<u64>,
    motion_started_at: Option<Instant>,
    hit: Option<HitSample>,
    convergence: Option<(u32, u64, MotionProbeReport, Duration, Option<Duration>)>,
    settle_at: Option<Instant>,
    settle_index: Option<u32>,
    settle_hooks: Option<u64>,
    settle_probe: Option<MotionProbeReport>,
    cpu_at_motion_start: Option<Duration>,
    sends: u64,
    failure: Option<SmolStr>,
    done: bool,
    closed: bool,
}

impl C7 {
    fn new(window: WindowId, scene: Scene, size: LogicalSize, dpr: f32, now: Instant) -> Self {
        Self {
            window,
            scene,
            size,
            dpr,
            phase: Phase::WaitResources,
            entered: now,
            deadline: now + TOTAL_TIMEOUT,
            warmup_base: None,
            animation_started: None,
            baseline: None,
            handoff_index: None,
            quiet_flush_at: None,
            quiet_resume_at: None,
            strict_hooks: None,
            strict_frames: None,
            strict_motion_frames: None,
            strict_result: None,
            last_presentation: None,
            presentations: Vec::with_capacity(SAMPLE_CAP),
            motion_boundary: false,
            frames_at_handoff: None,
            hooks_at_handoff: None,
            motion_started_at: None,
            hit: None,
            convergence: None,
            settle_at: None,
            settle_index: None,
            settle_hooks: None,
            settle_probe: None,
            cpu_at_motion_start: None,
            sends: 0,
            failure: None,
            done: false,
            closed: false,
        }
    }

    fn enter(&mut self, phase: Phase, now: Instant) {
        self.phase = phase;
        self.entered = now;
    }

    fn close(&mut self, app: &mut App) {
        if !self.closed {
            self.closed = true;
            let window = self.window;
            let _ = app.close_window(window);
        }
        self.enter(Phase::Done, Instant::now());
    }

    fn fail(&mut self, app: &mut App, message: impl Into<SmolStr>) {
        if self.failure.is_none() {
            self.failure = Some(message.into());
        }
        self.close(app);
    }

    fn probe(app: &App, window: WindowId) -> MotionProbeReport {
        app.motion_probe(window)
    }

    fn frame_index(app: &App, window: WindowId) -> Option<u32> {
        app.window(window).map(|state| state.frame_index().get())
    }

    fn hooks(app: &App) -> u64 {
        app.frame_hook_invocations()
    }

    fn note_presentations(&mut self, app: &App) {
        let Some(window) = app.window(self.window) else {
            return;
        };
        let entries: Vec<FramePresentation> = window.recent_frame_presentations().collect();
        for entry in &entries {
            let key = PresentationSample::key(entry);
            if let Some(sample) = self
                .presentations
                .iter_mut()
                .find(|sample| (sample.index, sample.published_at) == key)
            {
                sample.presented_at = entry.presented_at;
                sample.flip_present_count = entry.flip.map(|flip| flip.present_count);
                sample.flip_at = entry.flip.map(|flip| flip.at);
                sample.latency = entry.latency;
                continue;
            }
            if self.presentations.len() >= SAMPLE_CAP {
                let _ = self.presentations.remove(0);
            }
            self.presentations
                .push(PresentationSample::from_entry(entry, self.motion_boundary));
        }
        self.last_presentation = entries.last().copied();
    }

    fn unique_presentations(&self) -> Vec<PresentationSample> {
        let mut unique: Vec<PresentationSample> = Vec::with_capacity(self.presentations.len());
        for sample in &self.presentations {
            if unique.iter().any(|entry| {
                (entry.index, entry.published_at) == (sample.index, sample.published_at)
            }) {
                continue;
            }
            unique.push(*sample);
        }
        unique
    }

    fn step(&mut self, app: &mut App, now: Instant) {
        if matches!(self.phase, Phase::Done) {
            return;
        }
        if self.failure.is_some() {
            self.close(app);
            return;
        }
        if now > self.deadline {
            self.fail(
                app,
                format!(
                    "C7 总超时：真实窗口 compute present 未在 {} s 内完成（phase {:?}）",
                    TOTAL_TIMEOUT.as_secs(),
                    self.phase
                ),
            );
            return;
        }
        if now.saturating_duration_since(self.entered) > TOTAL_TIMEOUT {
            self.fail(app, format!("C7 阶段 {:?} 超时", self.phase));
            return;
        }
        self.note_presentations(app);
        match self.phase {
            Phase::WaitResources => {
                let ready = app.window(self.window).is_some_and(|window| {
                    window.window_resources().state == WindowResourceState::Ready
                });
                if ready {
                    self.warmup_base = Self::frame_index(app, self.window);
                    self.enter(Phase::Warmup, now);
                    let _ = app.request_repaint(self.window);
                } else if now.saturating_duration_since(self.entered) > RESOURCE_TIMEOUT {
                    self.fail(
                        app,
                        format!(
                            "C7 真实窗口资源未就绪（state={:?}）",
                            app.window(self.window)
                                .map(|window| window.window_resources().state)
                        ),
                    );
                }
            }
            Phase::Warmup => self.step_warmup(app, now),
            Phase::AwaitHandoff => self.step_await_handoff(app, now),
            Phase::QuietFlush => self.step_quiet_flush(app, now),
            Phase::QuietWindow => self.step_quiet_window(app, now),
            Phase::ObserveMotion => self.step_observe_motion(app, now),
            Phase::Settle => self.step_settle(app, now),
            Phase::Done => {}
        }
    }

    fn step_warmup(&mut self, app: &mut App, now: Instant) {
        let index = Self::frame_index(app, self.window).unwrap_or(0);
        if let Some(base) = self.warmup_base
            && index >= base.saturating_add(2)
        {
            self.start_animations(app, now);
            return;
        }
        if now.saturating_duration_since(self.entered) > WARMUP_TIMEOUT {
            self.fail(
                app,
                format!(
                    "C7 预热帧未提交（index={index}、base={:?}）",
                    self.warmup_base
                ),
            );
            return;
        }
        let _ = app.request_repaint(self.window);
    }

    fn start_animations(&mut self, app: &mut App, now: Instant) {
        let spec = linear_spec();
        let scene = self.scene;
        let window = self.window;
        let group = app
            .window(window)
            .and_then(|state| state.tree().parent(scene.hit_child))
            .expect("group parent");
        self.baseline = Some(Self::probe(app, window));
        self.cpu_at_motion_start = process_cpu_time();
        let targets: [(&str, Result<_, EngineError>); 4] = [
            (
                "layer transform",
                app.animate(
                    window,
                    group,
                    AnimationTarget::Translate(LogicalPoint::new(
                        px(GROUP_TARGET.0),
                        px(GROUP_TARGET.1),
                    )),
                    spec,
                ),
            ),
            (
                "translate",
                app.animate(
                    window,
                    scene.translate_leaf,
                    AnimationTarget::Translate(LogicalPoint::new(
                        px(LEAF_TRANSLATE_TARGET.0),
                        px(LEAF_TRANSLATE_TARGET.1),
                    )),
                    spec,
                ),
            ),
            (
                "scale",
                app.animate(
                    window,
                    scene.scale_leaf,
                    AnimationTarget::Scale(Vec2::new(LEAF_SCALE_TARGET, LEAF_SCALE_TARGET)),
                    spec,
                ),
            ),
            (
                "opacity",
                app.animate(
                    window,
                    scene.opacity_leaf,
                    AnimationTarget::Opacity(LEAF_OPACITY_TARGET),
                    spec,
                ),
            ),
        ];
        for (label, outcome) in targets {
            if let Err(error) = outcome {
                self.fail(app, format!("C7 动画 {label} 启动失败：{error}"));
                return;
            }
        }
        self.animation_started = Some(now);
        self.enter(Phase::AwaitHandoff, now);
    }

    fn step_await_handoff(&mut self, app: &mut App, now: Instant) {
        let Some(baseline) = self.baseline else {
            self.fail(app, "C7 缺少 motion 探针基线");
            return;
        };
        let probe = Self::probe(app, self.window);
        let index = Self::frame_index(app, self.window).unwrap_or(0);
        if let Some(at) = self.quiet_flush_at {
            if now.saturating_duration_since(at) > OBSERVE_TICK * 4 {
                self.begin_quiet(app, now, index);
                return;
            }
        } else if probe.motion_frames > baseline.motion_frames {
            self.quiet_flush_at = Some(now);
        }
        if now.saturating_duration_since(self.entered) > HANDOFF_TIMEOUT {
            self.fail(
                app,
                format!(
                    "C7 合成器未接手动画：motion_frames={} baseline={} index={index}",
                    probe.motion_frames, baseline.motion_frames
                ),
            );
        }
    }

    fn begin_quiet(&mut self, app: &mut App, now: Instant, index: u32) {
        let Some(baseline) = self.baseline else {
            self.fail(app, "C7 缺少 motion 探针基线");
            return;
        };
        let probe = Self::probe(app, self.window);
        self.motion_boundary = true;
        self.handoff_index = Some(index);
        self.frames_at_handoff = Some(index);
        self.hooks_at_handoff = Some(Self::hooks(app));
        self.motion_started_at = self.animation_started.or(Some(now));
        self.enter(Phase::QuietFlush, now);
        if probe.motion_frames <= baseline.motion_frames {
            self.fail(app, "C7 进入静默窗口前没有合成帧");
        }
    }

    fn step_quiet_flush(&mut self, app: &mut App, now: Instant) {
        let index = Self::frame_index(app, self.window).unwrap_or(0);
        if index != self.handoff_index.unwrap_or(index) {
            self.fail(
                app,
                format!(
                    "C7 交棒边界后出现 UI 帧：handoff={:?} now={index}",
                    self.handoff_index
                ),
            );
            return;
        }
        let probe = Self::probe(app, self.window);
        self.strict_hooks = Some(Self::hooks(app));
        self.strict_frames = Some(index);
        self.strict_motion_frames = Some(probe.motion_frames);
        self.quiet_resume_at = Some(now + QUIET_WINDOW);
        self.enter(Phase::QuietWindow, now);
    }

    fn step_quiet_window(&mut self, app: &mut App, now: Instant) {
        let Some(resume) = self.quiet_resume_at else {
            self.fail(app, "C7 静默窗口缺少恢复时刻");
            return;
        };
        if now < resume {
            return;
        }
        let probe = Self::probe(app, self.window);
        let hooks = Self::hooks(app);
        let index = Self::frame_index(app, self.window).unwrap_or(0);
        let hook_delta = hooks.saturating_sub(self.strict_hooks.unwrap_or(hooks));
        let frame_delta = index.saturating_sub(self.strict_frames.unwrap_or(index));
        let motion_delta = probe
            .motion_frames
            .saturating_sub(self.strict_motion_frames.unwrap_or(probe.motion_frames));
        self.strict_result = Some((hook_delta, frame_delta, motion_delta));
        self.enter(Phase::ObserveMotion, now);
    }

    fn step_observe_motion(&mut self, app: &mut App, now: Instant) {
        let index = Self::frame_index(app, self.window).unwrap_or(0);
        let handoff = self.handoff_index.unwrap_or(index);
        let running = app.animations_running(self.window);
        if index != handoff {
            if running {
                self.fail(
                    app,
                    format!("C7 compute 动画期间出现 UI 帧：handoff={handoff} now={index}"),
                );
                return;
            }
            self.settle(app, now, index);
            return;
        }
        if self.hit.is_none()
            && self
                .motion_started_at
                .is_some_and(|started| now.saturating_duration_since(started) >= HIT_AT)
        {
            self.sample_hit(app, now);
        }
        if self
            .motion_started_at
            .is_some_and(|started| now.saturating_duration_since(started) > DONE_TIMEOUT)
        {
            let probe = Self::probe(app, self.window);
            self.fail(
                app,
                format!(
                    "C7 动画未收敛：running={running} motion_frames={} cpu_evaluations={} done={}",
                    probe.motion_frames, probe.cpu_evaluations, probe.report_done
                ),
            );
            return;
        }
        if !running {
            self.settle(app, now, index);
        }
    }

    fn sample_hit(&mut self, app: &mut App, now: Instant) {
        let window = self.window;
        let child = self.scene.hit_child;
        let Some(state) = app.window(window) else {
            return;
        };
        let Some(visual) = state.node_screen_rect(child) else {
            self.fail(app, "C7 命中目标没有视觉矩形");
            return;
        };
        let Some(layout) = state
            .tree()
            .get(child)
            .ok()
            .map(|target| target.layout().bounds)
        else {
            self.fail(app, "C7 命中目标没有布局矩形");
            return;
        };
        let visual_center = rect_center(visual);
        let layout_center = rect_center(layout);
        let visual_hit = state.tree().hit_test(visual_center).map(|hit| hit.node);
        let layout_hit = state.tree().hit_test(layout_center).map(|hit| hit.node);
        let probe = Self::probe(app, window);
        self.hit = Some(HitSample {
            elapsed: self.motion_started_at.map_or(Duration::ZERO, |started| {
                now.saturating_duration_since(started)
            }),
            visual,
            layout,
            visual_hit,
            layout_hit,
            motion_frames_at_hit: probe.motion_frames,
            report_present: probe.report_present,
            report_generation: probe.report_generation,
        });
    }

    fn settle(&mut self, app: &mut App, now: Instant, index: u32) {
        let probe = Self::probe(app, self.window);
        let cpu = process_cpu_time()
            .zip(self.cpu_at_motion_start)
            .map(|(end, start)| end.saturating_sub(start));
        self.convergence = Some((
            index,
            Self::hooks(app),
            probe,
            now.saturating_duration_since(self.motion_started_at.unwrap_or(now)),
            cpu,
        ));
        self.settle_at = Some(now + SETTLE);
        self.enter(Phase::Settle, now);
    }

    fn step_settle(&mut self, app: &mut App, now: Instant) {
        let Some(settle_at) = self.settle_at else {
            self.fail(app, "C7 收敛后缺少静置时刻");
            return;
        };
        if now < settle_at {
            return;
        }
        self.settle_index = Self::frame_index(app, self.window);
        self.settle_hooks = Some(Self::hooks(app));
        self.settle_probe = Some(Self::probe(app, self.window));
        self.done = true;
        self.close(app);
    }

    fn report(&self, run_error: Option<&EngineError>) -> i32 {
        if let Some(failure) = self.failure.as_ref() {
            println!("FAIL C7 {failure}");
            return EXIT_FAILED;
        }
        if let Some(error) = run_error {
            let motion = self.settle_probe.or(self.baseline);
            let environment = matches!(
                error,
                EngineError::UnsupportedGpu { .. } | EngineError::WindowCreate { .. }
            );
            if environment && motion.is_none_or(|probe| probe.motion_frames == 0) {
                println!(
                    "SKIP C7 环境不可用（无桌面/无 GPU）：{error}；这是环境 SKIP（exit {EXIT_SKIPPED}），不是通过"
                );
                return EXIT_SKIPPED;
            }
            println!("FAIL C7 真实窗口运行失败：{error}");
            return EXIT_FAILED;
        }
        let Some(baseline) = self.baseline else {
            println!("FAIL C7 没有采集到 motion 探针基线");
            return EXIT_FAILED;
        };
        let Some(final_probe) = self.settle_probe else {
            println!("FAIL C7 没有采集到收敛后的 motion 探针");
            return EXIT_FAILED;
        };
        let Some(handoff) = self.frames_at_handoff else {
            println!("FAIL C7 没有交棒边界");
            return EXIT_FAILED;
        };
        let Some((hook_delta, frame_delta, motion_delta)) = self.strict_result else {
            println!("FAIL C7 静默窗口没有完成采样");
            return EXIT_FAILED;
        };
        let Some(hit) = self.hit else {
            println!("FAIL C7 动画中点没有采集命中样本");
            return EXIT_FAILED;
        };
        let Some((convergence_index, convergence_hooks, convergence_probe, motion_elapsed, cpu)) =
            self.convergence
        else {
            println!("FAIL C7 动画没有收敛");
            return EXIT_FAILED;
        };
        let frames_during_motion = convergence_index.saturating_sub(handoff);
        let motion_frames = final_probe
            .motion_frames
            .saturating_sub(baseline.motion_frames);
        let dispatches = final_probe.dispatches.saturating_sub(baseline.dispatches);
        let readbacks = final_probe.readbacks.saturating_sub(baseline.readbacks);
        let cpu_evaluations = final_probe
            .cpu_evaluations
            .saturating_sub(baseline.cpu_evaluations);
        let unique = self.unique_presentations();
        let mut motion_samples: Vec<PresentationSample> = unique
            .iter()
            .copied()
            .filter(|sample| sample.motion_phase)
            .collect();
        motion_samples.sort_by_key(|sample| sample.published_at);
        let mut flips: Vec<(Instant, u32)> = motion_samples
            .iter()
            .filter_map(|sample| sample.flip_at.zip(sample.flip_present_count))
            .collect();
        flips.sort_by_key(|(at, count)| (*at, *count));
        flips.dedup_by_key(|(_, count)| *count);
        let present_counts: Vec<u32> = flips.iter().map(|(_, count)| *count).collect();
        let flips_ordered = present_counts.windows(2).all(|pair| pair[0] < pair[1]);
        let present_span = present_counts
            .last()
            .zip(present_counts.first())
            .map_or(0, |(last, first)| last.saturating_sub(*first) + 1);
        let mut present_latency: Vec<u64> = motion_samples
            .iter()
            .filter_map(|sample| {
                sample
                    .flip_at
                    .map(|at| nanos(at.saturating_duration_since(sample.published_at)))
            })
            .collect();
        present_latency.sort_unstable();
        let mut completion_to_flip: Vec<u64> = motion_samples
            .iter()
            .filter_map(|sample| {
                sample.flip_at.map(|at| {
                    let completed = sample.published_at + sample.latency;
                    nanos(at.saturating_duration_since(completed))
                })
            })
            .collect();
        completion_to_flip.sort_unstable();
        let observed_frames = motion_samples.len();
        let presented_frames = present_counts.len();
        let compute_presented =
            presented_frames.saturating_sub(usize::from(frames_during_motion > 0));
        let compute_presented_u64 = u64::try_from(compute_presented).unwrap_or(u64::MAX);
        let present_p95_frames =
            (percentile(&present_latency, 0.95) as f64 / f64::from(FRAME_MILLIS) / 1e6) as f32;
        let mut failures: Vec<SmolStr> = Vec::new();
        if motion_frames < 3 {
            failures.push(SmolStr::new(format!(
                "合成器 motion 帧不足（{motion_frames} < 3）"
            )));
        }
        if dispatches < compute_presented_u64 {
            failures.push(SmolStr::new(format!(
                "compute dispatch 少于已呈现 compute 帧（{dispatches} < {compute_presented}）"
            )));
        }
        if readbacks < compute_presented_u64 {
            failures.push(SmolStr::new(format!(
                "compute readback 少于已呈现 compute 帧（{readbacks} < {compute_presented}）"
            )));
        }
        if readbacks != dispatches {
            failures.push(SmolStr::new(format!(
                "dispatch 与 readback 不配对（{dispatches} != {readbacks}）"
            )));
        }
        if cpu_evaluations != 0 {
            failures.push(SmolStr::new(format!(
                "GPU compute 轨道出现 CPU 求值（{cpu_evaluations} != 0）"
            )));
        }
        if hook_delta > 1 {
            failures.push(SmolStr::new(format!(
                "静默窗口内出现引擎驱动的 UI 帧 hook（Δ={hook_delta} > 1）"
            )));
        }
        if frame_delta != 0 {
            failures.push(SmolStr::new(format!(
                "静默窗口内出现 UI 帧（{frame_delta} != 0）"
            )));
        }
        if motion_delta < 2 {
            failures.push(SmolStr::new(format!(
                "静默窗口内合成帧没有推进（{motion_delta} < 2）"
            )));
        }
        if frames_during_motion > 1 {
            failures.push(SmolStr::new(format!(
                "compute 动画期间 UI 提交了 {frames_during_motion} 帧（>1）"
            )));
        }
        if observed_frames < 3 || compute_presented < 3 {
            failures.push(SmolStr::new(format!(
                "present/flip 证据不足（呈现 {observed_frames} 帧、compute 帧 {compute_presented}）"
            )));
        }
        if !flips_ordered {
            failures.push(SmolStr::new(format!(
                "flip present_count 未随时间递增：{present_counts:?}"
            )));
        }
        if present_span < presented_frames as u32 {
            failures.push(SmolStr::new(format!(
                "present_count 跨度不足（{present_span} < {presented_frames}）"
            )));
        }
        if present_counts
            .last()
            .is_none_or(|last| *last < u32::try_from(motion_frames).unwrap_or(u32::MAX))
        {
            failures.push(SmolStr::new(format!(
                "present_count 终值小于 motion 帧数：{present_counts:?} vs {motion_frames}"
            )));
        }
        if hit.visual_hit != Some(self.scene.hit_child) {
            failures.push(SmolStr::new(format!(
                "命中未跟随视觉：视觉点命中 {:?}（期望子节点）",
                hit.visual_hit
            )));
        }
        if hit.layout_hit == Some(self.scene.hit_child) {
            failures.push(SmolStr::new("布局旧位置仍命中子节点：命中不是视觉语义"));
        }
        if !hit.report_present {
            failures.push(SmolStr::new(
                "命中时没有 GPU motion 报告：视觉推进不是 compute 结果",
            ));
        }
        let applied = translate_of(hit.visual, hit.layout);
        if applied.0 <= 0.0 || applied.0 >= GROUP_TARGET.0 || applied.1 >= GROUP_TARGET.1 {
            failures.push(SmolStr::new(format!(
                "命中采样的视觉位移不在动画中段（{applied:?}）"
            )));
        }
        let elapsed_ratio = (hit.elapsed.as_secs_f64() / (MOTION_MILLIS as f64 / 1000.0)).min(1.0);
        let expected = (
            (GROUP_TARGET.0 * elapsed_ratio as f32).clamp(0.0, GROUP_TARGET.0),
            (GROUP_TARGET.1 * elapsed_ratio as f32).clamp(0.0, GROUP_TARGET.1),
        );
        let per_frame = (
            GROUP_TARGET.0 * FRAME_MILLIS / MOTION_MILLIS as f32,
            GROUP_TARGET.1 * FRAME_MILLIS / MOTION_MILLIS as f32,
        );
        let deviation = (
            (applied.0 - expected.0).abs(),
            (applied.1 - expected.1).abs(),
        );
        let tolerance_frames = present_p95_frames + 1.0;
        let tolerance = (
            per_frame.0 * tolerance_frames + 1.5,
            per_frame.1 * tolerance_frames + 1.5,
        );
        let deviation_frames = (deviation.0 / per_frame.0).max(deviation.1 / per_frame.1);
        if deviation.0 > tolerance.0 || deviation.1 > tolerance.1 {
            failures.push(SmolStr::new(format!(
                "命中视觉位移偏离报告管线预算：实测 {applied:?}、期望 {expected:?}、偏差 {deviation:?}（{deviation_frames:.1} 帧）、容差 {tolerance:?}（报告管线 {present_p95_frames:.1} 帧）"
            )));
        }
        let frames_after_motion = self
            .settle_index
            .unwrap_or(convergence_index)
            .saturating_sub(handoff);
        if frames_after_motion > 2 {
            failures.push(SmolStr::new(format!(
                "收敛后 UI 帧数异常（{frames_after_motion}）"
            )));
        }
        println!(
            "# C7 窗口={} 尺寸={}x{} dpr={} 场景=layer group translate + leaf translate + leaf scale + leaf opacity",
            self.window.to_bits(),
            self.size.width.value(),
            self.size.height.value(),
            self.dpr,
        );
        println!(
            "# C7 motion 帧={motion_frames} dispatch={dispatches} readback={readbacks} cpu_evaluations={cpu_evaluations} 报告 done={} generation={}",
            final_probe.report_done, final_probe.report_generation
        );
        println!(
            "# C7 交棒边界 UI 帧={handoff}（hook 累计={}）静默窗口 {:.0} ms：hook Δ={hook_delta} 帧 Δ={frame_delta} 合成帧 Δ={motion_delta}；动画期间 UI 提交 {frames_during_motion} 帧（收敛帧）；driving send={}",
            self.hooks_at_handoff.unwrap_or(0),
            QUIET_WINDOW.as_secs_f64() * 1000.0,
            self.sends,
        );
        println!(
            "# C7 present/flip：motion 相位 presentation={observed_frames} 带 flip={presented_frames}（含 1 帧收敛 UI 帧；compute 呈现={compute_presented}）present_count={:?} 随时间递增={flips_ordered} 跨度={present_span}；publish→flip p50={} p95={}（≈{present_p95_frames:.1} 帧）；completion→flip p50={} p95={}",
            (
                present_counts.first().copied(),
                present_counts.last().copied()
            ),
            format_duration(percentile(&present_latency, 0.5)),
            format_duration(percentile(&present_latency, 0.95)),
            format_duration(percentile(&completion_to_flip, 0.5)),
            format_duration(percentile(&completion_to_flip, 0.95)),
        );
        println!(
            "# C7 note: 合成 motion 帧={motion_frames} 实际提交 dispatch={dispatches}（合成器 {FRAME_MILLIS:.2} ms 节奏 vs present vsync，latest-wins 合帧 ⇒ dispatch 可少于 motion 帧；断言按已呈现 compute 帧计）"
        );
        println!(
            "# C7 命中：视觉矩形={:?} 布局矩形={:?} 位移={:?}（线性期望≈{:?} 偏差={:?}≈{deviation_frames:.1} 帧 容差={:?}）视觉点命中={:?} 布局点命中={:?}；hit 时 motion_frames={} GPU 报告 present={} generation={}",
            hit.visual,
            hit.layout,
            applied,
            expected,
            deviation,
            tolerance,
            hit.visual_hit,
            hit.layout_hit,
            hit.motion_frames_at_hit,
            hit.report_present,
            hit.report_generation,
        );
        let wall = self.motion_started_at.map_or(Duration::ZERO, |started| {
            self.settle_at
                .map_or(Duration::ZERO, |at| at.saturating_duration_since(started))
        });
        let cpu_motion = cpu.unwrap_or(Duration::ZERO);
        let cpu_percent = if wall.is_zero() {
            0.0
        } else {
            cpu_motion.as_secs_f64() / wall.as_secs_f64() * 100.0
        };
        println!(
            "# C7 时延/CPU：motion 相位墙钟≈{} 进程 CPU≈{}（≈{cpu_percent:.1}%）；收敛后 UI 帧={:?} hook 总数={}",
            format_duration(nanos(wall)),
            format_duration(nanos(cpu_motion)),
            self.settle_index,
            self.settle_hooks.unwrap_or(0),
        );
        println!(
            "# C7 结论输入：收敛帧 index={convergence_index} 收敛耗时≈{} 收敛时 hook 累计={convergence_hooks} motion_frames={} 报告 done={}；最终探针 dispatch/readback={}/{} 报告 present={} done={}",
            format_duration(nanos(motion_elapsed)),
            convergence_probe.motion_frames,
            convergence_probe.report_done,
            final_probe.dispatches,
            final_probe.readbacks,
            final_probe.report_present,
            final_probe.report_done,
        );
        if !failures.is_empty() {
            for failure in &failures {
                println!("FAIL C7 断言：{failure}");
            }
            return EXIT_FAILED;
        }
        println!(
            "PASS C7 真实窗口 GPU compute 轨道闭环：motion 帧 {motion_frames}、dispatch/readback {dispatches}/{readbacks}（≥ 已呈现 compute 帧 {compute_presented}）且 cpu_evaluations=0，交棒后 UI 零帧（静默 {:.0} ms 内帧 Δ=0、hook Δ={hook_delta} 仅 bench 自身收尾唤醒、合成帧 Δ={motion_delta}），flip present_count {present_counts:?} 随时间递增且终值覆盖 motion 帧，命中跟随视觉位移 {applied:?}（偏差 {deviation_frames:.1} 帧 ≤ 报告管线 {present_p95_frames:.1} 帧），done 收敛（UI 提交 {frames_during_motion} 帧后停止），publish→flip p95={}",
            QUIET_WINDOW.as_secs_f64() * 1000.0,
            format_duration(percentile(&present_latency, 0.95)),
        );
        EXIT_OK
    }
}

fn state_lock(state: &Mutex<C7>) -> MutexGuard<'_, C7> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

fn spawn_driver(
    handle: AppHandle,
    state: Arc<Mutex<C7>>,
    stop: Arc<AtomicBool>,
) -> Option<std::thread::JoinHandle<()>> {
    std::thread::Builder::new()
        .name("kytrix-c7-driver".to_owned())
        .spawn(move || {
            while !stop.load(Ordering::Acquire) {
                std::thread::sleep(OBSERVE_TICK);
                let now = Instant::now();
                let (quiet_until, done, deadline) = {
                    let current = state_lock(&state);
                    (
                        current.quiet_resume_at,
                        current.done || current.closed,
                        current.deadline,
                    )
                };
                if done {
                    return;
                }
                if quiet_until.is_some_and(|until| now < until) {
                    continue;
                }
                if now > deadline {
                    let shared = Arc::clone(&state);
                    handle.send(move |app| {
                        let mut current = state_lock(&shared);
                        current.fail(app, "C7 总超时：驱动线程强制收尾");
                    });
                    continue;
                }
                let shared = Arc::clone(&state);
                handle.send(move |app| {
                    let mut current = state_lock(&shared);
                    current.sends = current.sends.saturating_add(1);
                    current.step(app, now);
                });
            }
        })
        .ok()
}

pub(crate) fn run() -> i32 {
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            println!(
                "SKIP C7 环境不可用（tokio runtime 创建失败）：{error}；这是环境 SKIP（exit {EXIT_SKIPPED}），不是通过"
            );
            return EXIT_SKIPPED;
        }
    };
    let mut app = App::new(runtime.handle().clone());
    let size = LogicalSize::new(px(760.0), px(560.0));
    let window = match app.try_create_window(WindowOptions {
        title: SmolStr::new_static(TITLE),
        size,
        position: Some(LogicalPoint::new(px(90.0), px(90.0))),
        always_on_top: true,
        background: color(COLOR_BACKGROUND),
        ..WindowOptions::default()
    }) {
        Ok(window) => window,
        Err(error) => {
            let environment = matches!(
                error,
                EngineError::UnsupportedGpu { .. } | EngineError::WindowCreate { .. }
            );
            if environment {
                println!(
                    "SKIP C7 环境不可用（无桌面/无 GPU）：{error}；这是环境 SKIP（exit {EXIT_SKIPPED}），不是通过"
                );
                return EXIT_SKIPPED;
            }
            println!("FAIL C7 真实窗口创建失败：{error}");
            return EXIT_FAILED;
        }
    };
    let scene = mount_scene(&mut app, window);
    let dpr = app
        .window(window)
        .map_or(1.0, |state| state.device_pixel_ratio().factor());
    let completions: Arc<Mutex<Vec<AnimationEndKind>>> = Arc::new(Mutex::new(Vec::new()));
    let completion_sink = Arc::clone(&completions);
    app.on_animation_complete(move |_, event: AnimationCompletion| {
        if let Ok(mut kinds) = completion_sink.lock() {
            kinds.push(event.kind);
        }
    });
    let state = Arc::new(Mutex::new(C7::new(
        window,
        scene,
        size,
        dpr,
        Instant::now(),
    )));
    let handle = app.handle();
    let stop = Arc::new(AtomicBool::new(false));
    println!(
        "# build: perf-probe={} automation={} scene=C7_real_compute_present",
        cfg!(feature = "perf-probe"),
        cfg!(feature = "automation"),
    );
    println!(
        "# C7 口径: 真实窗口（DComp flip swapchain）+ 4 条 GPU compute 轨道（opacity α 表 / chunk translate / chunk scale / layer transform 表）；dispatch/readback/cpu_evaluations 由 perf-probe 探针读；present/flip 取 FramePresentation 的 DXGI flip present_count；UI 零帧以 FrameIndex 不变 + 静默窗口 hook 计数为证"
    );
    let driver = spawn_driver(handle, Arc::clone(&state), Arc::clone(&stop));
    let run_result = Application::new().run(app);
    stop.store(true, Ordering::Release);
    if let Some(driver) = driver {
        let _ = driver.join();
    }
    let current = state.lock().unwrap_or_else(PoisonError::into_inner);
    let code = current.report(run_result.as_ref().err());
    let kinds = completions
        .lock()
        .map(|kinds| kinds.clone())
        .unwrap_or_default();
    if !kinds.is_empty() {
        println!("# C7 动画完成事件={kinds:?}");
    }
    let finished = kinds
        .iter()
        .filter(|kind| matches!(kind, AnimationEndKind::Finished))
        .count();
    if code == EXIT_OK && finished != 4 {
        println!("FAIL C7 完成事件数量错误：Finished={finished}（期望 4，实际 {kinds:?}）");
        return EXIT_FAILED;
    }
    code
}
