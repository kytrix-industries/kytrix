#[cfg(feature = "test-support")]
compile_error!("bench 不得带 test-support");

mod common;

use std::{hint::black_box, time::Instant};

use common::{
    alloc,
    fixture::{Fixture, VIEWPORT, mount_boxes, runtime},
    harness::{FrameMetrics, Meter, Reporter, Samples, capture_profile, nanos, profile_metrics},
};
use smol_str::{SmolStr, format_smolstr};
use ui_core::{
    app::App,
    math::{LogicalRect, px},
    node::builder::NodeBuilder,
    text::{TextDiagnostic, TextStylePatch, TextWrap},
    window::{WindowId, WindowOptions},
};

#[global_allocator]
static ALLOCATOR: alloc::BenchAllocator = alloc::BenchAllocator::new();

const S1_BOXES: usize = 1_800;
const S1_TEXTS: usize = 200;

fn rect(x: f32, y: f32, width: f32, height: f32) -> LogicalRect {
    LogicalRect::new(px(x), px(y), px(width), px(height))
}

fn mount_s1_page(fixture: &mut Fixture) -> (usize, usize) {
    let boxes = mount_boxes(fixture, S1_BOXES).len();
    let root = fixture.root();
    let tree = fixture.tree_mut();
    let mut glyph_proxy = 0usize;
    for row in 0..S1_TEXTS {
        let content = format_smolstr!("row {row} value 1,234.56");
        glyph_proxy += content.chars().count();
        NodeBuilder::text(
            content,
            TextStylePatch::new(px(2.0)).with_wrap(TextWrap::NoWrap),
        )
        .layout_override(rect(4.0, row as f32 * 3.0, 700.0, 1.5))
        .build(tree, root)
        .expect("s1 text");
    }
    (boxes + S1_TEXTS, glyph_proxy)
}

fn warm_fixture(handle: &tokio::runtime::Handle) -> Fixture {
    let mut fixture = Fixture::new(handle, VIEWPORT);
    let root = fixture.root();
    NodeBuilder::text(
        SmolStr::new_static("warmup text 0123"),
        TextStylePatch::new(px(11.0)).with_wrap(TextWrap::NoWrap),
    )
    .layout_override(rect(0.0, 0.0, 200.0, 16.0))
    .build(fixture.tree_mut(), root)
    .expect("warm text");
    fixture.frames(3);
    fixture
}

fn single_sample(ns: u64) -> Samples {
    let mut samples = Samples::with_capacity(1);
    samples.add_ns(ns);
    samples
}

fn s1_first_frame(handle: &tokio::runtime::Handle, reporter: &mut Reporter) {
    let mut samples = Samples::with_capacity(40);
    let mut note = String::new();
    let mut metrics = FrameMetrics::default();
    let mut alloc_calls = 0u64;
    let mut alloc_bytes = 0u64;
    for index in 0..48usize {
        let mut fixture = warm_fixture(handle);
        let before = alloc::snapshot();
        let started = Instant::now();
        let nodes = mount_s1_page(&mut fixture);
        black_box(nodes);
        fixture.tag_bulk();
        fixture.frame();
        let elapsed = nanos(started.elapsed());
        let after = alloc::snapshot();
        if index >= 8 {
            samples.add_ns(elapsed);
            metrics = profile_metrics(&fixture);
            note = capture_profile(&fixture);
            if let (Some(before), Some(after)) = (before, after) {
                let delta = after.delta(before);
                alloc_calls = alloc_calls.saturating_add(delta.alloc_calls);
                alloc_bytes = alloc_bytes.saturating_add(delta.alloc_bytes);
            }
        }
    }
    samples.set_allocs(alloc_calls / 40, alloc_bytes / 40);
    reporter.add_frame(
        "S1_mount_to_commit_2k",
        &samples,
        metrics,
        &format!(
            "warm engine：{S1_BOXES} box + {S1_TEXTS} text = {} 节点，mount→首帧 CPU 提交（不含设备创建/vsync）; {note}",
            S1_BOXES + S1_TEXTS
        ),
    );

    let mut fixture = warm_fixture(handle);
    let started = Instant::now();
    let (nodes, glyph_proxy) = mount_s1_page(&mut fixture);
    let refresh = fixture.app.refresh_text(fixture.window);
    let layout = fixture.app.layout_text(fixture.window);
    fixture.frame();
    let elapsed = nanos(started.elapsed());
    let shaped = refresh
        .and_then(Result::ok)
        .map_or(0, |report| report.shaped);
    let (rasterized, skipped) = layout
        .and_then(Result::ok)
        .map_or((0, 0), |report| (report.rasterized, report.skipped_glyphs));
    let missing_glyphs = fixture
        .app
        .text_diagnostics()
        .iter()
        .filter(|diagnostic| matches!(diagnostic, TextDiagnostic::MissingGlyph { .. }))
        .count();
    reporter.add_frame(
        "S1_instrumented_first_frame",
        &single_sample(elapsed),
        profile_metrics(&fixture),
        &format!(
            "显式 refresh_text+layout_text+frame（单次观测，非计时口径）：nodes={nodes} shaped={shaped} rasterized={rasterized} skipped_glyphs={skipped} missing_glyphs={missing_glyphs} total_glyphs={glyph_proxy}（total_glyphs 是字符数近似，不是真实字形数：`App::texts` 属 automation feature，P0 bench 构建不可用；精确字形计数属 P2a 的 glyph_cache 统计）"
        ),
    );

    let idle = Meter::new().measure(|| fixture.frame());
    reporter.add_frame(
        "S1_steady_idle_round_2k",
        &idle,
        profile_metrics(&fixture),
        "S1 页面填满后的空闲整轮（needs_frame 早退；与 §4.5 的 idle 口径一致）",
    );
}

