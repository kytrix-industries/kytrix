#[cfg(feature = "test-support")]
compile_error!("bench 不得带 test-support");

mod common;

use std::time::Instant;

use common::{
    alloc,
    fixture::{Fixture, VIEWPORT, mount_boxes as mount_fixture_boxes, runtime},
    harness::{
        FrameMetrics, Meter, Reporter, Samples, capture_profile, format_profile, nanos,
        profile_for, profile_metrics, window_profile,
    },
};
use smol_str::{SmolStr, format_smolstr};
use ui_core::{
    app::App,
    event::{Action, InputEvent, Modifiers},
    focus::behavior::FocusBehavior,
    interaction::{ScrollHandle, VirtualList, VirtualListConfig},
    math::{DevicePixelRatio, LogicalPoint, LogicalRect, LogicalSize, px},
    node::{builder::NodeBuilder, id::NodeId, signal::Signal},
    paint::{
        color::Color,
        style::{Clip, PaintSpec, StylePatch},
        style_builder::StyleBuilder,
    },
    text::TextStylePatch,
    window::{
        FrameOutcome, WindowId, WindowOptions,
        resources::{OffscreenBackend, WINDOW_GPU_TARGET_BUDGET_BYTES, WindowResourceState},
    },
};

#[global_allocator]
static ALLOCATOR: alloc::BenchAllocator = alloc::BenchAllocator::new();

const SIZE_4K: LogicalSize = LogicalSize::new(px(3840.0), px(2160.0));
const SIZE_1440P: LogicalSize = LogicalSize::new(px(2560.0), px(1440.0));
const SIZE_2K: LogicalSize = LogicalSize::new(px(2048.0), px(1152.0));

const POPUP_NODES: usize = 441;
const POPUP_COLUMNS: usize = 21;
const LIST_ITEMS: usize = 10_000;
const ROW_EXTENT: f32 = 28.0;
const LIST_OVERSCAN: usize = 8;
const STATIC_NODES: usize = 1_000;
const TEXT_NODES: usize = 196;
const WARMUP_FRAMES: usize = 8;
const SAMPLES: usize = 40;
const GPU_TARGET_QUERY_REPS: u32 = 1_024;

fn color(rgba: [u8; 4]) -> Color {
    Color::from_rgba8(rgba)
}

fn new_app(handle: &tokio::runtime::Handle) -> App {
    App::new(handle.clone())
}

fn add_window(app: &mut App, title: &'static str, size: LogicalSize) -> WindowId {
    app.create_window(WindowOptions {
        title: SmolStr::new_static(title),
        size,
        ..WindowOptions::default()
    })
}

fn frame(app: &mut App, window: WindowId) -> FrameOutcome {
    app.frame(window).expect("window exists").expect("frame")
}

fn frame_all(app: &mut App, windows: &[WindowId]) {
    for window in windows {
        frame(app, *window);
    }
}

fn window_root(app: &App, window: WindowId) -> NodeId {
    app.window(window).expect("window exists").tree().root()
}

fn metrics_of(app: &App, window: WindowId) -> FrameMetrics {
    FrameMetrics::from_profile(profile_for(app, window).as_ref())
}

fn describe(app: &App, window: WindowId) -> String {
    profile_for(app, window).map_or_else(
        || "profile: n/a".to_owned(),
        |profile| format_profile(&profile),
    )
}

fn animation_value(tick: u32) -> f32 {
    f32::from((tick % 32) as u16) / 32.0
}

fn animation_color(tick: u32) -> Color {
    let level = (tick % 32) as u8 * 8;
    color([level, 0x40, 0x80, 0xFF])
}

fn mount_panel(
    app: &mut App,
    window: WindowId,
    nodes: usize,
    with_text: bool,
) -> (Signal<f32>, Signal<Color>) {
    let phase = app.signal(0.0_f32);
    let tint = app.signal(color([0x00, 0x91, 0xFF, 0xFF]));
    let root = window_root(app, window);
    let timer = phase;
    let tree = app.window_mut(window).expect("window exists").tree_mut();
    let panel = NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(64.0), px(64.0), px(3600.0), px(1900.0)))
        .bind_style(move |cx| StylePatch {
            opacity: Some((*cx.read(&timer)).mul_add(0.6, 0.35)),
            ..StylePatch::default()
        })
        .build(tree, root)
        .expect("popup panel");
    for index in 0..nodes {
        let x = (index % POPUP_COLUMNS) as f32 * 170.0;
        let y = (index / POPUP_COLUMNS) as f32 * 90.0;
        let rect = LogicalRect::new(px(x), px(y), px(160.0), px(80.0));
        let tree = app.window_mut(window).expect("window exists").tree_mut();
        if with_text && index % 7 == 0 {
            NodeBuilder::text(
                format_smolstr!("popup item {index}"),
                TextStylePatch::new(px(13.0)),
            )
            .layout_override(rect)
            .build(tree, panel)
            .expect("popup label");
        } else {
            let source = tint;
            NodeBuilder::boxed()
                .layout_override(rect)
                .paint(PaintSpec {
                    background: color([0x00, 0x91, 0xFF, 0xFF]),
                    corner_radius: [px(4.0); 4],
                    ..PaintSpec::default()
                })
                .bind_style(move |cx| StylePatch {
                    background: Some(*cx.read(&source)),
                    ..StylePatch::default()
                })
                .build(tree, panel)
                .expect("popup box");
        }
    }
    (phase, tint)
}

