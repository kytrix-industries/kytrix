#[cfg(feature = "test-support")]
compile_error!("bench 不得带 test-support");

use std::{hint::black_box, time::Instant};

use smol_str::{SmolStr, format_smolstr};
use ui_core::{
    app::App,
    event::{InputEvent, Modifiers, PointerButton},
    interaction::{VirtualList, VirtualListConfig},
    math::{LogicalPoint, LogicalSize, px},
    node::{builder::NodeBuilder, id::NodeId, tree::NodeTree},
    paint::{
        color::Color,
        style::{Clip, PaintSpec, StylePatch},
        style_builder::StyleBuilder,
    },
    perf::profile::{FrameClass, FrameProfile},
    text::{TextStylePatch, TextWrap},
    window::{FrameOutcome, WindowId, WindowOptions},
};

const VIEWPORT: LogicalSize = LogicalSize::new(px(800.0), px(600.0));
const SELECTOR_ITEMS: usize = 10_000;
const ROW_EXTENT: f32 = 30.0;
const ROW_INSET_Y: f32 = 15.0;
const INPUT_WARMUP: usize = 64;
const INPUT_FRAMES: usize = 1_024;
const S3B_60HZ_P95_NS: f64 = 800_000.0;

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("bench runtime")
}

fn color(rgba: [u8; 4]) -> Color {
    Color::from_rgba8(rgba)
}

fn text_style(size: f32) -> TextStylePatch {
    TextStylePatch::new(px(size)).with_wrap(TextWrap::NoWrap)
}

fn row_center(index: usize) -> LogicalPoint {
    LogicalPoint::new(px(400.0), px(index as f32 * ROW_EXTENT + ROW_INSET_Y))
}

struct Fixture {
    app: App,
    window: WindowId,
}

impl Fixture {
    fn new(handle: &tokio::runtime::Handle) -> Self {
        let mut app = App::new(handle.clone());
        let window = app.create_window(WindowOptions {
            title: SmolStr::new_static("input-latency"),
            size: VIEWPORT,
            ..WindowOptions::default()
        });
        Self { app, window }
    }

    fn root(&self) -> NodeId {
        self.app.window(self.window).expect("window").tree().root()
    }

    fn tree_mut(&mut self) -> &mut NodeTree {
        self.app.window_mut(self.window).expect("window").tree_mut()
    }

    fn frame(&mut self) -> FrameOutcome {
        self.app
            .frame(self.window)
            .expect("窗口存在")
            .expect("帧成功")
    }

    fn profile(&self) -> FrameProfile {
        *self
            .app
            .window(self.window)
            .and_then(ui_core::window::Window::frame_profile)
            .expect("帧必须产出 FrameProfile")
    }
}

