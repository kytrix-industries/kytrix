#[cfg(feature = "test-support")]
compile_error!("bench 不得带 test-support");

mod common;

use std::hint::black_box;
#[cfg(feature = "fake-second-window")]
use std::time::Instant;

#[cfg(feature = "fake-second-window")]
use common::harness::FrameMetrics;
#[cfg(feature = "fake-second-window")]
use common::harness::nanos;
use common::{
    alloc,
    fixture::{Fixture, VIEWPORT, mount_boxes, runtime},
    harness::{Meter, Reporter, capture_profile, profile_metrics},
};
#[cfg(feature = "fake-second-window")]
use ui_core::{
    app::App,
    window::{WindowId, WindowOptions},
};
use ui_core::{
    math::{LogicalRect, px},
    node::{builder::NodeBuilder, signal::Signal},
    paint::{color::Color, style::StylePatch},
};

#[global_allocator]
static ALLOCATOR: alloc::BenchAllocator = alloc::BenchAllocator::new();

fn color(rgba: [u8; 4]) -> Color {
    Color::from_rgba8(rgba)
}

fn mount_bound_tint(fixture: &mut Fixture, count: usize) -> Signal<u8> {
    let value = fixture.app.signal(0u8);
    let root = fixture.root();
    let tree = fixture.tree_mut();
    for index in 0..count {
        let x = (index % 8) as f32 * 96.0;
        let y = (index / 8) as f32 * 32.0;
        let source = value;
        NodeBuilder::boxed()
            .layout_override(LogicalRect::new(px(x), px(y), px(90.0), px(28.0)))
            .bind_style(move |cx| {
                let level = *cx.read(&source);
                StylePatch {
                    background: Some(color([level, 0x40, 0x80, 0xFF])),
                    ..StylePatch::default()
                }
            })
            .build(tree, root)
            .expect("bound tint");
    }
    value
}

#[cfg(feature = "fake-second-window")]
fn mount_into(app: &mut App, window: WindowId, count: usize) {
    let root = app.window(window).expect("window").tree().root();
    let tree = app.window_mut(window).expect("window").tree_mut();
    for index in 0..count {
        let x = (index % 8) as f32 * 96.0;
        let y = (index / 8) as f32 * 32.0;
        NodeBuilder::boxed()
            .layout_override(LogicalRect::new(px(x), px(y), px(90.0), px(28.0)))
            .paint(ui_core::paint::style::PaintSpec {
                background: color([0x00, 0x91, 0xFF, 0xFF]),
                ..ui_core::paint::style::PaintSpec::default()
            })
            .build(tree, root)
            .expect("window content");
    }
}

fn single_window(handle: &tokio::runtime::Handle, reporter: &mut Reporter) {
    let mut fixture = Fixture::new(handle, VIEWPORT);
    let _ = mount_boxes(&mut fixture, 10_000);
    fixture.frames(2);
    let full = Meter::new().measure(|| {
        fixture.tag_bulk();
        fixture.app.request_repaint(fixture.window).expect("window");
        fixture.frame();
    });
    reporter.add_frame(
        "W0_window_a_full_frame",
        &full,
        profile_metrics(&fixture),
        &format!("单窗口脚手架：10k 节点整帧; {}", capture_profile(&fixture)),
    );

    let mut incremental = Fixture::new(handle, VIEWPORT);
    let _ = mount_boxes(&mut incremental, 9_999);
    let value = mount_bound_tint(&mut incremental, 1);
    incremental.frames(2);
    let mut toggle = 0u8;
    let samples = Meter::new().measure(|| {
        toggle = toggle.wrapping_add(1);
        incremental.app.write(&value, toggle);
        incremental.frame();
        black_box(toggle);
    });
    reporter.add_frame(
        "W0_window_a_incremental_frame",
        &samples,
        profile_metrics(&incremental),
        &format!(
            "单窗口脚手架：增量帧（1 脏节点）; {}",
            capture_profile(&incremental)
        ),
    );

    let idle = Meter::new().measure(|| incremental.frame());
    reporter.add_frame(
        "W0_window_a_idle_round",
        &idle,
        profile_metrics(&incremental),
        "单窗口脚手架：空闲 `app.frame()`（needs_frame 全 false 的早退成本）",
    );
}

