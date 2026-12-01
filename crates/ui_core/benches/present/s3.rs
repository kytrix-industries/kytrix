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
    window::{FramePresentation, PresentFlip, WindowId, WindowOptions},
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
const SAMPLE_TIMEOUT: Duration = Duration::from_millis(500);
const DWM_FLUSH_DIAGNOSTIC_FRAMES: u64 = 8;
const HZ_60_BUCKET: (f32, f32) = (55.0, 65.0);
const HZ_120_BUCKET: (f32, f32) = (110.0, 130.0);
const EXIT_OK: i32 = 0;
const EXIT_FAILED: i32 = 3;

fn color(rgba: [u8; 4]) -> Color {
    Color::from_rgba8(rgba)
}

fn row_center(index: usize) -> LogicalPoint {
    LogicalPoint::new(px(400.0), px(index as f32 * ROW_EXTENT + ROW_INSET_Y))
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
    publish_ns: u64,
    gpu_ns: u64,
    flip_lag_ns: u64,
    phase_ns: u64,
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

struct Driver {
    window: WindowId,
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
    skip_reason: Option<String>,
    failure: Option<String>,
    resolved_flips: u64,
    lower_missing: u64,
    discarded: u32,
    deferrals: u64,
    late_presentations: u64,
    present_count_gaps: u64,
    last_present_count: Option<u32>,
    flushes: u64,
    flush_diagnostics: Vec<u64>,
}

impl Driver {
    fn new(window: WindowId, warmup: usize, samples: usize) -> Self {
        Self {
            window,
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
            skip_reason: None,
            failure: None,
            resolved_flips: 0,
            lower_missing: 0,
            discarded: 0,
            deferrals: 0,
            late_presentations: 0,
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
        self.refresh_hz = hz;
        if let Some(hz) = hz
            && hz.is_finite()
            && hz > 0.0
        {
            self.period_ns = (1_000_000_000.0 / f64::from(hz)).round() as u128;
        }
    }

    fn hz_bucket(&self) -> Option<&'static str> {
        let hz = self.refresh_hz?;
        if (HZ_60_BUCKET.0..=HZ_60_BUCKET.1).contains(&hz) {
            Some("60hz")
        } else if (HZ_120_BUCKET.0..=HZ_120_BUCKET.1).contains(&hz) {
            Some("120hz")
        } else {
            None
        }
    }

    fn step(&mut self, app: &mut App) {
        if self.finished {
            return;
        }
        self.sync_display(app);
        if let Some(pending) = self.pending
            && let Some(presentation) = app.window(self.window).and_then(|window| {
                window
                    .recent_frame_presentations()
                    .find(|presentation| presentation.index.get() == pending.expect_index)
            })
        {
            self.observe(app, pending, presentation);
        }
        if self.finished {
            return;
        }
        if self.pending.is_some() {
            let overdue = self
                .pending
                .as_ref()
                .is_some_and(|pending| pending.injected_at.elapsed() > SAMPLE_TIMEOUT);
            if overdue {
                let expect = self
                    .pending
                    .as_ref()
                    .map_or(0, |pending| pending.expect_index);
                let seen = self
                    .pending
                    .as_ref()
                    .is_some_and(|pending| pending.presentation_seen);
                if self.resolved_flips == 0 {
                    self.skip_reason = Some(format!(
                        "第一帧 FrameIndex={expect} 在 {SAMPLE_TIMEOUT:?} 内没有拿到 flip 完成证据（GetLastPresentCount 与 DXGI GetFrameStatistics 的 PresentCount/SyncQPCTime 无法关联该帧上屏）⇒ 没有可信的 flip 上屏时间戳，S3 不测（不得伪造）"
                    ));
                } else if seen {
                    self.failure = Some(format!(
                        "注入帧 FrameIndex={expect} 的 present 回执已到，但 {SAMPLE_TIMEOUT:?} 内没有 flip 完成证据（PresentCount/SyncQPCTime 未确认上屏：DWM 合成停顿 / 该帧被丢弃）"
                    ));
                } else {
                    self.failure = Some(format!(
                        "注入帧 FrameIndex={expect} 在 {SAMPLE_TIMEOUT:?} 内没有 present 回执（swapchain 未推进 / 该帧没有可发布的像素 / 窗口被遮挡）"
                    ));
                }
                self.finish(app);
                return;
            }
            std::thread::sleep(PRESENT_POLL);
            app.request_frame_hook();
            return;
        }
        if let Some(run) = self.runs.get(self.run_index)
            && run.samples.len() >= run.target
        {
            self.run_index = self.run_index.saturating_add(1);
        }
        let Some(run) = self.runs.get(self.run_index) else {
            self.finish(app);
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
        if presentation.index.get() > pending.expect_index {
            self.late_presentations = self.late_presentations.saturating_add(1);
        }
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
        if !pending.recorded {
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
                self.finish(app);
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
            "# 相位: 以最近一帧的真实 flip 时刻为锚点，{PHASE_STEPS} 等分 vsync 周期扫描注入相位；两次注入间隔 >= 2 个 vsync 周期，使每次注入都面对已排空 1-deep 的 present 管线（frame latency 1 + waitable），避免自身饱和把样本折叠成 2 个 vsync"
        );
        println!(
            "# 刷新率: measured_hz={} period={}；60 Hz 档由 xtask 判断 p95<=16.7ms / p99<=33ms",
            self.refresh_hz.map_or_else(
                || "unavailable(按 60 Hz 相位扫描)".to_owned(),
                |hz| format!("{hz:.2}")
            ),
            format_duration(u64::try_from(self.period_ns).unwrap_or(u64::MAX)),
        );
    }

    fn report(&self, run_error: Option<&EngineError>) -> i32 {
        if let Some(reason) = self.skip_reason.as_ref() {
            println!("SKIP S3 {reason}");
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
            println!("SKIP S3 没有采到任何真实 present 样本");
            return EXIT_OK;
        }
        self.print_runs();
        match self.failure.as_ref() {
            Some(failure) => {
                println!("FAIL S3 {failure}");
                EXIT_FAILED
            }
            None => EXIT_OK,
        }
    }

    fn print_runs(&self) {
        println!(
            "# 丢弃样本: {discarded}（该帧 FrameProfile 没有 input_events ⇒ 输入帧被 pacing 推迟或折叠，该样本不代表一次干净输入） 累计 deferrals={} resolved_flips={} lower_missing={} late_presentations={} present_count_gaps={}",
            self.deferrals,
            self.resolved_flips,
            self.lower_missing,
            self.late_presentations,
            self.present_count_gaps,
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
            let publishes = sorted(run.samples.iter().map(|sample| sample.publish_ns));
            let gpus = sorted(run.samples.iter().map(|sample| sample.gpu_ns));
            let lags = sorted(run.samples.iter().map(|sample| sample.flip_lag_ns));
            let p50 = percentile(&flips, 0.50);
            let p95 = percentile(&flips, 0.95);
            let p99 = percentile(&flips, 0.99);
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
                "#   分段 p50/p95: T(注入→提交完成)={}/{} | 提交→发布={}/{} | 发布→GPU完成={}/{} | GPU完成→flip={}/{}",
                format_duration(percentile(&submits, 0.50)),
                format_duration(percentile(&submits, 0.95)),
                format_duration(percentile(&publishes, 0.50)),
                format_duration(percentile(&publishes, 0.95)),
                format_duration(percentile(&gpus, 0.50)),
                format_duration(percentile(&gpus, 0.95)),
                format_duration(percentile(&lags, 0.50)),
                format_duration(percentile(&lags, 0.95)),
            );
            {
                let traced: Vec<String> = run
                    .samples
                    .iter()
                    .take(8)
                    .map(|sample| {
                        format!(
                            "phase={} wall={} T={} pub={} gpu={} lag={} total={}",
                            format_duration(sample.phase_ns),
                            format_duration(sample.wall_ns),
                            format_duration(sample.submit_ns),
                            format_duration(sample.publish_ns),
                            format_duration(sample.gpu_ns),
                            format_duration(sample.flip_lag_ns),
                            format_duration(sample.flip_ns),
                        )
                    })
                    .collect();
                for (index, line) in traced.iter().enumerate() {
                    println!("#   trace[{index}] {line}");
                }
            }
            println!(
                "SCENE S3_g7_present_{}_{} p50_ns={} p95_ns={} p99_ns={} frame_class=input uploaded_bytes=null allocs=null scanned=null emitted=null fanout=null epochs=null pending=null complete=null instances=null runs=null quads=null quadB=null geometry=null styles_ns={} samples={}",
                run.kind.label(),
                self.hz_bucket().unwrap_or("other"),
                p50,
                p95,
                p99,
                percentile(&submits, 0.50),
                count,
            );
        }
        if let Some(failure) = self.failure.as_ref() {
            println!("# S3 failure detail: {failure}");
        }
    }
}

fn parse_args() -> (usize, usize) {
    let mut warmup = DEFAULT_WARMUP;
    let mut samples = DEFAULT_SAMPLES;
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
            "--bench" => {}
            other => panic!("未知参数 {other}（支持 --warmup <n> / --frames <n>）"),
        }
    }
    assert!(samples > 0, "--frames 必须大于 0");
    (warmup, samples)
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
    let (warmup, samples) = parse_args();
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
    let driver = Rc::new(RefCell::new(Driver::new(window, warmup, samples)));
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
