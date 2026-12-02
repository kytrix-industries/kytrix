use std::{
    cell::Cell,
    rc::Rc,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use crate::{
    event::{InputEvent, InputOutcome, Modifiers},
    interaction::{ScrollConfig, ScrollHandle, VirtualListConfig},
    math::{LogicalPoint, LogicalRect, LogicalSize, px},
    node::{builder::NodeBuilder, id::NodeId},
    paint::{
        color::Color,
        style::{Clip, PaintSpec},
        style_builder::StyleBuilder,
    },
    render::{
        compositor::Plan,
        frame::{FrameRequest, FrameSink},
    },
    test_support::app::TestApp,
    window::{FrameOutcome, WindowId, WindowOptions},
};

const ROWS: usize = 20;
const ROW_HEIGHT: f32 = 20.0;
const VIEWPORT_WIDTH: f32 = 400.0;
const VIEWPORT_HEIGHT: f32 = 200.0;
const CONTENT_HEIGHT: f32 = 400.0;
const WHEEL_LINES: f32 = 2.0;
const LINE_HEIGHT: f32 = 48.0;
const TARGET: f32 = WHEEL_LINES * LINE_HEIGHT;

#[derive(Default)]
struct ScrollSink {
    frames: AtomicUsize,
    scrolls: Mutex<Vec<(Plan, Vec<[f32; 2]>)>>,
    full: Mutex<Option<FrameRequest>>,
    latest: Mutex<Option<FrameRequest>>,
    surface: Mutex<Option<((u32, u32), f32)>>,
}

impl ScrollSink {
    fn frames(&self) -> usize {
        self.frames.load(Ordering::Acquire)
    }

    fn scrolls(&self) -> Vec<(Plan, Vec<[f32; 2]>)> {
        self.scrolls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn take_full(&self) -> Option<FrameRequest> {
        self.full
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    fn take_latest(&self) -> Option<FrameRequest> {
        self.latest
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    fn surface(&self) -> ((u32, u32), f32) {
        self.surface
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .expect("submitted frame")
    }
}

impl FrameSink for ScrollSink {
    fn submit(&self, request: FrameRequest) -> bool {
        self.scrolls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((request.plan, request.payload.scroll().to_vec()));
        *self.surface.lock().unwrap_or_else(PoisonError::into_inner) =
            Some((request.surface, request.scale));
        if request.payload.chunks().is_empty() {
            *self.latest.lock().unwrap_or_else(PoisonError::into_inner) = Some(request);
        } else {
            *self.full.lock().unwrap_or_else(PoisonError::into_inner) = Some(request);
        }
        self.frames.fetch_add(1, Ordering::AcqRel);
        true
    }

    fn is_alive(&self) -> bool {
        true
    }
}

fn scroller_app() -> TestApp {
    TestApp::with_options(WindowOptions {
        title: smol_str::SmolStr::new_static("p6b3-scroll"),
        size: LogicalSize::new(px(480.0), px(320.0)),
        ..WindowOptions::default()
    })
}

fn attach_sink(app: &mut TestApp) -> Arc<ScrollSink> {
    let window = app.window_id();
    app.app_mut()
        .window_mut(window)
        .expect("window")
        .enable_offscreen_renderer()
        .expect("offscreen renderer");
    let sink = Arc::new(ScrollSink::default());
    app.app_mut()
        .window_mut(window)
        .expect("window")
        .attach_compositor_sink(sink.clone());
    sink
}

fn clipped_container(app: &mut TestApp) -> NodeId {
    let window = app.window_id();
    let root = app.app().window(window).expect("window").tree().root();
    let mut style = StyleBuilder::new()
        .size(px(VIEWPORT_WIDTH), px(VIEWPORT_HEIGHT))
        .relative()
        .build();
    style.clip = Clip::Bounds;
    NodeBuilder::boxed()
        .style(style)
        .build(
            app.app_mut().window_mut(window).expect("window").tree_mut(),
            root,
        )
        .expect("container")
}

fn mount_rows(app: &mut TestApp, container: NodeId) -> Vec<NodeId> {
    mount_rows_count(app, container, ROWS)
}

fn mount_rows_count(app: &mut TestApp, container: NodeId, count: usize) -> Vec<NodeId> {
    let window = app.window_id();
    let mut rows = Vec::with_capacity(count);
    for index in 0..count {
        let row = NodeBuilder::boxed()
            .layout_override(LogicalRect::new(
                px(0.0),
                px(index as f32 * ROW_HEIGHT),
                px(VIEWPORT_WIDTH),
                px(ROW_HEIGHT - 2.0),
            ))
            .paint(PaintSpec {
                background: Color::WHITE,
                ..PaintSpec::default()
            })
            .build(
                app.app_mut().window_mut(window).expect("window").tree_mut(),
                container,
            )
            .expect("row");
        rows.push(row);
    }
    rows
}

fn mount_scroller(app: &mut TestApp) -> (NodeId, ScrollHandle, Vec<NodeId>) {
    let window = app.window_id();
    let container = clipped_container(app);
    let handle = app
        .app_mut()
        .make_scroll(window, container, ScrollConfig::default())
        .expect("scroll container");
    app.app_mut()
        .set_scroll_content(
            &handle,
            LogicalSize::new(px(VIEWPORT_WIDTH), px(CONTENT_HEIGHT)),
        )
        .expect("content");
    let rows = mount_rows(app, container);
    let _ = app.drain().expect("warm frame");
    let _ = app.drain().expect("warm frame 2");
    (container, handle, rows)
}

fn wait_until(mut predicate: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if predicate() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    predicate()
}

fn converge_scroll(app: &mut TestApp, window: WindowId) -> Option<FrameOutcome> {
    for _ in 0..8 {
        let outcome = app.app_mut().frame(window).expect("window").expect("frame");
        if matches!(outcome, FrameOutcome::Committed(_)) {
            return Some(outcome);
        }
    }
    None
}

fn wheel(app: &mut TestApp, lines: f32) -> InputOutcome {
    app.inject(InputEvent::scroll_lines(
        LogicalPoint::new(px(200.0), px(100.0)),
        LogicalPoint::new(px(0.0), px(-lines)),
        Modifiers::empty(),
    ))
}

fn slot_of(app: &TestApp, window: WindowId, container: NodeId) -> u32 {
    let slot = cached_slot(app, window, container);
    assert_ne!(slot, 0, "滚动容器必须先被绘制并拿到载荷槽位");
    slot
}

fn cached_slot(app: &TestApp, window: WindowId, container: NodeId) -> u32 {
    app.app()
        .window(window)
        .expect("window")
        .tree()
        .scroll_slot_cached(container)
}

fn offset_of(app: &TestApp, window: WindowId, container: NodeId) -> f32 {
    let tree = app.app().window(window).expect("window").tree();
    tree.scroll_slot(container)
        .expect("scroll slot")
        .offset
        .y
        .value()
}

fn reported(window: WindowId, slot: u32) -> Option<[f32; 2]> {
    crate::render::compositor_thread::compositor()
        .motion_report(window)
        .and_then(|report| report.scroll_for(slot))
}

fn handoffs(app: &TestApp, window: WindowId) -> usize {
    app.app()
        .window(window)
        .expect("window")
        .scroll_handoffs()
        .len()
}

#[test]
fn a_wheel_hands_the_scroll_offset_to_the_compositor_and_the_ui_goes_idle() {
    let _guard = crate::render::windows::device::gpu_test_lock();
    let mut app = scroller_app();
    let sink = attach_sink(&mut app);
    let (container, _handle, _rows) = mount_scroller(&mut app);
    let window = app.window_id();
    let slot = slot_of(&app, window, container);
    let hook_calls = Rc::new(Cell::new(0u32));
    let counted = Rc::clone(&hook_calls);
    app.app_mut().on_frame(move |_| {
        counted.set(counted.get() + 1);
    });

    let outcome = wheel(&mut app, WHEEL_LINES);
    assert!(outcome.hit.is_some(), "滚轮必须命中滚动容器");
    assert_eq!(
        offset_of(&app, window, container),
        TARGET,
        "UI 权威滚动偏移必须立刻是目标值"
    );
    assert_eq!(handoffs(&app, window), 1, "滚轮必须把显示推进交给合成器");

    let handoff = app.app_mut().frame(window).expect("window").expect("frame");
    assert!(
        matches!(handoff, FrameOutcome::Committed(_)),
        "交棒帧必须提交（把滑轨与偏移发给合成器）：{handoff:?}"
    );
    let frames_at_handoff = sink.frames();
    let composited = app.app_mut().frame(window).expect("window").expect("frame");
    assert!(
        matches!(composited, FrameOutcome::Idle),
        "交棒之后 UI 帧必须是空闲（滚动全部由合成器推进）：{composited:?}"
    );
    app.app_mut().run_frame_hook();
    let hook_before = hook_calls.get();
    assert!(
        wait_until(|| sink.frames() >= frames_at_handoff + 4),
        "合成线程必须按 120 Hz 固定间隔轮询出滚动帧（8.33 ms，与 vsync 解耦）（{} -> {}）",
        frames_at_handoff,
        sink.frames()
    );
    app.app_mut().run_frame_hook();
    assert_eq!(
        hook_calls.get(),
        hook_before,
        "合成器推进滚动期间不得触发 UI 帧 hook"
    );
    let progress: Vec<f32> = sink
        .scrolls()
        .iter()
        .filter_map(|(_, offsets)| offsets.get(slot as usize).map(|offset| offset[1]))
        .collect();
    assert!(
        progress.iter().any(|value| *value < -8.0),
        "必须出现中段偏移帧：{progress:?}"
    );
    assert!(
        progress.iter().any(|value| *value > -TARGET + 8.0),
        "必须出现接近目标的偏移帧：{progress:?}"
    );
    let mut monotonic = true;
    let mut previous = 0.0f32;
    for value in &progress {
        if *value > previous + 0.001 {
            monotonic = false;
        }
        previous = *value;
    }
    assert!(monotonic, "合成器求值的滚动偏移必须单调推进：{progress:?}");

    assert!(
        wait_until(|| crate::render::compositor_thread::compositor()
            .motion_report(window)
            .is_some_and(|report| report.done)),
        "滚动滑轨必须收敛到完成"
    );
    let report = crate::render::compositor_thread::compositor()
        .motion_report(window)
        .expect("report");
    assert_eq!(
        report.scroll_for(slot),
        Some([0.0, TARGET]),
        "报告终值必须是 UI 权威目标偏移"
    );
    let converge = converge_scroll(&mut app, window);
    assert!(
        converge.is_some(),
        "完成通知之后必须跑一帧收敛（motion_completed 可能下一帧才被取走）"
    );
    assert_eq!(
        offset_of(&app, window, container),
        TARGET,
        "收敛后 UI 权威偏移必须精确落在目标值"
    );
    assert_eq!(handoffs(&app, window), 0, "收敛之后不得再留交棒状态");
}

#[test]
fn compositor_scroll_pixels_match_the_ui_authoritative_offset() {
    let _guard = crate::render::windows::device::gpu_test_lock();
    let mut app = scroller_app();
    let sink = attach_sink(&mut app);
    let (container, _handle, _rows) = mount_scroller(&mut app);
    let window = app.window_id();
    let slot = slot_of(&app, window, container);
    let _ = wheel(&mut app, WHEEL_LINES);
    let _ = app.app_mut().frame(window).expect("window").expect("frame");
    assert!(
        wait_until(|| sink
            .scrolls()
            .iter()
            .any(|(_, offsets)| offsets[slot as usize][1] < -12.0)),
        "必须先出现中段滚动偏移"
    );
    let full = sink.take_full().expect("必须有一帧携带节点 chunk");
    let latest = sink.take_latest().expect("必须有一帧滚动载荷");
    let (surface, _scale) = sink.surface();
    let offsets = latest.payload.scroll().to_vec();
    let clips = latest.payload.scroll_clip().to_vec();
    assert!(
        offsets[slot as usize][1] < -12.0,
        "前置条件：合成器载荷必须携带中段滚动偏移"
    );
    let mut payload = latest.payload;
    payload.absorb(full.payload);
    let compositor_pixels =
        crate::test_support::pixels::render_payload(app.app(), surface, &payload)
            .expect("render compositor scroll frame");

    let mut reference = scroller_app();
    let (_reference_container, _reference_handle, _reference_rows) = mount_scroller(&mut reference);
    let reference_window = reference.window_id();
    let view = reference.app().window(reference_window).expect("window");
    let buffer = view.instance_buffer().expect("inline instance buffer");
    let mut reference_payload =
        crate::render::frame::FramePayload::full(buffer, offsets.clone(), clips.clone());
    reference_payload.set_palette(Some(view.tree().chains().palette_payload()));
    let reference_pixels =
        crate::test_support::pixels::render_payload(reference.app(), surface, &reference_payload)
            .expect("render authoritative scroll frame");
    assert_eq!(compositor_pixels.width, reference_pixels.width);
    let diff =
        crate::test_support::pixels::compare_pixels(&compositor_pixels, &reference_pixels, &[]);
    assert_eq!(
        diff.span, 0,
        "合成器滚动帧与 UI 权威偏移帧必须逐像素一致（Δ={} @ {:?}）",
        diff.span, diff.at
    );
    let mut unscrolled_offsets = offsets;
    unscrolled_offsets[slot as usize] = [0.0, 0.0];
    let mut unscrolled_payload =
        crate::render::frame::FramePayload::full(buffer, unscrolled_offsets, clips);
    unscrolled_payload.set_palette(Some(view.tree().chains().palette_payload()));
    let before =
        crate::test_support::pixels::render_payload(reference.app(), surface, &unscrolled_payload)
            .expect("render unscrolled frame");
    let unscrolled = crate::test_support::pixels::compare_pixels(&compositor_pixels, &before, &[]);
    assert!(
        unscrolled.span > 0,
        "前置条件：中段滚动帧必须与未滚动画面不同（否则 A/B 无意义）"
    );
}

#[test]
fn a_click_after_a_compositor_scroll_hits_the_visual_row() {
    let _guard = crate::render::windows::device::gpu_test_lock();
    let mut app = scroller_app();
    attach_sink(&mut app);
    let (container, _handle, rows) = mount_scroller(&mut app);
    let window = app.window_id();
    let slot = slot_of(&app, window, container);
    let _ = wheel(&mut app, WHEEL_LINES);
    let _ = app.app_mut().frame(window).expect("window").expect("frame");
    assert!(
        wait_until(|| reported(window, slot).is_some_and(|value| value[1] > 24.0)),
        "必须先出现中段滚动偏移"
    );
    assert!(
        wait_until(|| crate::render::compositor_thread::compositor()
            .motion_report(window)
            .is_some_and(|report| report.done)),
        "滚动滑轨必须收敛到完成（收敛后偏移是确定值，命中行号不随报告采样时刻抖动）"
    );
    let converge = converge_scroll(&mut app, window);
    assert!(
        converge.is_some(),
        "滚动收敛帧必须提交（motion_completed 可能下一帧才被取走）"
    );
    let scrolled = offset_of(&app, window, container);
    assert_eq!(scrolled, TARGET, "收敛后 UI 权威偏移必须精确落在目标值");
    let point = LogicalPoint::new(px(200.0), px(100.0));
    app.inject(InputEvent::PointerMove {
        position: point,
        modifiers: Modifiers::empty(),
        timestamp: Instant::now(),
    });
    let scrolled = offset_of(&app, window, container);
    assert!(
        scrolled >= 16.0,
        "前置条件：命中必须发生在视觉已滚动之后（实际 {scrolled}）"
    );
    let visual_row = ((100.0 + scrolled) / ROW_HEIGHT).floor() as usize;
    let layout_row = (100.0 / ROW_HEIGHT) as usize;
    assert_ne!(
        visual_row, layout_row,
        "前置条件：视觉行号必须与未滚动的布局行号不同"
    );
    assert!(
        (100.0 + scrolled) % ROW_HEIGHT < ROW_HEIGHT - 2.0,
        "前置条件：命中点必须落在行矩形内（不在行间 2 px 间隙）"
    );
    let hit = app.probe().hit(point).expect("视口内的点必须命中").node;
    let tree = app.app().window(window).expect("window").tree();
    assert_eq!(
        hit,
        rows[visual_row],
        "命中必须落在视觉行 {visual_row}（未滚动的布局行是 {layout_row}，\
         视觉偏移 {scrolled}，容器子树 {:?}，期望行子树 {:?}）",
        tree.subtree_bounds(container),
        tree.subtree_bounds(rows[visual_row])
    );
    assert!(app.probe().hit(point).is_some(), "重复命中必须稳定");
    let outside = LogicalPoint::new(px(200.0), px(240.0));
    let outside_hit = app.probe().hit(outside).map(|hit| hit.node);
    assert!(
        outside_hit.is_none_or(|node| !rows.contains(&node)),
        "视口之外（裁剪区外）不得命中任何被滚动的行"
    );
}

#[test]
fn a_second_wheel_starts_from_the_reported_offset() {
    let _guard = crate::render::windows::device::gpu_test_lock();
    let mut app = scroller_app();
    attach_sink(&mut app);
    let (container, _handle, _rows) = mount_scroller(&mut app);
    let window = app.window_id();
    let slot = slot_of(&app, window, container);
    let _ = wheel(&mut app, WHEEL_LINES);
    let _ = app.app_mut().frame(window).expect("window").expect("frame");
    assert!(
        wait_until(|| reported(window, slot).is_some_and(|value| value[1] > 20.0)),
        "必须先出现中段滚动偏移"
    );
    let mid = reported(window, slot).expect("mid report")[1];
    app.inject(InputEvent::PointerMove {
        position: LogicalPoint::new(px(200.0), px(100.0)),
        modifiers: Modifiers::empty(),
        timestamp: Instant::now(),
    });
    let _ = wheel(&mut app, 1.0);
    let target = app.app().window(window).expect("window");
    let handoffs = target.scroll_handoffs();
    assert_eq!(handoffs.len(), 1);
    let from = handoffs[0].slide.from[1];
    assert!(
        (from - mid).abs() < 1.0,
        "续滚必须从合成器报告的当前视觉偏移起算（from={from}, reported={mid}）"
    );
    assert_eq!(
        handoffs[0].slide.to[1],
        TARGET + LINE_HEIGHT,
        "新滚动的目标必须在已应用目标之上继续累加"
    );
}

#[test]
fn a_programmatic_scroll_ends_the_slide_immediately() {
    let _guard = crate::render::windows::device::gpu_test_lock();
    let mut app = scroller_app();
    attach_sink(&mut app);
    let (container, handle, _rows) = mount_scroller(&mut app);
    let window = app.window_id();
    let _ = wheel(&mut app, WHEEL_LINES);
    let _ = app.app_mut().frame(window).expect("window").expect("frame");
    assert_eq!(handoffs(&app, window), 1, "前置条件：滚轮已交棒");
    app.app_mut()
        .scroll_to(&handle, LogicalPoint::new(px(0.0), px(40.0)))
        .expect("programmatic scroll");
    assert_eq!(handoffs(&app, window), 0, "程序化滚动必须立刻接管显示");
    assert_eq!(offset_of(&app, window, container), 40.0);
    let frame = app.app_mut().frame(window).expect("window").expect("frame");
    assert!(matches!(frame, FrameOutcome::Committed(_)));
}

#[test]
fn a_virtual_list_keeps_the_ui_scroll_path() {
    let _guard = crate::render::windows::device::gpu_test_lock();
    let mut app = scroller_app();
    attach_sink(&mut app);
    let window = app.window_id();
    let container = clipped_container(&mut app);
    let list = app
        .app_mut()
        .make_virtual_list(
            window,
            container,
            VirtualListConfig {
                extent: px(ROW_HEIGHT),
                extents: None,
                overscan: 2,
                content_width: None,
            },
        )
        .expect("virtual list");
    app.app_mut()
        .set_virtual_items(&list, 1_000, |index| {
            NodeBuilder::boxed()
                .layout_override(LogicalRect::new(
                    px(0.0),
                    px(index as f32 * ROW_HEIGHT),
                    px(VIEWPORT_WIDTH),
                    px(ROW_HEIGHT),
                ))
                .paint(PaintSpec {
                    background: Color::WHITE,
                    ..PaintSpec::default()
                })
        })
        .expect("items");
    let _ = app.drain().expect("warm frame");
    let _ = wheel(&mut app, 1.0);
    assert_eq!(
        handoffs(&app, window),
        0,
        "虚拟列表必须重排窗口，交棒会让已挂载的行跑出视口 ⇒ 必须留在 UI 滚动路径"
    );
    let frame = app.app_mut().frame(window).expect("window").expect("frame");
    assert!(
        matches!(frame, FrameOutcome::Committed(_)),
        "回退路径必须由 UI 自己出帧重排：{frame:?}"
    );
}

#[test]
fn a_full_repaint_drops_the_slide_and_converges_to_the_target() {
    let _guard = crate::render::windows::device::gpu_test_lock();
    let mut app = scroller_app();
    attach_sink(&mut app);
    let (container, _handle, _rows) = mount_scroller(&mut app);
    let window = app.window_id();
    let slot = slot_of(&app, window, container);
    let _ = wheel(&mut app, WHEEL_LINES);
    let _ = app.app_mut().frame(window).expect("window").expect("frame");
    assert!(
        wait_until(|| reported(window, slot).is_some_and(|value| value[1] > 12.0)),
        "必须先出现中段滚动偏移"
    );
    app.app_mut()
        .window_mut(window)
        .expect("window")
        .request_repaint();
    let _ = app.app_mut().frame(window).expect("window").expect("frame");
    let _ = app.app_mut().frame(window).expect("window").expect("frame");
    assert_eq!(
        handoffs(&app, window),
        0,
        "整帧重绘会重建槽位表 ⇒ 必须收敛并停止滑轨"
    );
    assert_eq!(
        offset_of(&app, window, container),
        TARGET,
        "收敛必须精确落到 UI 权威目标偏移"
    );
}

const TIMED_ROWS: usize = 10_000;

#[test]
fn a_compositor_scrolled_frame_costs_the_ui_no_more_than_two_microseconds() {
    let _guard = crate::render::windows::device::gpu_test_lock();
    let mut app = scroller_app();
    attach_sink(&mut app);
    let window = app.window_id();
    let container = clipped_container(&mut app);
    let handle = app
        .app_mut()
        .make_scroll(window, container, ScrollConfig::default())
        .expect("scroll container");
    app.app_mut()
        .set_scroll_content(
            &handle,
            LogicalSize::new(px(VIEWPORT_WIDTH), px(TIMED_ROWS as f32 * ROW_HEIGHT)),
        )
        .expect("content");
    mount_rows_count(&mut app, container, TIMED_ROWS);
    for _ in 0..16 {
        let _ = app.drain().expect("warm frame");
        if cached_slot(&app, window, container) != 0 {
            break;
        }
    }
    let slot = slot_of(&app, window, container);

    let dispatch_started = Instant::now();
    let _ = wheel(&mut app, WHEEL_LINES);
    let dispatch = dispatch_started.elapsed();
    let handoff_started = Instant::now();
    let handoff_frame = app.app_mut().frame(window).expect("window").expect("frame");
    let handoff = handoff_started.elapsed();
    assert!(matches!(handoff_frame, FrameOutcome::Committed(_)));
    assert!(
        wait_until(|| sink_progress(window, slot)),
        "合成器必须已经在推进滚动"
    );
    let mut samples: Vec<Duration> = Vec::with_capacity(32);
    for _ in 0..32 {
        let started = Instant::now();
        let outcome = app.app_mut().frame(window).expect("window").expect("frame");
        samples.push(started.elapsed());
        assert!(
            matches!(outcome, FrameOutcome::Idle),
            "合成器滚动期间 UI 每次泵都必须空闲（不得为滚动出帧）：{outcome:?}"
        );
    }
    samples.sort();
    let p50 = samples[samples.len() / 2];
    let p95 = samples[samples.len() * 95 / 100];
    #[cfg(not(debug_assertions))]
    assert!(
        p50.as_nanos() <= 2_000 && p95.as_nanos() <= 2_000,
        "滚动帧 UI CPU 必须 ≤2 µs（p50 = {} ns，p95 = {} ns，滚轮派发 = {} ns）",
        p50.as_nanos(),
        p95.as_nanos(),
        dispatch.as_nanos()
    );
    #[cfg(debug_assertions)]
    assert!(
        p50.as_micros() <= 200,
        "调试构建的松弛门禁：滚动帧 UI CPU p50 = {} µs（滚轮派发 {} µs）",
        p50.as_micros(),
        dispatch.as_micros()
    );
    #[cfg(not(debug_assertions))]
    assert!(
        dispatch.as_micros() <= 500,
        "滚轮派发本身不得成为瓶颈：{} µs",
        dispatch.as_micros()
    );
    eprintln!(
        "p6b3: 滚动帧 UI CPU p50={} ns p95={} ns；滚轮派发={} ns；交棒帧={} ns；行数={TIMED_ROWS}",
        p50.as_nanos(),
        p95.as_nanos(),
        dispatch.as_nanos(),
        handoff.as_nanos()
    );
}

fn sink_progress(window: WindowId, slot: u32) -> bool {
    reported(window, slot).is_some_and(|value| value[1] > 4.0)
}