fn mount_virtual_list(
    app: &mut App,
    window: WindowId,
    size: LogicalSize,
    items: usize,
) -> (NodeId, ScrollHandle) {
    let root = window_root(app, window);
    let mut style = StyleBuilder::new()
        .size(size.width, size.height)
        .relative()
        .build();
    style.clip = Clip::Bounds;
    let container = NodeBuilder::boxed()
        .style(style)
        .build(
            app.window_mut(window).expect("window exists").tree_mut(),
            root,
        )
        .expect("list container");
    let list: VirtualList = app
        .make_virtual_list(
            window,
            container,
            VirtualListConfig {
                extent: px(ROW_EXTENT),
                extents: None,
                overscan: LIST_OVERSCAN,
                content_width: None,
            },
        )
        .expect("virtual list");
    app.set_virtual_items(&list, items, |index| {
        NodeBuilder::boxed()
            .id(format_smolstr!("w_row_{index}"))
            .paint(PaintSpec {
                background: color([0x10, 0x20, 0x30 + (index % 64) as u8, 0xFF]),
                ..PaintSpec::default()
            })
    })
    .expect("virtual items");
    let handle = app
        .scroll_handle(window, container)
        .expect("virtual list scroll handle");
    (container, handle)
}

fn mount_static_boxes(app: &mut App, window: WindowId, count: usize) {
    let root = window_root(app, window);
    let tree = app.window_mut(window).expect("window exists").tree_mut();
    for index in 0..count {
        let x = (index % 16) as f32 * 120.0;
        let y = (index / 16) as f32 * 40.0;
        NodeBuilder::boxed()
            .layout_override(LogicalRect::new(px(x), px(y), px(110.0), px(32.0)))
            .paint(PaintSpec {
                background: color([(index % 200) as u8, 0x40, 0x80, 0xFF]),
                ..PaintSpec::default()
            })
            .build(tree, root)
            .expect("static box");
    }
}

fn mount_text_grid(app: &mut App, window: WindowId, count: usize) -> Vec<NodeId> {
    let root = window_root(app, window);
    let tree = app.window_mut(window).expect("window exists").tree_mut();
    let mut nodes = Vec::with_capacity(count);
    for index in 0..count {
        let x = (index % 14) as f32 * 160.0;
        let y = (index / 14) as f32 * 40.0;
        nodes.push(
            NodeBuilder::text(
                format_smolstr!("atlas cell {index}"),
                TextStylePatch::new(px(12.0)),
            )
            .layout_override(LogicalRect::new(px(x), px(y), px(150.0), px(32.0)))
            .build(tree, root)
            .expect("text cell"),
        );
    }
    nodes
}

fn mount_focusable_grid(app: &mut App, window: WindowId, count: usize) -> NodeId {
    let root = window_root(app, window);
    let tree = app.window_mut(window).expect("window exists").tree_mut();
    let mut first = None;
    for index in 0..count {
        let x = (index % 21) as f32 * 170.0;
        let y = (index / 21) as f32 * 90.0;
        let node = NodeBuilder::boxed()
            .layout_override(LogicalRect::new(px(x), px(y), px(160.0), px(80.0)))
            .paint(PaintSpec {
                background: color([0x30, 0x60 + (index % 32) as u8, 0x90, 0xFF]),
                ..PaintSpec::default()
            })
            .bind_style(|cx| StylePatch {
                background: cx.hover().within.then_some(color([0x46, 0x52, 0x68, 0xFF])),
                ..StylePatch::default()
            })
            .on_click(Action::custom("focus"))
            .focus(FocusBehavior::Tab)
            .build(tree, root)
            .expect("focusable box");
        first.get_or_insert(node);
    }
    first.expect("at least one focusable node")
}

fn warm(app: &mut App, windows: &[WindowId]) {
    for _ in 0..WARMUP_FRAMES {
        frame_all(app, windows);
    }
}

fn w1_single_window_baseline(handle: &tokio::runtime::Handle, reporter: &mut Reporter) {
    let mut fixture = Fixture::new(handle, VIEWPORT);
    let _nodes = mount_fixture_boxes(&mut fixture, 10_000);
    fixture.frames(2);
    let bulk = Meter::new().measure(|| {
        fixture.tag_bulk();
        fixture.frame();
    });
    reporter.add_frame(
        "W1_single_window_10k_bulk_frame",
        &bulk,
        profile_metrics(&fixture),
        &format!(
            "W1 单窗口基线（10k 节点整帧，无 renderer；用于对照双窗场景）；{}",
            capture_profile(&fixture)
        ),
    );
    if let Some(profile) = window_profile(&fixture) {
        println!("# W1 single-window {}", format_profile(&profile));
    }
}

fn w1(handle: &tokio::runtime::Handle, reporter: &mut Reporter) {
    let mut app = new_app(handle);
    let window_a = add_window(&mut app, "w1-4k", SIZE_4K);
    let (phase, tint) = mount_panel(&mut app, window_a, POPUP_NODES, false);
    let window_b = add_window(&mut app, "w1-1440p", SIZE_1440P);
    let (_, scroll) = mount_virtual_list(&mut app, window_b, SIZE_1440P, LIST_ITEMS);
    warm(&mut app, &[window_a, window_b]);

    let mut tick = 0u32;
    let a_frames = Meter::new().measure(|| {
        tick = tick.wrapping_add(1);
        app.write(&phase, animation_value(tick));
        frame(&mut app, window_a);
    });
    reporter.add_frame(
        "W1_window_a_4k_popup_animation",
        &a_frames,
        metrics_of(&app, window_a),
        &format!(
            "W1：4K 窗 441 节点弹层 α 动画帧（组 opacity 走 palette/layer 快通道，UI 线程 CPU，无 renderer）；{}",
            describe(&app, window_a)
        ),
    );

    let a_repaint = Meter::new().measure(|| {
        tick = tick.wrapping_add(1);
        app.write(&tint, animation_color(tick));
        frame(&mut app, window_a);
    });
    reporter.add_frame(
        "W1_window_a_4k_popup_repaint",
        &a_repaint,
        metrics_of(&app, window_a),
        &format!(
            "W1：4K 窗 441 节点弹层逐子节点重绘帧（tint 驱动 441 chunk 重发射，UI 线程 CPU，无 renderer）；{}",
            describe(&app, window_a)
        ),
    );

    let b_frames = Meter::new().measure(|| {
        app.scroll_by(&scroll, LogicalPoint::new(px(0.0), px(7.0)))
            .expect("scroll");
        frame(&mut app, window_b);
    });
    reporter.add_frame(
        "W1_window_b_1440p_virtual_list_scroll",
        &b_frames,
        metrics_of(&app, window_b),
        &format!(
            "W1：1440p 窗 10k 虚拟列表滚动帧（UI 线程 CPU，无 renderer）；{}",
            describe(&app, window_b)
        ),
    );
    println!(
        "# W1 data-plane window={} {}",
        window_a.to_bits(),
        describe(&app, window_a)
    );
    println!(
        "# W1 data-plane window={} {}",
        window_b.to_bits(),
        describe(&app, window_b)
    );
}