fn mount_selector(fixture: &mut Fixture) -> VirtualList {
    let root = fixture.root();
    let mut style = StyleBuilder::new()
        .size(VIEWPORT.width, VIEWPORT.height)
        .relative()
        .build();
    style.clip = Clip::Bounds;
    let container = NodeBuilder::boxed()
        .style(style)
        .build(fixture.tree_mut(), root)
        .expect("selector container");
    let list = fixture
        .app
        .make_virtual_list(
            fixture.window,
            container,
            VirtualListConfig {
                extent: px(ROW_EXTENT),
                extents: None,
                overscan: 2,
                content_width: None,
            },
        )
        .expect("selector virtual list");
    fixture
        .app
        .set_virtual_items(&list, SELECTOR_ITEMS, |index| {
            NodeBuilder::text(format_smolstr!("instrument {index}"), text_style(12.0))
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

fn percentile(sorted: &[u64], fraction: f64) -> u64 {
    let Some(last) = sorted.len().checked_sub(1) else {
        return 0;
    };
    let rank = (fraction * sorted.len() as f64).ceil() as usize;
    sorted[rank.clamp(1, last + 1) - 1]
}

fn nanos(duration: std::time::Duration) -> u64 {
    u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX)
}

#[derive(Clone, Copy, Debug, Default)]
struct SegmentSums {
    dispatch_ns: u64,
    action_ns: u64,
    pre_ns: u64,
    styles_ns: u64,
    text_ns: u64,
    layout_ns: u64,
    paint_ns: u64,
    order_ns: u64,
    delta_ns: u64,
    absorb_ns: u64,
    encode_ns: u64,
    commit_ns: u64,
    total_ns: u64,
}

impl SegmentSums {
    fn add(&mut self, profile: &FrameProfile) {
        self.dispatch_ns = self.dispatch_ns.saturating_add(profile.input_dispatch_ns);
        self.action_ns = self.action_ns.saturating_add(profile.input_action_ns);
        self.pre_ns = self.pre_ns.saturating_add(profile.pre_ns);
        self.styles_ns = self.styles_ns.saturating_add(profile.styles_ns);
        self.text_ns = self.text_ns.saturating_add(profile.text_ns);
        self.layout_ns = self.layout_ns.saturating_add(profile.layout_ns);
        self.paint_ns = self.paint_ns.saturating_add(profile.paint_ns);
        self.order_ns = self.order_ns.saturating_add(profile.order_ns);
        self.delta_ns = self.delta_ns.saturating_add(profile.delta_ns);
        self.absorb_ns = self.absorb_ns.saturating_add(profile.absorb_ns);
        self.encode_ns = self.encode_ns.saturating_add(profile.encode_ns);
        self.commit_ns = self.commit_ns.saturating_add(profile.commit_ns);
        self.total_ns = self.total_ns.saturating_add(profile.total_ns);
    }

    fn build_ns(&self) -> u64 {
        self.styles_ns
            + self.text_ns
            + self.layout_ns
            + self.paint_ns
            + self.delta_ns
            + self.absorb_ns
            + self.encode_ns
    }
}

struct InputRun {
    label: &'static str,
    values: Vec<u64>,
    actions: Vec<u64>,
    wall: Vec<u64>,
    segments: SegmentSums,
    events: u64,
    frames: u64,
    max_ns: u64,
    mounted: usize,
}

impl InputRun {
    fn new(label: &'static str, capacity: usize, mounted: usize) -> Self {
        Self {
            label,
            values: Vec::with_capacity(capacity),
            actions: Vec::with_capacity(capacity),
            wall: Vec::with_capacity(capacity),
            segments: SegmentSums::default(),
            events: 0,
            frames: 0,
            max_ns: 0,
            mounted,
        }
    }

    fn sorted(&self) -> Vec<u64> {
        let mut sorted = self.values.clone();
        sorted.sort_unstable();
        sorted
    }

    fn sorted_actions(&self) -> Vec<u64> {
        let mut sorted = self.actions.clone();
        sorted.sort_unstable();
        sorted
    }

    fn sorted_wall(&self) -> Vec<u64> {
        let mut sorted = self.wall.clone();
        sorted.sort_unstable();
        sorted
    }

    fn mean(&self, value: u64) -> String {
        let divisor = self.frames.max(1) as f64;
        format_double(value as f64 / divisor / 1e3)
    }

    fn print(&self) {
        let sorted = self.sorted();
        let actions = self.sorted_actions();
        let wall = self.sorted_wall();
        let p50 = percentile(&sorted, 0.50);
        let p95 = percentile(&sorted, 0.95);
        let p99 = percentile(&sorted, 0.99);
        let action_p95 = percentile(&actions, 0.95);
        let mean_t = (self.segments.dispatch_ns + self.segments.build_ns()) / self.frames.max(1);
        let verdict = if (p95 as f64) <= S3B_60HZ_P95_NS {
            "PASS"
        } else {
            "FAIL"
        };
        println!(
            "{} n={} events={} mounted={} T: p50={} p95={} p99={} max={} mean={} | application(handler+focus repair): p50={} p95={} | wall(inject+frame): p50={} p95={} | T 参考门槛 p95<={} {}",
            self.label,
            self.frames,
            self.events,
            self.mounted,
            format_duration(p50),
            format_duration(p95),
            format_duration(p99),
            format_duration(self.max_ns),
            format_duration(mean_t),
            format_duration(percentile(&actions, 0.50)),
            format_duration(action_p95),
            format_duration(percentile(&wall, 0.50)),
            format_duration(percentile(&wall, 0.95)),
            format_duration(S3B_60HZ_P95_NS as u64),
            verdict,
        );
        println!(
            "   分项均值: dispatch={} application={} styles={} text={} layout={} paint={} order={} delta={} absorb={} encode={} | 帧外: pre={} commit={} total={}",
            self.mean(self.segments.dispatch_ns),
            self.mean(self.segments.action_ns),
            self.mean(self.segments.styles_ns),
            self.mean(self.segments.text_ns),
            self.mean(self.segments.layout_ns),
            self.mean(self.segments.paint_ns),
            self.mean(self.segments.order_ns),
            self.mean(self.segments.delta_ns),
            self.mean(self.segments.absorb_ns),
            self.mean(self.segments.encode_ns),
            self.mean(self.segments.pre_ns),
            self.mean(self.segments.commit_ns),
            self.mean(self.segments.total_ns),
        );
        println!(
            "SCENE {} p50_ns={} p95_ns={} p99_ns={} frame_class=input uploaded_bytes=null allocs=null scanned=null emitted=null fanout=null epochs=null pending=null complete=null instances=null runs=null quads=null quadB=null geometry=null styles_ns={} samples={} input_submit_ns={} input_action_ns={}",
            self.label,
            p50,
            p95,
            p99,
            self.segments.styles_ns / self.frames.max(1),
            self.frames,
            p95,
            action_p95,
        );
    }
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

fn format_double(value: f64) -> String {
    format!("{value:.2}us")
}

fn assert_input_frame(profile: &FrameProfile, index: FrameOutcome, expected: u32) {
    let FrameOutcome::Committed(index) = index else {
        panic!("注入的输入必须提交一帧");
    };
    assert_eq!(
        index.get(),
        expected,
        "每次注入必须只提交一帧（不构造中间帧）"
    );
    assert_eq!(
        profile.frame_class,
        FrameClass::Input,
        "注入的输入事件必须把该帧归类为 Input: {profile:?}"
    );
    assert!(profile.input_events > 0, "输入帧必须记录 latch 到的事件数");
    assert!(profile.input_submit_ns > 0, "输入帧的 T 必须非零");
    assert_eq!(
        profile.input_submit_ns,
        profile.input_dispatch_ns
            + profile.styles_ns
            + profile.text_ns
            + profile.layout_ns
            + profile.paint_ns
            + profile.delta_ns
            + profile.absorb_ns
            + profile.encode_ns,
        "T 只能由 dispatch + 帧构建段组成，不得重复计入 pre/commit/nested 段"
    );
    assert!(profile.submit_ns == 0, "S3b 不含 GPU 提交");
    assert!(profile.compose_ns == 0, "S3b 不含合成线程发布");
    assert!(profile.present_cpu_ns.is_none(), "S3b 不含 present");
    assert!(profile.gpu_ns.is_none(), "S3b 不含 GPU 时间");
    assert!(
        profile.draw_calls.is_none(),
        "bench 不带 renderer，不得有绘制提交"
    );
    assert!(profile.upload_cpu_ns.is_none(), "S3b 不含上传");
}

fn measure_input_frames(
    fixture: &mut Fixture,
    warmup: usize,
    frames: usize,
    mut run: InputRun,
    mut inject: impl FnMut(&mut Fixture, usize),
) -> InputRun {
    let window = fixture.window;
    let mut expected = fixture
        .app
        .frame_index(window)
        .unwrap_or_default()
        .get()
        .saturating_add(1);
    for round in 0..warmup + frames {
        let started = Instant::now();
        inject(fixture, round);
        let outcome = fixture.frame();
        let wall = nanos(started.elapsed());
        let profile = fixture.profile();
        if round < warmup {
            let FrameOutcome::Committed(index) = outcome else {
                panic!("warmup 帧必须提交");
            };
            expected = index.get().saturating_add(1);
            continue;
        }
        assert_input_frame(&profile, outcome, expected);
        expected = expected.saturating_add(1);
        run.values.push(profile.input_submit_ns);
        run.actions.push(profile.input_action_ns);
        run.wall.push(wall);
        run.segments.add(&profile);
        run.events = run.events.saturating_add(u64::from(profile.input_events));
        run.max_ns = run.max_ns.max(profile.input_submit_ns);
        run.frames = run.frames.saturating_add(1);
    }
    run
}

fn late_latch_batch(fixture: &mut Fixture) -> u64 {
    let first = row_center(0);
    let second = row_center(1);
    for position in [first, second, first, second] {
        black_box(fixture.app.inject_input(
            fixture.window,
            InputEvent::pointer_move(position, Modifiers::empty()),
        ));
    }
    let before = fixture.app.frame_index(fixture.window).unwrap_or_default();
    let outcome = fixture.frame();
    let FrameOutcome::Committed(index) = outcome else {
        panic!("同泵多次 pointer move 必须提交一帧");
    };
    assert_eq!(
        index.get(),
        before.get() + 1,
        "同一泵内多次 move 只允许构建 1 帧"
    );
    let profile = fixture.profile();
    assert_eq!(profile.frame_class, FrameClass::Input);
    assert_eq!(
        profile.input_events, 4,
        "四次 move 的 dispatch 都要计入同一帧"
    );
    u64::from(profile.input_events)
}

fn parse_args() -> (usize, usize) {
    let mut warmup = INPUT_WARMUP;
    let mut frames = INPUT_FRAMES;
    let mut args = std::env::args().skip(1);
    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--warmup" => {
                warmup = args
                    .next()
                    .and_then(|value| value.parse().ok())
                    .expect("--warmup 需要一个帧数");
            }
            "--frames" => {
                frames = args
                    .next()
                    .and_then(|value| value.parse().ok())
                    .expect("--frames 需要一个帧数");
            }
            "--bench" => {}
            other => panic!("未知参数 {other}（支持 --warmup <n> / --frames <n>）"),
        }
    }
    assert!(frames > 0, "--frames 必须大于 0");
    (warmup, frames)
}