fn s1_segments(handle: &tokio::runtime::Handle, reporter: &mut Reporter) {
    let mut fixture = warm_fixture(handle);
    let mount = {
        let started = Instant::now();
        let nodes = mount_s1_page(&mut fixture);
        black_box(nodes);
        nanos(started.elapsed())
    };
    let commit = {
        let started = Instant::now();
        fixture.tag_bulk();
        fixture.frame();
        nanos(started.elapsed())
    };
    let mut samples = Samples::with_capacity(2);
    samples.add_ns(mount);
    samples.add_ns(commit);
    reporter.add_frame(
        "S1_segments_mount_then_commit",
        &samples,
        FrameMetrics::default(),
        &format!(
            "两样本分列：第 1 个=纯 mount，第 2 个=纯首帧提交（n=2，仅作分段定位）; {}",
            capture_profile(&fixture)
        ),
    );
}

fn window_creation(handle: &tokio::runtime::Handle, reporter: &mut Reporter) {
    let mut created = Samples::with_capacity(40);
    for index in 0..48usize {
        let mut app = App::new(handle.clone());
        let started = Instant::now();
        let window: WindowId = app.create_window(WindowOptions {
            title: SmolStr::new_static("first-frame-bench"),
            size: VIEWPORT,
            ..WindowOptions::default()
        });
        let elapsed = nanos(started.elapsed());
        if index >= 8 {
            created.add_ns(elapsed);
        }
        black_box(window);
    }
    reporter.add_frame(
        "first_frame_window_create",
        &created,
        FrameMetrics::default(),
        "每窗口 CPU 侧创建（App::create_window，无 OS 窗口/无 GPU 资源）",
    );

    let mut renderer = Samples::with_capacity(16);
    let mut failure = None;
    for index in 0..13usize {
        let mut fixture = Fixture::new(handle, VIEWPORT);
        let started = Instant::now();
        let enabled = fixture
            .app
            .window_mut(fixture.window)
            .expect("window")
            .enable_offscreen_renderer();
        let elapsed = nanos(started.elapsed());
        match enabled {
            Ok(()) => {
                if index >= 1 {
                    renderer.add_ns(elapsed);
                }
            }
            Err(error) => {
                failure = Some(format!("{error}"));
                break;
            }
        }
    }
    if renderer.summary().samples > 0 {
        reporter.add_frame("first_frame_window_resources", &renderer, FrameMetrics::default(), "每窗口 GPU 资源创建（离屏 D3D12 设备/persist/池；首个样本是进程内设备初始化，已跳过、不计入；真实 WindowResources 状态机属 P6a W2a）", );
    } else {
        println!(
            "# skipped first_frame_window_resources: 离屏渲染器创建不可用（本机/环境限制，无数据，不是 0）：{}",
            failure.unwrap_or_else(|| "unknown".to_owned())
        );
    }
}

fn main() {
    let runtime = runtime();
    let handle = runtime.handle().clone();
    let mut reporter = Reporter::new();

    s1_first_frame(&handle, &mut reporter);
    s1_segments(&handle, &mut reporter);
    window_creation(&handle, &mut reporter);

    if reporter.is_empty() {
        eprintln!("first_frame: 没有产出任何 SCENE 行（不静默通过）");
        std::process::exit(3);
    }
    reporter.print();
}