fn w1b(handle: &tokio::runtime::Handle, reporter: &mut Reporter) {
    let mut app = new_app(handle);
    let anim = add_window(&mut app, "w1b-anim-4k", SIZE_4K);
    let (phase, tint) = mount_panel(&mut app, anim, POPUP_NODES, false);
    let scroll_a = add_window(&mut app, "w1b-scroll-1440p", SIZE_1440P);
    let (_, handle_a) = mount_virtual_list(&mut app, scroll_a, SIZE_1440P, LIST_ITEMS);
    let scroll_b = add_window(&mut app, "w1b-scroll-2k", SIZE_2K);
    let (_, handle_b) = mount_virtual_list(&mut app, scroll_b, SIZE_2K, LIST_ITEMS);
    let stat = add_window(&mut app, "w1b-static-2k", SIZE_2K);
    mount_static_boxes(&mut app, stat, STATIC_NODES);
    warm(&mut app, &[anim, scroll_a, scroll_b, stat]);
    assert!(
        matches!(frame(&mut app, stat), FrameOutcome::Idle),
        "W1b 静态窗稳定帧必须是 Idle"
    );
    assert_eq!(app.max_windows_per_tick(), 2, "W1b 默认 K=2");

    let mut tick = 0u32;
    let mut deferrals = 0u64;
    let total = Meter::new().measure(|| {
        tick = tick.wrapping_add(1);
        app.write(&phase, animation_value(tick));
        app.write(&tint, animation_color(tick));
        app.scroll_by(&handle_a, LogicalPoint::new(px(0.0), px(7.0)))
            .expect("scroll a");
        app.inject_input(
            scroll_a,
            InputEvent::pointer_move(LogicalPoint::new(px(640.0), px(480.0)), Modifiers::empty()),
        );
        app.scroll_by(&handle_b, LogicalPoint::new(px(0.0), px(3.0)))
            .expect("scroll b");
        let mut rounds = 0u32;
        loop {
            let report = app.frame_tick(false).expect("frame tick");
            deferrals = deferrals.saturating_add(u64::from(report.deferred));
            rounds += 1;
            if report.pending == 0 || rounds >= 8 {
                break;
            }
        }
    });
    let schedule = app.window_schedule_report();
    reporter.add_frame(
        "W1b_four_windows_total_ui_thread",
        &total,
        FrameMetrics {
            deferrals: Some(deferrals),
            ..FrameMetrics::default()
        },
        &format!(
            "W1b：4 窗一回合 UI 线程合计（2 滚动 + 1 动画 + 1 静态帧构建，含一次输入派发；max_windows_per_tick={} 每拍最多构建 {} 窗，超出者顺延一 tick 并计数；本行按 K 拍数累计到一个完整回合；ticks={} built={} deferrals={}）",
            schedule.max_windows_per_tick,
            schedule.max_windows_per_tick,
            schedule.ticks,
            schedule.built,
            schedule.deferrals
        ),
    );
    println!(
        "# W1b windows anim={} scroll1440={} scroll2k={} static={} max_windows_per_tick={} ticks={} built={} deferrals={}",
        anim.to_bits(),
        scroll_a.to_bits(),
        scroll_b.to_bits(),
        stat.to_bits(),
        schedule.max_windows_per_tick,
        schedule.ticks,
        schedule.built,
        schedule.deferrals
    );
}