fn main() {
    let (warmup, frames) = parse_args();
    let runtime = runtime();
    let handle = runtime.handle().clone();
    let mut fixture = Fixture::new(&handle);
    let list = mount_selector(&mut fixture);
    fixture.frame();
    fixture.frame();
    let mounted = fixture
        .app
        .virtual_list_state(&list)
        .map_or(0, |state| state.mounted);
    println!(
        "# build: perf-probe={} automation={} scene=G7 selector 10k 行（挂载 {mounted}）无 renderer ⇒ 不 present、不碰 GPU",
        cfg!(feature = "perf-probe"),
        cfg!(feature = "automation"),
    );
    println!(
        "# 口径: T = FrameProfile.input_submit_ns = input_dispatch_ns + styles/text/layout/paint/delta/absorb/encode；应用逻辑（action 回调 + dispatch 内 focus repair）单独记 input_action_ns，不进 T；不含 pre（帧前导）/commit（compose+submit）/present/GPU；本 bench 无 renderer/不 present，只是 T 的分项构成探针（S3b 结论门禁取真实 S3 行的 input_submit_ns）；warmup={warmup} frames={frames}",
    );
    let first = row_center(0);
    let second = row_center(1);
    let mut toggle = 0usize;
    let moves = measure_input_frames(
        &mut fixture,
        warmup,
        frames,
        InputRun::new("S3b_g7_selector_pointer_move", frames, mounted),
        |fixture, _| {
            toggle += 1;
            let position = if toggle.is_multiple_of(2) {
                first
            } else {
                second
            };
            black_box(fixture.app.inject_input(
                fixture.window,
                InputEvent::pointer_move(position, Modifiers::empty()),
            ));
        },
    );
    moves.print();
    let mut pressed = false;
    let clicks = measure_input_frames(
        &mut fixture,
        warmup,
        frames,
        InputRun::new("S3b_g7_selector_pointer_click", frames, mounted),
        |fixture, _| {
            pressed = !pressed;
            let event = if pressed {
                InputEvent::pointer_down(first, PointerButton::Primary, Modifiers::empty())
            } else {
                InputEvent::pointer_up(first, PointerButton::Primary, Modifiers::empty())
            };
            black_box(fixture.app.inject_input(fixture.window, event));
        },
    );
    clicks.print();
    let latched = late_latch_batch(&mut fixture);
    println!(
        "late_latch: 同一泵 4 次 pointer move ⇒ 1 帧、input_events={latched}、采样位置=最后位置"
    );
}