#[cfg(feature = "fake-second-window")]
fn fake_second_window(handle: &tokio::runtime::Handle, reporter: &mut Reporter) {
    let mut fixture = Fixture::new(handle, VIEWPORT);
    let _ = mount_boxes(&mut fixture, 10_000);
    let window_a = fixture.window;
    let second: WindowId = fixture.app.create_window(WindowOptions {
        title: smol_str::SmolStr::new_static("bench-second"),
        size: VIEWPORT,
        ..WindowOptions::default()
    });
    let started = Instant::now();
    mount_into(&mut fixture.app, second, 1_000);
    let b_mount = nanos(started.elapsed());
    black_box(b_mount);
    fixture.frames(2);

    let a_frame = Meter::new().measure(|| {
        fixture.tag_bulk();
        fixture.app.request_repaint(window_a).expect("window a");
        fixture.frame();
    });
    reporter.add_frame(
        "W0_window_a_frame_with_second",
        &a_frame,
        profile_metrics(&fixture),
        &format!(
            "双窗口数据面：A（10k）整帧，B 同时存在; {}",
            capture_profile(&fixture)
        ),
    );

    let b_full = Meter::new().measure(|| {
        fixture.app.request_repaint(second).expect("window b");
        let _ = fixture.app.frame(second);
    });
    reporter.add_frame(
        "W0_window_b_full_frame",
        &b_full,
        FrameMetrics::from_profile(common::harness::profile_for(&fixture.app, second).as_ref()),
        "双窗口数据面：B（1k）整帧（profile 见下方 data-plane 行）",
    );

    let mut rounds = 0usize;
    let both = Meter::new().measure(|| {
        rounds += 1;
        fixture.app.request_repaint(window_a).expect("window a");
        let _ = fixture.app.frame(window_a);
        fixture.app.request_repaint(second).expect("window b");
        let _ = fixture.app.frame(second);
        black_box(rounds);
    });
    reporter.add_frame(
        "W0_both_windows_round",
        &both,
        FrameMetrics::default(),
        "双窗口数据面：一回合 = A 帧 + B 帧（UI 合计下界；真 W1b 4 窗口合计算 P6a）",
    );

    fixture.app.request_repaint(window_a).expect("window a");
    let _ = fixture.app.frame(window_a);
    fixture.app.request_repaint(second).expect("window b");
    let _ = fixture.app.frame(second);
    println!(
        "# data-plane window={} damage=n/a palette=n/a report={}",
        window_a.to_bits(),
        profile_of(&fixture.app, window_a)
    );
    println!(
        "# data-plane window={} damage=n/a palette=n/a report={}",
        second.to_bits(),
        profile_of(&fixture.app, second)
    );
    println!(
        "# fake-second-window：damage/palette 分列在 P0 无公开观测面（damage 读口 pub(crate)、palette 属 P3b）；W1/W1b-W4 完整场景留 P6a"
    );

    #[cfg(feature = "perf-probe")]
    fn profile_of(app: &App, window: WindowId) -> String {
        common::harness::profile_for(app, window).map_or_else(
            || "n/a（无帧）".to_owned(),
            |profile| common::harness::format_profile(&profile),
        )
    }

    #[cfg(not(feature = "perf-probe"))]
    fn profile_of(_app: &App, _window: WindowId) -> String {
        "unavailable (build without perf-probe)".to_owned()
    }
}

#[cfg(not(feature = "fake-second-window"))]
fn fake_second_window(_handle: &tokio::runtime::Handle, _reporter: &mut Reporter) {
    println!(
        "# fake-second-window: disabled（单窗口脚手架；开启该 feature 才建第二个窗口的数据面占位）"
    );
}

fn main() {
    let runtime = runtime();
    let handle = runtime.handle().clone();
    let mut reporter = Reporter::new();

    single_window(&handle, &mut reporter);
    fake_second_window(&handle, &mut reporter);

    if reporter.is_empty() {
        eprintln!("window_bench: 没有产出任何 SCENE 行（不静默通过）");
        std::process::exit(3);
    }
    reporter.print();
}