fn worker_ready(app: &mut App, window: WindowId, timeout: std::time::Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        app.poll_window_resources();
        let report = app
            .window(window)
            .expect("window exists")
            .window_resources();
        match report.state {
            WindowResourceState::Ready => return,
            WindowResourceState::Failed => panic!("W2：资源 worker 创建失败（window={window:?}）"),
            WindowResourceState::Absent | WindowResourceState::Pending => {}
        }
        assert!(
            Instant::now() < deadline,
            "W2：资源 worker 在 {timeout:?} 内未就绪"
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

fn w2_visible(handle: &tokio::runtime::Handle, reporter: &mut Reporter) {
    const VISIBLE_SAMPLES: usize = 12;
    const VISIBLE_WARMUP: usize = 2;
    let mut app = new_app(handle);
    let window_a = add_window(&mut app, "w2v-a-4k", SIZE_4K);
    mount_static_boxes(&mut app, window_a, STATIC_NODES);
    warm(&mut app, &[window_a]);

    let mut visible = Samples::with_capacity(VISIBLE_SAMPLES);
    let mut ready = Samples::with_capacity(VISIBLE_SAMPLES);
    let mut state = WindowResourceState::Absent;
    for index in 0..VISIBLE_SAMPLES + VISIBLE_WARMUP {
        let started = Instant::now();
        let window_b = add_window(&mut app, "w2v-b-1440p", SIZE_1440P);
        mount_static_boxes(&mut app, window_b, STATIC_NODES);
        app.window_mut(window_b)
            .expect("window b exists")
            .request_offscreen_resources(OffscreenBackend::Warp)
            .expect("W2：资源 worker 必须可启动");
        worker_ready(&mut app, window_b, std::time::Duration::from_millis(5_000));
        let ready_ns = nanos(started.elapsed());
        frame(&mut app, window_b);
        let visible_ns = nanos(started.elapsed());
        let report = app.window(window_b).expect("window b").window_resources();
        state = report.state;
        app.close_window(window_b);
        if index >= VISIBLE_WARMUP {
            visible.add_ns(visible_ns);
            ready.add_ns(ready_ns);
        }
    }
    let ready_summary = ready.summary();
    reporter.add_frame(
        "W2_second_window_first_visible",
        &visible,
        FrameMetrics::default(),
        &format!(
            "W2 ②：建窗 → 资源 worker 就绪 → 首帧提交（含资源创建；WARP 离屏，state={state:?}；资源就绪 p50={} p95={}）",
            format_ns(ready_summary.p50_ns),
            format_ns(ready_summary.p95_ns)
        ),
    );
    println!(
        "# W2 resources-worker state={state:?} ready_p50_ns={} ready_p95_ns={} visible_p50_ns={} visible_p95_ns={}",
        ready_summary.p50_ns,
        ready_summary.p95_ns,
        visible.summary().p50_ns,
        visible.summary().p95_ns
    );
}

fn format_ns(ns: u64) -> String {
    format!("{:.3} ms", ns as f64 / 1e6)
}

fn w2(handle: &tokio::runtime::Handle, reporter: &mut Reporter) {
    let mut app = new_app(handle);
    let window_a = add_window(&mut app, "w2-a-4k", SIZE_4K);
    let (phase, _tint) = mount_panel(&mut app, window_a, POPUP_NODES, true);
    warm(&mut app, &[window_a]);
    let mut tick = 0u32;
    let a_animation = Meter::new().measure(|| {
        tick = tick.wrapping_add(1);
        app.write(&phase, animation_value(tick));
        frame(&mut app, window_a);
    });
    reporter.add_frame(
        "W2_window_a_animation_baseline",
        &a_animation,
        metrics_of(&app, window_a),
        "W2 基线：无第二窗口时 A 的动画帧 CPU",
    );

    let mut create_only = Samples::with_capacity(SAMPLES);
    for index in 0..SAMPLES + WARMUP_FRAMES {
        let started = Instant::now();
        let window_b = add_window(&mut app, "w2-create-probe", SIZE_1440P);
        let created_ns = nanos(started.elapsed());
        app.close_window(window_b);
        if index >= WARMUP_FRAMES {
            create_only.add_ns(created_ns);
        }
    }
    reporter.add_frame(
        "W2_create_window_cpu",
        &create_only,
        FrameMetrics::default(),
        "W2：App::create_window CPU 登记成本（无 OS 窗口/无 GPU 资源；GPU 资源由 WindowResources worker 创建，见 W2_second_window_first_visible）",
    );

    let mut first_frames = Samples::with_capacity(SAMPLES);
    let mut during_create = Samples::with_capacity(SAMPLES);
    let mut after_destroy = Samples::with_capacity(SAMPLES);
    let mut create_metrics = FrameMetrics::default();
    let mut destroy_metrics = FrameMetrics::default();
    for index in 0..SAMPLES + WARMUP_FRAMES {
        let window_b = add_window(&mut app, "w2-b-1440p", SIZE_1440P);
        mount_static_boxes(&mut app, window_b, STATIC_NODES);
        let created = Instant::now();
        frame(&mut app, window_b);
        let first_frame = nanos(created.elapsed());

        tick = tick.wrapping_add(1);
        app.write(&phase, animation_value(tick));
        let during = Instant::now();
        frame(&mut app, window_a);
        let during_ns = nanos(during.elapsed());
        let profile_a = profile_for(&app, window_a).expect("A profile");
        assert_eq!(
            profile_a.resubmitted_chunks.unwrap_or(0),
            0,
            "W2：创建第二窗口不得让 A 重提交 chunk（index={index}）"
        );

        app.close_window(window_b);
        assert_eq!(
            app.windows().count(),
            1,
            "W2：关闭第二窗口后必须只剩 A（index={index}）"
        );
        tick = tick.wrapping_add(1);
        app.write(&phase, animation_value(tick));
        let after = Instant::now();
        frame(&mut app, window_a);
        let after_ns = nanos(after.elapsed());
        let profile_after = profile_for(&app, window_a).expect("A profile");
        assert_eq!(
            profile_after.resubmitted_chunks.unwrap_or(0),
            0,
            "W2：销毁第二窗口不得让 A 重提交 chunk（index={index}）"
        );

        if index >= WARMUP_FRAMES {
            first_frames.add_ns(first_frame);
            during_create.add_ns(during_ns);
            after_destroy.add_ns(after_ns);
            create_metrics = FrameMetrics::from_profile(Some(&profile_a));
            destroy_metrics = FrameMetrics::from_profile(Some(&profile_after));
        }
    }
    reporter.add_frame(
        "W2_second_window_first_frame",
        &first_frames,
        FrameMetrics::default(),
        "W2 ①：资源 worker 就绪后建窗首帧 frame() CPU 提交（资源创建不计入本行，见 W2_second_window_first_visible；create_window 本体见 W2_create_window_cpu）",
    );
    reporter.add_frame(
        "W2_window_a_frame_during_create",
        &during_create,
        create_metrics,
        "W2：A 动画中创建 B 后 A 的帧 CPU（无 stall；resubmitted=0）",
    );
    reporter.add_frame(
        "W2_window_a_frame_after_destroy",
        &after_destroy,
        destroy_metrics,
        "W2：A 动画中销毁 B 后 A 的帧 CPU（无 stall；resubmitted=0）",
    );
}

fn w2a(handle: &tokio::runtime::Handle, reporter: &mut Reporter) {
    let mut app = new_app(handle);
    let window_a = add_window(&mut app, "w2a-a-4k", SIZE_4K);
    let (_phase, _tint) = mount_panel(&mut app, window_a, POPUP_NODES, true);
    let window_b = add_window(&mut app, "w2a-b-1440p", SIZE_1440P);
    let (_, scroll) = mount_virtual_list(&mut app, window_b, SIZE_1440P, LIST_ITEMS);
    warm(&mut app, &[window_a, window_b]);

    let mut a_frames = Samples::with_capacity(SAMPLES);
    let mut b_frames = Samples::with_capacity(SAMPLES);
    let mut a_metrics = FrameMetrics::default();
    let mut b_metrics = FrameMetrics::default();
    let mut a_resubmitted = 0u32;
    let mut b_resubmitted = 0u32;
    for index in 0..SAMPLES + WARMUP_FRAMES {
        let ratio = if index % 2 == 0 { 1.0 } else { 2.0 };
        let dpr = DevicePixelRatio::new(ratio).expect("dpr");
        app.window_mut(window_a)
            .expect("window a")
            .set_device_pixel_ratio(dpr);
        let started = Instant::now();
        frame(&mut app, window_a);
        let a_ns = nanos(started.elapsed());
        let profile_a = profile_for(&app, window_a).expect("A profile");
        let a_count = profile_a.resubmitted_chunks.unwrap_or(0);
        assert!(
            a_count > 0,
            "W2a：A 的 DPI 变化必须重提交本窗 chunk（index={index}, count={a_count}）"
        );

        let b_started = Instant::now();
        app.scroll_by(&scroll, LogicalPoint::new(px(0.0), px(7.0)))
            .expect("scroll");
        frame(&mut app, window_b);
        let b_ns = nanos(b_started.elapsed());
        let profile_b = profile_for(&app, window_b).expect("B profile");
        let b_count = profile_b.resubmitted_chunks.unwrap_or(0);
        assert_eq!(
            b_count, 0,
            "W2a：A 的 DPI 变化不得让 B 重提交 chunk（index={index}, count={b_count}）"
        );

        if index >= WARMUP_FRAMES {
            a_frames.add_ns(a_ns);
            b_frames.add_ns(b_ns);
            a_resubmitted = a_count;
            b_resubmitted = b_count;
            a_metrics = FrameMetrics::from_profile(Some(&profile_a));
            b_metrics = FrameMetrics::from_profile(Some(&profile_b));
        }
    }
    reporter.add_frame(
        "W2a_window_a_dpi_frame",
        &a_frames,
        a_metrics,
        &format!(
            "W2a：A 窗 DPI 变化帧 CPU（dpi_epoch+full damage；本窗重提交 chunk 数 {a_resubmitted} > 0）；{}",
            describe(&app, window_a)
        ),
    );
    reporter.add_frame(
        "W2a_window_b_isolation",
        &b_frames,
        b_metrics,
        &format!(
            "W2a：A DPI 变化期间 B 的滚动帧 CPU（B 重提交 chunk 数 {b_resubmitted}，必须为 0）；{}",
            describe(&app, window_b)
        ),
    );
    println!(
        "# W2a dpi-isolation a_resubmitted={a_resubmitted} b_resubmitted={b_resubmitted} atlas_epoch={}",
        app.atlas_epoch()
    );
}

#[cfg(feature = "automation")]
fn w3(handle: &tokio::runtime::Handle, reporter: &mut Reporter) {
    let mut app = new_app(handle);
    let window_a = add_window(&mut app, "w3-a-4k", SIZE_4K);
    let focus_target = mount_focusable_grid(&mut app, window_a, POPUP_NODES);
    assert!(
        app.set_focus(window_a, Some(focus_target)),
        "W3：A 窗必须能把焦点设到目标节点"
    );
    let window_b = add_window(&mut app, "w3-b-1440p", SIZE_1440P);
    let (_, scroll) = mount_virtual_list(&mut app, window_b, SIZE_1440P, LIST_ITEMS);
    warm(&mut app, &[window_a, window_b]);

    let mut t_samples = Samples::with_capacity(1_000);
    let mut input_frames = 0usize;
    for index in 0..1_200usize {
        let position = LogicalPoint::new(
            px(80.0 + (index % 21) as f32 * 40.0),
            px(120.0 + (index % 7) as f32 * 24.0),
        );
        app.inject_input(
            window_a,
            InputEvent::pointer_move(position, Modifiers::empty()),
        );
        frame(&mut app, window_a);
        let profile = profile_for(&app, window_a).expect("A profile");
        if profile.input_events > 0 {
            input_frames += 1;
            t_samples.add_ns(profile.input_submit_ns);
        }
    }
    assert!(
        input_frames >= 1_000,
        "W3：A 的输入帧必须至少 1000 个（实际 {input_frames}）"
    );
    reporter.add_frame(
        "W3_window_a_input_submit_t",
        &t_samples,
        metrics_of(&app, window_a),
        &format!(
            "W3：A 焦点 + 输入帧 S3b T（dispatch + 帧构建，不含应用逻辑/present/GPU；n={input_frames}）；{}",
            describe(&app, window_a)
        ),
    );

    let b_frames = Meter::new().measure(|| {
        app.scroll_by(&scroll, LogicalPoint::new(px(0.0), px(7.0)))
            .expect("scroll");
        frame(&mut app, window_b);
    });
    reporter.add_frame(
        "W3_window_b_scroll_frame",
        &b_frames,
        metrics_of(&app, window_b),
        &format!(
            "W3：焦点在 A 时 B 的滚动帧 CPU；{}",
            describe(&app, window_b)
        ),
    );
    println!(
        "# W3 NOTE: IME 组合态跨窗 commit 已实现（src/text_edit.rs 的 commit_composition_on_focus_loss：A 组合中切 B ⇒ A 提交 preedit 且文本/caret 一致、B 启用 IME），由 src/app/text_edit_tests.rs 的 w3_ime_composition_commits_and_the_ime_follows_the_focused_window 守护；damage 不跨窗与 run_frame_hook 每泵一次由 src/app/multi_window_tests.rs 守护；A 的端到端 S3（真实 present）不在本 bench 的 CPU 口径内，属 input_present_latency 的 NOTE"
    );
}

#[cfg(not(feature = "automation"))]
fn w3(_handle: &tokio::runtime::Handle, _reporter: &mut Reporter) {
    println!("# W3 NOTE: 需要 automation feature 注入输入；本构建未开启，W3 行缺省");
}

fn w4(handle: &tokio::runtime::Handle, reporter: &mut Reporter) {
    let sizes = [SIZE_4K, SIZE_1440P, SIZE_2K, SIZE_1440P];
    let mut app = new_app(handle);
    let mut windows = Vec::with_capacity(sizes.len());
    for (index, size) in sizes.into_iter().enumerate() {
        let label: &'static str = match index {
            0 => "w4-4k",
            1 => "w4-1440p-a",
            2 => "w4-2k",
            _ => "w4-1440p-b",
        };
        let window = add_window(&mut app, label, size);
        let _nodes = mount_text_grid(&mut app, window, TEXT_NODES);
        println!(
            "# W4 window={} index={index} text_nodes={TEXT_NODES} viewport={}x{}",
            window.to_bits(),
            size.width.value(),
            size.height.value()
        );
        windows.push(window);
    }
    for window in &windows {
        app.window_mut(*window)
            .expect("window exists")
            .request_offscreen_resources(OffscreenBackend::Warp)
            .expect("W4：资源 worker 必须可启动");
    }
    let deadline = Instant::now() + std::time::Duration::from_secs(30);
    loop {
        app.poll_window_resources();
        let ready = windows.iter().all(|window| {
            app.window(*window)
                .expect("window exists")
                .window_resources()
                .state
                == WindowResourceState::Ready
        });
        if ready {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "W4：4 窗资源 worker 未在 30 s 内就绪"
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    for _ in 0..3 {
        frame_all(&mut app, &windows);
    }
    ui_core::perf::probe::request_atlas_snapshot();
    frame_all(&mut app, &windows);
    let atlas_epoch = app.atlas_epoch();
    let atlas_pages = app.atlas_page_count();
    let mut epochs = Vec::with_capacity(windows.len());
    let mut atlas_capacity_bytes = 0usize;
    for window in &windows {
        let profile = profile_for(&app, *window).expect("W4 profile");
        let epoch = profile.atlas.map_or(0, |atlas| atlas.atlas_epoch);
        if let Some(atlas) = profile.atlas {
            atlas_capacity_bytes = atlas
                .glyph
                .capacity_bytes
                .saturating_add(atlas.color.capacity_bytes);
        }
        epochs.push(epoch);
        println!(
            "# W4 data-plane window={} atlas_epoch={} pages={} {}",
            window.to_bits(),
            epoch,
            atlas_pages,
            describe(&app, *window)
        );
    }
    assert!(
        epochs.iter().all(|epoch| *epoch == atlas_epoch),
        "W4：4 窗必须共享同一 App 级图集世代（app={atlas_epoch}, windows={epochs:?}）"
    );
    assert_eq!(app.windows().count(), windows.len(), "W4：4 窗必须同时存在");

    let mut gpu_target_sum = 0u64;
    let mut gpu_budget_sum = 0u64;
    for (index, window) in windows.iter().enumerate() {
        let report = app
            .window(*window)
            .expect("window exists")
            .window_resources();
        assert!(report.is_ready(), "W4：窗 {index} 资源必须就绪");
        #[cfg(not(target_os = "macos"))]
        assert!(
            report.worker_thread,
            "W4：窗 {index} 资源必须由 worker 创建"
        );
        if cfg!(target_os = "macos") {
            println!(
                "# W4 NOTE: macOS 的 Metal Renderer 非 Send（CAMetalDisplayLink main-thread-only），离屏资源按 P2-15 同步创建后走同一 pending->ready 状态机；worker_thread=false 是平台口径，不是资源创建失败"
            );
        }
        assert!(
            report.within_budget(),
            "W4：窗 {index} GPU target {} B 超预算 {} B（§4.3.2 每 4K 窗口上限常量）",
            report.gpu_target_bytes,
            report.budget_bytes
        );
        assert!(
            report.gpu_target_bytes > 0,
            "W4：窗 {index} 的 GPU target 必须由 renderer 实测为非零（0 不是预算内）"
        );
        assert!(
            report.ready_latency_ns.is_some(),
            "W4：窗 {index} 必须记录 worker 就绪延迟"
        );
        gpu_target_sum = gpu_target_sum.saturating_add(report.gpu_target_bytes);
        gpu_budget_sum = gpu_budget_sum.saturating_add(report.budget_bytes);
        let mut query = Samples::with_capacity(SAMPLES);
        for _ in 0..SAMPLES {
            let started = Instant::now();
            for _ in 0..GPU_TARGET_QUERY_REPS {
                let profiled = app
                    .window(*window)
                    .expect("window exists")
                    .window_resources();
                std::hint::black_box(profiled);
            }
            query.add_ns(nanos(started.elapsed()) / u64::from(GPU_TARGET_QUERY_REPS));
        }
        let profile_view = app
            .window(*window)
            .expect("window exists")
            .window_resources();
        assert_eq!(profile_view.gpu_target_bytes, report.gpu_target_bytes);
        println!(
            "# W4 gpu-target window={} index={index} gpu_target_bytes={} budget_bytes={} ready_latency_ns={:?} worker={}",
            window.to_bits(),
            report.gpu_target_bytes,
            report.budget_bytes,
            report.ready_latency_ns,
            report.worker_thread
        );
        reporter.add_frame(
            &format!("W4_window_{index}_gpu_target"),
            &query,
            FrameMetrics {
                gpu_bytes: Some(report.gpu_target_bytes),
                gpu_budget_bytes: Some(report.budget_bytes),
                ..FrameMetrics::default()
            },
            &format!(
                "W4：窗 {index} GPU target bytes {}（renderer 实测，必须 >0）≤ 独立预算常量 {}（§4.3.2 每 4K 窗口上限 322 MB；WARP 离屏目标不含 swapchain/dcomp 缓冲，是离屏代理口径）；p50 是查询开销，gpu 字节看 gpu_bytes 字段",
                report.gpu_target_bytes,
                report.budget_bytes,
            ),
        );
    }

    let mut rss_query = Samples::with_capacity(SAMPLES);
    let mut resident = None;
    for _ in 0..SAMPLES {
        let started = Instant::now();
        resident = ui_core::perf::memory::process_resident_sample();
        rss_query.add_ns(nanos(started.elapsed()));
    }
    #[cfg(windows)]
    let resident = resident.expect("W4：进程 RSS 采样必须可用");
    #[cfg(not(windows))]
    let resident = resident.unwrap_or_else(|| {
        println!(
            "# W4 NOTE: 本平台没有进程 RSS 采样（process_resident_bytes 仅 Windows 实现），RSS 行缺省；GPU target bytes 仍按 renderer 实测"
        );
        ui_core::perf::memory::ResidentSample {
            resident_bytes: 0,
            budget_bytes: ui_core::perf::memory::PROCESS_RESIDENT_BUDGET_BYTES,
        }
    });
    #[cfg(windows)]
    assert!(resident.resident_bytes > 0, "W4：进程 RSS 不得超过 0");
    #[cfg(windows)]
    println!(
        "# W4 rss resident_bytes={} budget_bytes={} within_budget={}",
        resident.resident_bytes,
        resident.budget_bytes,
        resident.within_budget()
    );
    reporter.add_frame(
        "W4_process_resident",
        &rss_query,
        FrameMetrics {
            rss_bytes: (resident.resident_bytes > 0).then_some(resident.resident_bytes),
            ..FrameMetrics::default()
        },
        &format!(
            "W4：进程 RSS {:.1} MiB（60 MiB 常驻目标绑定产品 subject，proxy bench 只记录不硬门禁；p50 是采样开销）",
            resident.resident_bytes as f64 / (1_024.0 * 1_024.0)
        ),
    );

    let round = Meter::new().measure(|| {
        frame_all(&mut app, &windows);
    });
    reporter.add_frame(
        "W4_four_windows_static_round",
        &round,
        FrameMetrics::default(),
        &format!(
            "W4：4 窗稳定回合 UI CPU（共享图集 pages={atlas_pages} epoch={atlas_epoch} atlas_capacity={atlas_capacity_bytes}B；每窗独立 damage/target；GPU target 合计 {gpu_target_sum} B / 预算合计 {gpu_budget_sum} B）"
        ),
    );
    for window in &windows {
        app.close_window(*window);
    }
    assert_eq!(app.windows().count(), 0, "W4：关闭后不得残留窗口");
    println!(
        "# W4 NOTE: 每窗 GPU target bytes 来自 renderer 实际分配且必须 >0；预算 = 独立常量 {} B（§4.3.2 每 4K 窗口上限，不再复用准入估算的自证口径）；WARP 离屏目标不含 swapchain/dcomp 缓冲 ⇒ 本行是离屏代理证据，不是真实窗口硬件预算证明；进程 RSS 是 proxy 构建值，60 MiB 目标绑定产品 subject；共享图集容量 {atlas_capacity_bytes}B 只计一次",
        WINDOW_GPU_TARGET_BUDGET_BYTES
    );
}

#[cfg(windows)]
fn w1_gpu(handle: &tokio::runtime::Handle, reporter: &mut Reporter) {
    let mut app = new_app(handle);
    let window_a = add_window(&mut app, "w1-gpu-4k", SIZE_4K);
    let (phase, _tint) = mount_panel(&mut app, window_a, POPUP_NODES, true);
    let window_b = add_window(&mut app, "w1-gpu-1440p", SIZE_1440P);
    let (_, scroll) = mount_virtual_list(&mut app, window_b, SIZE_1440P, LIST_ITEMS);
    for window in [window_a, window_b] {
        if let Err(error) = app
            .window_mut(window)
            .expect("window exists")
            .enable_warp_offscreen_renderer()
        {
            println!("# skipped W1_gpu_two_windows_total: WARP 离屏渲染器不可用（{error}）");
            return;
        }
    }
    let mut tick = 0u32;
    for _ in 0..WARMUP_FRAMES {
        tick = tick.wrapping_add(1);
        app.write(&phase, animation_value(tick));
        app.scroll_by(&scroll, LogicalPoint::new(px(0.0), px(7.0)))
            .expect("scroll");
        frame(&mut app, window_a);
        frame(&mut app, window_b);
    }
    let mut gpu = Samples::with_capacity(SAMPLES);
    let mut upload = Samples::with_capacity(SAMPLES);
    for index in 0..SAMPLES + WARMUP_FRAMES {
        tick = tick.wrapping_add(1);
        app.write(&phase, animation_value(tick));
        app.scroll_by(&scroll, LogicalPoint::new(px(0.0), px(7.0)))
            .expect("scroll");
        frame(&mut app, window_a);
        frame(&mut app, window_b);
        let timings_a = app.window(window_a).expect("window exists").gpu_timings();
        let timings_b = app.window(window_b).expect("window exists").gpu_timings();
        if let (Some(timings_a), Some(timings_b)) = (timings_a, timings_b) {
            let gpu_ns = timings_a.gpu_ns.unwrap_or(0) + timings_b.gpu_ns.unwrap_or(0);
            let upload_ns =
                timings_a.upload_cpu_ns.unwrap_or(0) + timings_b.upload_cpu_ns.unwrap_or(0);
            if index >= WARMUP_FRAMES {
                gpu.add_ns(gpu_ns);
                upload.add_ns(upload_ns);
            }
        }
    }
    if gpu.summary().samples == 0 {
        println!("# skipped W1_gpu_two_windows_total: WARP 离屏渲染器未回填 GPU 时间戳");
        return;
    }
    reporter.add_frame(
        "W1_gpu_two_windows_total",
        &gpu,
        FrameMetrics::default(),
        "W1：两窗口合计 GPU（WARP 离屏 timestamp，upload 另列；present 不适用）；相对记录，不作硬门禁",
    );
    reporter.add_frame(
        "W1_gpu_two_windows_upload",
        &upload,
        FrameMetrics::default(),
        "W1：两窗口合计上传段 CPU（WARP 离屏 GpuTimer upload 段）；记录行",
    );
}

#[cfg(not(windows))]
fn w1_gpu(_handle: &tokio::runtime::Handle, _reporter: &mut Reporter) {
    println!(
        "# skipped W1_gpu_two_windows_total: 本 bench 的 GPU 记录口径在 Windows WARP 离屏上实现"
    );
}

#[cfg(windows)]
fn w1b_gpu(handle: &tokio::runtime::Handle, reporter: &mut Reporter) {
    const GPU_SAMPLES: usize = 8;
    let mut app = new_app(handle);
    let anim = add_window(&mut app, "w1bg-anim-4k", SIZE_4K);
    let (phase, _tint) = mount_panel(&mut app, anim, POPUP_NODES, false);
    let scroll_a = add_window(&mut app, "w1bg-scroll-1440p", SIZE_1440P);
    let (_, handle_a) = mount_virtual_list(&mut app, scroll_a, SIZE_1440P, LIST_ITEMS);
    let scroll_b = add_window(&mut app, "w1bg-scroll-2k", SIZE_2K);
    let (_, handle_b) = mount_virtual_list(&mut app, scroll_b, SIZE_2K, LIST_ITEMS);
    let stat = add_window(&mut app, "w1bg-static-2k", SIZE_2K);
    mount_static_boxes(&mut app, stat, STATIC_NODES);
    let windows = [anim, scroll_a, scroll_b, stat];
    for window in windows {
        if let Err(error) = app
            .window_mut(window)
            .expect("window exists")
            .request_offscreen_resources(OffscreenBackend::Warp)
        {
            println!("# skipped W1b_gpu_four_windows_total: WARP 资源 worker 不可用（{error}）");
            return;
        }
    }
    for window in windows {
        let deadline = Instant::now() + std::time::Duration::from_secs(20);
        loop {
            app.poll_window_resources();
            let report = app
                .window(window)
                .expect("window exists")
                .window_resources();
            if report.state == WindowResourceState::Ready {
                break;
            }
            if report.state == WindowResourceState::Failed || Instant::now() >= deadline {
                println!("# skipped W1b_gpu_four_windows_total: WARP 资源 worker 未就绪");
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
    let mut tick = 0u32;
    for _ in 0..2 {
        tick = tick.wrapping_add(1);
        app.write(&phase, animation_value(tick));
        app.scroll_by(&handle_a, LogicalPoint::new(px(0.0), px(7.0)))
            .expect("scroll a");
        app.scroll_by(&handle_b, LogicalPoint::new(px(0.0), px(3.0)))
            .expect("scroll b");
        for window in windows {
            frame(&mut app, window);
        }
    }
    let mut gpu = Samples::with_capacity(GPU_SAMPLES);
    let mut per_window_bytes = 0u64;
    for _ in 0..GPU_SAMPLES {
        tick = tick.wrapping_add(1);
        app.write(&phase, animation_value(tick));
        app.scroll_by(&handle_a, LogicalPoint::new(px(0.0), px(7.0)))
            .expect("scroll a");
        app.scroll_by(&handle_b, LogicalPoint::new(px(0.0), px(3.0)))
            .expect("scroll b");
        for window in windows {
            frame(&mut app, window);
        }
        let mut total = 0u64;
        per_window_bytes = 0;
        for window in windows {
            let target = app.window(window).expect("window exists");
            if let Some(timings) = target.gpu_timings() {
                total = total.saturating_add(timings.gpu_ns.unwrap_or(0));
            }
            let resources = target.window_resources();
            assert!(
                resources.within_budget(),
                "W1b：窗 {window:?} GPU target {} B 超预算 {} B",
                resources.gpu_target_bytes,
                resources.budget_bytes
            );
            per_window_bytes = per_window_bytes.saturating_add(resources.gpu_target_bytes);
        }
        gpu.add_ns(total);
    }
    if gpu.summary().samples == 0 || gpu.summary().p50_ns == 0 {
        println!("# skipped W1b_gpu_four_windows_total: WARP 离屏渲染器未回填 GPU 时间戳");
        return;
    }
    reporter.add_frame(
        "W1b_gpu_four_windows_total",
        &gpu,
        FrameMetrics::default(),
        &format!(
            "W1b：4 窗合计 GPU（WARP 离屏 timestamp；硬件 GPU 预算为 NOTE，WARP 只做相对）；4 窗 GPU target 合计 {} B",
            per_window_bytes
        ),
    );
    println!(
        "# W1b gpu-four-windows p50_ns={} p95_ns={} gpu_target_bytes_sum={}",
        gpu.summary().p50_ns,
        gpu.summary().p95_ns,
        per_window_bytes
    );
}

#[cfg(not(windows))]
fn w1b_gpu(_handle: &tokio::runtime::Handle, _reporter: &mut Reporter) {
    println!(
        "# skipped W1b_gpu_four_windows_total: 本 bench 的 GPU 记录口径在 Windows WARP 离屏上实现"
    );
}

fn main() {
    let runtime = runtime();
    let handle = runtime.handle().clone();
    let mut reporter = Reporter::new();

    w1_single_window_baseline(&handle, &mut reporter);
    w1(&handle, &mut reporter);
    w1_gpu(&handle, &mut reporter);
    w1b(&handle, &mut reporter);
    w1b_gpu(&handle, &mut reporter);
    w2(&handle, &mut reporter);
    w2_visible(&handle, &mut reporter);
    w2a(&handle, &mut reporter);
    w3(&handle, &mut reporter);
    w4(&handle, &mut reporter);

    if reporter.is_empty() {
        eprintln!("multi_window: 没有产出任何 SCENE 行（不静默通过）");
        std::process::exit(3);
    }
    reporter.print();
}
