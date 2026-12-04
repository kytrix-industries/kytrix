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
        canvas::Canvas,
        color::Color,
        primitive::{Quad, QuadPaint},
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
    palette_frames: AtomicUsize,
    scrolls: Mutex<Vec<(Plan, Vec<[f32; 2]>)>>,
    full: Mutex<Option<FrameRequest>>,
    latest: Mutex<Option<FrameRequest>>,
    surface: Mutex<Option<((u32, u32), f32)>>,
}

impl ScrollSink {
    fn frames(&self) -> usize {
        self.frames.load(Ordering::Acquire)
    }

    fn palette_frames(&self) -> usize {
        self.palette_frames.load(Ordering::Acquire)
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
        if request.payload.palette().is_some() {
            self.palette_frames.fetch_add(1, Ordering::AcqRel);
        }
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

fn row_gray(index: usize) -> u8 {
    16u8.wrapping_add(((index.wrapping_mul(7)) % 200) as u8)
}

fn row_color(index: usize) -> Color {
    let value = f32::from(row_gray(index)) / 255.0;
    Color::srgb(value, value, value, 1.0)
}

fn mount_virtual_colored(
    app: &mut TestApp,
    count: usize,
) -> (NodeId, crate::interaction::VirtualList) {
    let window = app.window_id();
    let container = clipped_container(app);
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
        .set_virtual_items(&list, count, move |index| {
            NodeBuilder::boxed()
                .layout_override(LogicalRect::new(
                    px(0.0),
                    px(index as f32 * ROW_HEIGHT),
                    px(VIEWPORT_WIDTH),
                    px(ROW_HEIGHT),
                ))
                .paint(PaintSpec {
                    background: row_color(index),
                    ..PaintSpec::default()
                })
        })
        .expect("items");
    for _ in 0..4 {
        let _ = app.drain().expect("warm frame");
    }
    (container, list)
}

#[test]
fn a_virtual_list_hands_off_and_keeps_every_visible_row_mounted() {
    let _guard = crate::render::windows::device::gpu_test_lock();
    let mut app = scroller_app();
    let sink = attach_sink(&mut app);
    let (container, list) = mount_virtual_colored(&mut app, 10_000);
    let window = app.window_id();
    let slot = slot_of(&app, window, container);
    let before = app.app().virtual_list_state(&list).expect("virtual state");
    let _ = wheel(&mut app, WHEEL_LINES);
    assert_eq!(
        handoffs(&app, window),
        1,
        "虚拟列表在挂载窗口覆盖目标偏移范围时必须交棒"
    );
    let after = app.app().virtual_list_state(&list).expect("virtual state");
    assert!(
        after.mounted > before.mounted,
        "交棒前必须把挂载窗口扩到覆盖目标偏移范围（{} -> {}）",
        before.mounted,
        after.mounted
    );
    let handoff = app.app_mut().frame(window).expect("window").expect("frame");
    assert!(
        matches!(handoff, FrameOutcome::Committed(_)),
        "虚拟列表交棒帧必须提交：{handoff:?}"
    );
    for _ in 0..4 {
        let outcome = app.app_mut().frame(window).expect("window").expect("frame");
        assert!(
            matches!(outcome, FrameOutcome::Idle),
            "交棒期间 UI 泵必须空闲：{outcome:?}"
        );
    }
    let (surface, scale) = sink.surface();
    let _ = (surface, scale);
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut inspected = 0usize;
    while Instant::now() < deadline && inspected == 0 {
        let Some(latest) = sink.take_latest() else {
            std::thread::sleep(Duration::from_millis(5));
            continue;
        };
        let offsets = latest.payload.scroll().to_vec();
        let offset = -offsets[slot as usize][1];
        if offset < 12.0 {
            continue;
        }
        let (mounted, first, last) = {
            let tree = app.app().window(window).expect("window").tree();
            let slot = tree.virtual_slot(container).expect("virtual slot");
            (
                slot.mounted.len(),
                slot.mounted.first().map(|(index, _)| *index).unwrap_or(0),
                slot.mounted.last().map(|(index, _)| *index).unwrap_or(0),
            )
        };
        let viewport = crate::interaction::scroll::viewport(
            app.app().window(window).expect("window").tree(),
            container,
        )
        .size;
        let visible = crate::interaction::virtual_list::visible_window(
            app.app()
                .window(window)
                .expect("window")
                .tree()
                .virtual_slot(container)
                .expect("virtual slot"),
            px(offset / scale),
            viewport.height,
        );
        assert!(
            visible.start >= first && visible.end <= last + 1,
            "中段偏移 {offset} 的可见窗口 {visible:?} 必须完全落在挂载窗口 {first}..{} 内（不丢行/不空白）",
            last + 1
        );
        let count: usize = latest
            .payload
            .ops()
            .iter()
            .map(|op| match *op {
                crate::paint::instance::FrameOp::Instances { len, .. } => len as usize,
                _ => 1,
            })
            .sum();
        assert!(
            count >= visible.end - visible.start,
            "载荷 op 实例数必须覆盖可见行（{} vs {}）",
            count,
            visible.end - visible.start
        );
        assert!(mounted >= visible.end - visible.start);
        inspected = visible.end - visible.start;
    }
    assert!(
        inspected >= 4,
        "必须在中段滚动帧上验证至少 4 行可见窗口（实际 {inspected}）"
    );
    pump_until_done(window, slot);
    let mut converged = false;
    for _ in 0..12 {
        if matches!(
            app.app_mut().frame(window).expect("window").expect("frame"),
            FrameOutcome::Committed(_)
        ) {
            converged = true;
            break;
        }
    }
    assert!(converged, "收敛帧必须提交");
    assert_eq!(
        offset_of(&app, window, container),
        TARGET,
        "收敛必须精确落到虚拟列表目标偏移"
    );
    let state = app.app().virtual_list_state(&list).expect("virtual state");
    assert_eq!(
        state.mounted,
        state.last - state.first,
        "收敛后挂载窗口必须回到可见窗口（临时持有的越界行必须卸载）"
    );
    let indices = mounted_indices(&app, window, container);
    assert_eq!(
        indices.len(),
        state.mounted,
        "挂载表必须与状态一致：{indices:?}"
    );
    for pair in indices.windows(2) {
        assert_eq!(pair[1], pair[0] + 1, "挂载行必须连续且无重复：{indices:?}");
    }
}

fn mounted_indices(app: &TestApp, window: WindowId, container: NodeId) -> Vec<usize> {
    app.app()
        .window(window)
        .expect("window")
        .tree()
        .virtual_slot(container)
        .map(|slot| slot.mounted.iter().map(|(index, _)| *index).collect())
        .unwrap_or_default()
}
#[test]
fn a_full_repaint_re_arms_the_slide_from_the_visual_offset_without_jumping() {
    let _guard = crate::render::windows::device::gpu_test_lock();
    let mut app = scroller_app();
    attach_sink(&mut app);
    let (container, _handle, _rows) = mount_scroller(&mut app);
    let window = app.window_id();
    let slot = slot_of(&app, window, container);
    let boxed = Rc::new(Cell::new(0u32));
    let hook_calls = Rc::clone(&boxed);
    app.app_mut().on_frame(move |_| {
        hook_calls.set(hook_calls.get() + 1);
    });
    let _ = wheel(&mut app, WHEEL_LINES);
    let _ = app.app_mut().frame(window).expect("window").expect("frame");
    assert!(
        wait_until(|| reported(window, slot).is_some_and(|value| value[1] > 12.0)),
        "必须先出现中段滚动偏移"
    );
    let visual_before = offset_of(&app, window, container);
    app.app_mut()
        .window_mut(window)
        .expect("window")
        .request_repaint();
    let _ = app.app_mut().frame(window).expect("window").expect("frame");
    let resumed = offset_of(&app, window, container);
    assert_eq!(
        handoffs(&app, window),
        1,
        "整帧重绘会重建槽位表 ⇒ 必须用新槽位重新交棒（否则画面停在半路）"
    );
    assert!(
        resumed >= visual_before && resumed < TARGET,
        "整帧重绘必须从视觉偏移续接，不得跳到目标（会跳变）：before={visual_before} after={resumed}"
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
        let _ = app.app_mut().frame(window).expect("window").expect("frame");
        if crate::render::compositor_thread::compositor()
            .motion_report(window)
            .is_some_and(|report| report.done)
        {
            break;
        }
    }
    assert!(
        wait_until(|| {
            crate::render::compositor_thread::compositor()
                .motion_report(window)
                .is_some_and(|report| report.done)
        }),
        "续接的滑轨必须自行整定（合成器必须报告 done）"
    );
    for _ in 0..8 {
        let outcome = app.app_mut().frame(window).expect("window").expect("frame");
        if matches!(outcome, FrameOutcome::Committed(_)) {
            break;
        }
    }
    assert_eq!(handoffs(&app, window), 0, "收敛之后必须清空交棒");
    assert_eq!(
        offset_of(&app, window, container),
        TARGET,
        "收敛必须精确落到 UI 权威目标偏移"
    );
}

const TIMED_ROWS: usize = 10_000;

const NESTED_INNER_HEIGHT: f32 = 100.0;
const NESTED_INNER_TOP: f32 = 40.0;
const NESTED_INNER_CONTENT: f32 = 600.0;
const NESTED_OUTER_CONTENT: f32 = 900.0;

struct NestedScene {
    outer: NodeId,
    inner: NodeId,
    rows: Vec<NodeId>,
}

fn mount_nested(app: &mut TestApp) -> NestedScene {
    let window = app.window_id();
    let root = app.app().window(window).expect("window").tree().root();
    let mut outer_style = StyleBuilder::new()
        .size(px(VIEWPORT_WIDTH), px(VIEWPORT_HEIGHT))
        .relative()
        .build();
    outer_style.clip = Clip::Bounds;
    let outer = NodeBuilder::boxed()
        .style(outer_style)
        .paint(PaintSpec {
            background: Color::BLACK,
            ..PaintSpec::default()
        })
        .build(
            app.app_mut().window_mut(window).expect("window").tree_mut(),
            root,
        )
        .expect("outer container");
    let outer_handle = app
        .app_mut()
        .make_scroll(window, outer, ScrollConfig::default())
        .expect("outer scroll");
    app.app_mut()
        .set_scroll_content(
            &outer_handle,
            LogicalSize::new(px(VIEWPORT_WIDTH), px(NESTED_OUTER_CONTENT)),
        )
        .expect("outer content");
    let mut inner_style = StyleBuilder::new()
        .absolute()
        .left(px(0.0))
        .top(px(NESTED_INNER_TOP))
        .size(px(300.0), px(NESTED_INNER_HEIGHT))
        .build();
    inner_style.clip = Clip::Bounds;
    let inner = NodeBuilder::boxed()
        .style(inner_style)
        .paint(PaintSpec {
            background: Color::WHITE,
            ..PaintSpec::default()
        })
        .build(
            app.app_mut().window_mut(window).expect("window").tree_mut(),
            outer,
        )
        .expect("inner container");
    let inner_handle = app
        .app_mut()
        .make_scroll(window, inner, ScrollConfig::default())
        .expect("inner scroll");
    app.app_mut()
        .set_scroll_content(
            &inner_handle,
            LogicalSize::new(px(300.0), px(NESTED_INNER_CONTENT)),
        )
        .expect("inner content");
    let mut rows = Vec::new();
    for index in 0..(NESTED_INNER_CONTENT / ROW_HEIGHT) as usize {
        let row = NodeBuilder::boxed()
            .layout_override(LogicalRect::new(
                px(0.0),
                px(index as f32 * ROW_HEIGHT),
                px(300.0),
                px(ROW_HEIGHT - 2.0),
            ))
            .paint(PaintSpec {
                background: Color::WHITE,
                ..PaintSpec::default()
            })
            .build(
                app.app_mut().window_mut(window).expect("window").tree_mut(),
                inner,
            )
            .expect("nested row");
        rows.push(row);
    }
    let _ = app.drain().expect("warm frame");
    let _ = app.drain().expect("warm frame 2");
    NestedScene { outer, inner, rows }
}

fn pump_until_done(window: WindowId, slot: u32) {
    assert!(
        wait_until(|| {
            crate::render::compositor_thread::compositor()
                .motion_report(window)
                .is_some_and(|report| report.done && report.scroll_for(slot).is_some())
        }),
        "滑轨必须自行整定（合成器必须报告 done）"
    );
}

#[test]
fn a_nested_inner_scroll_hands_off_and_keeps_the_outer_offset() {
    let _guard = crate::render::windows::device::gpu_test_lock();
    let mut app = scroller_app();
    let sink = attach_sink(&mut app);
    let scene = mount_nested(&mut app);
    let window = app.window_id();
    let inner_slot = slot_of(&app, window, scene.inner);
    let outer_slot = slot_of(&app, window, scene.outer);
    let hook_calls = Rc::new(Cell::new(0u32));
    let counted = Rc::clone(&hook_calls);
    app.app_mut().on_frame(move |_| {
        counted.set(counted.get() + 1);
    });
    assert!(
        app.app()
            .window(window)
            .expect("window")
            .scroll_handoffs()
            .is_empty(),
        "前置条件：没有交棒"
    );
    let outcome = wheel(&mut app, WHEEL_LINES);
    let hit = outcome.hit.expect("滚轮必须命中的行或容器").node;
    assert_eq!(
        crate::interaction::scroll::scroll_ancestor(
            app.app().window(window).expect("window").tree(),
            hit
        )
        .map(|(node, _)| node),
        Some(scene.inner),
        "滚轮目标必须是内层滚动容器（最小滚动祖先）"
    );
    assert_eq!(
        offset_of(&app, window, scene.inner),
        WHEEL_LINES * LINE_HEIGHT,
        "UI 权威偏移必须立刻是目标值"
    );
    app.app_mut().run_frame_hook();
    let hook_before = hook_calls.get();
    let handoff = app.app_mut().frame(window).expect("window").expect("frame");
    assert!(
        matches!(handoff, FrameOutcome::Committed(_)),
        "交棒帧必须提交：{handoff:?}"
    );
    let frames_at_handoff = sink.frames();
    assert!(
        wait_until(|| sink.frames() >= frames_at_handoff + 4),
        "合成线程必须自出滚动帧（{} -> {}）",
        frames_at_handoff,
        sink.frames()
    );
    for _ in 0..8 {
        let outcome = app.app_mut().frame(window).expect("window").expect("frame");
        assert!(
            matches!(outcome, FrameOutcome::Idle),
            "嵌套内层滚动期间 UI 泵必须空闲：{outcome:?}"
        );
    }
    app.app_mut().run_frame_hook();
    assert_eq!(
        hook_calls.get(),
        hook_before,
        "嵌套交棒期间不得触发 UI 帧 hook"
    );
    let progress = sink
        .scrolls()
        .iter()
        .filter_map(|(_, offsets)| offsets.get(inner_slot as usize).copied())
        .map(|offset| offset[1])
        .fold(0.0f32, f32::min);
    assert!(
        progress < -12.0,
        "合成器必须推进内层槽位（最小载荷偏移 {progress}）"
    );
    let outer_seen = sink
        .scrolls()
        .iter()
        .filter_map(|(_, offsets)| offsets.get(outer_slot as usize).copied())
        .fold(0.0f32, |total, offset| total.abs().max(offset[1].abs()));
    assert_eq!(outer_seen, 0.0, "外层槽位不得随内层滚动移动（各自偏移）");
    pump_until_done(window, inner_slot);
    let mut converged = false;
    for _ in 0..8 {
        if matches!(
            app.app_mut().frame(window).expect("window").expect("frame"),
            FrameOutcome::Committed(_)
        ) {
            converged = true;
            break;
        }
    }
    assert!(converged, "收敛帧必须提交");
    assert_eq!(
        offset_of(&app, window, scene.outer),
        0.0,
        "外层滚动偏移必须保持 0"
    );
    assert_eq!(
        offset_of(&app, window, scene.inner),
        WHEEL_LINES * LINE_HEIGHT,
        "收敛必须精确落到内层目标偏移"
    );
    let point = LogicalPoint::new(px(100.0), px(100.0));
    app.inject(InputEvent::PointerMove {
        position: point,
        modifiers: Modifiers::empty(),
        timestamp: Instant::now(),
    });
    let scrolled = offset_of(&app, window, scene.inner);
    let local_y = 100.0 - NESTED_INNER_TOP;
    let visual_content = local_y + scrolled;
    let visual_index = (visual_content / ROW_HEIGHT).floor() as usize;
    let layout_index = (local_y / ROW_HEIGHT).floor() as usize;
    assert_ne!(
        visual_index, layout_index,
        "前置条件：视觉行号必须不同于未滚动的布局行号"
    );
    assert!(
        visual_content % ROW_HEIGHT < ROW_HEIGHT - 2.0,
        "前置条件：命中点必须落在行矩形内（不在行间 2 px 间隙）"
    );
    let hit = app.probe().hit(point).expect("内层视口内的点必须命中").node;
    assert_eq!(
        hit, scene.rows[visual_index],
        "嵌套内层滚动后点击必须命中视觉行 {visual_index}（布局行 {layout_index}，内层偏移 {scrolled}）"
    );
    let outside = LogicalPoint::new(px(100.0), px(NESTED_INNER_TOP - 10.0));
    let outside_hit = app.probe().hit(outside).map(|hit| hit.node);
    assert!(
        outside_hit.is_none_or(|node| !scene.rows.contains(&node)),
        "内层视口之外不得命中被滚动的行"
    );
}

struct OuterNestedScene {
    outer: NodeId,
    inner: NodeId,
    outer_rows: Vec<NodeId>,
    inner_rows: Vec<NodeId>,
    outer_handle: ScrollHandle,
    inner_handle: ScrollHandle,
}
fn mount_outer_nested(app: &mut TestApp) -> OuterNestedScene {
    let window = app.window_id();
    let root = app.app().window(window).expect("window").tree().root();
    let mut outer_style = StyleBuilder::new()
        .size(px(VIEWPORT_WIDTH), px(VIEWPORT_HEIGHT))
        .relative()
        .build();
    outer_style.clip = Clip::Bounds;
    let outer = NodeBuilder::boxed()
        .style(outer_style)
        .paint(PaintSpec {
            background: Color::BLACK,
            ..PaintSpec::default()
        })
        .build(
            app.app_mut().window_mut(window).expect("window").tree_mut(),
            root,
        )
        .expect("outer container");
    let outer_handle = app
        .app_mut()
        .make_scroll(window, outer, ScrollConfig::default())
        .expect("outer scroll");
    app.app_mut()
        .set_scroll_content(
            &outer_handle,
            LogicalSize::new(px(VIEWPORT_WIDTH), px(NESTED_OUTER_CONTENT)),
        )
        .expect("outer content");
    let mut outer_rows = Vec::new();
    for index in 0..(NESTED_OUTER_CONTENT / ROW_HEIGHT) as usize {
        let row = NodeBuilder::boxed()
            .layout_override(LogicalRect::new(
                px(0.0),
                px(index as f32 * ROW_HEIGHT),
                px(VIEWPORT_WIDTH),
                px(ROW_HEIGHT - 2.0),
            ))
            .paint(PaintSpec {
                background: row_color(index),
                ..PaintSpec::default()
            })
            .build(
                app.app_mut().window_mut(window).expect("window").tree_mut(),
                outer,
            )
            .expect("outer row");
        outer_rows.push(row);
    }
    let mut inner_style = StyleBuilder::new()
        .absolute()
        .left(px(0.0))
        .top(px(NESTED_INNER_TOP))
        .size(px(300.0), px(NESTED_INNER_HEIGHT))
        .build();
    inner_style.clip = Clip::Bounds;
    let inner = NodeBuilder::boxed()
        .style(inner_style)
        .paint(PaintSpec {
            background: Color::WHITE,
            ..PaintSpec::default()
        })
        .build(
            app.app_mut().window_mut(window).expect("window").tree_mut(),
            outer,
        )
        .expect("inner container");
    let inner_handle = app
        .app_mut()
        .make_scroll(window, inner, ScrollConfig::default())
        .expect("inner scroll");
    app.app_mut()
        .set_scroll_content(
            &inner_handle,
            LogicalSize::new(px(300.0), px(NESTED_INNER_CONTENT)),
        )
        .expect("inner content");
    let mut inner_rows = Vec::new();
    for index in 0..(NESTED_INNER_CONTENT / ROW_HEIGHT) as usize {
        let row = NodeBuilder::boxed()
            .layout_override(LogicalRect::new(
                px(0.0),
                px(index as f32 * ROW_HEIGHT),
                px(300.0),
                px(ROW_HEIGHT - 2.0),
            ))
            .paint(PaintSpec {
                background: Color::WHITE,
                ..PaintSpec::default()
            })
            .build(
                app.app_mut().window_mut(window).expect("window").tree_mut(),
                inner,
            )
            .expect("inner row");
        inner_rows.push(row);
    }
    for _ in 0..4 {
        let _ = app.drain().expect("warm frame");
    }
    OuterNestedScene {
        outer,
        inner,
        outer_rows,
        inner_rows,
        outer_handle,
        inner_handle,
    }
}

fn wheel_at(app: &mut TestApp, point: LogicalPoint, lines: f32) -> InputOutcome {
    app.inject(InputEvent::scroll_lines(
        point,
        LogicalPoint::new(px(0.0), px(-lines)),
        Modifiers::empty(),
    ))
}

const OUTER_POINT: (f32, f32) = (350.0, 100.0);
const OUTER_TARGET: f32 = WHEEL_LINES * LINE_HEIGHT;

#[test]
fn a_nested_outer_scroll_hands_off_while_the_inner_viewport_follows_without_drifting() {
    let _guard = crate::render::windows::device::gpu_test_lock();
    let mut app = scroller_app();
    let sink = attach_sink(&mut app);
    let scene = mount_outer_nested(&mut app);
    let window = app.window_id();
    let outer_slot = slot_of(&app, window, scene.outer);
    let inner_slot = slot_of(&app, window, scene.inner);
    let hook_calls = Rc::new(Cell::new(0u32));
    let counted = Rc::clone(&hook_calls);
    app.app_mut().on_frame(move |_| {
        counted.set(counted.get() + 1);
    });

    let outcome = wheel_at(
        &mut app,
        LogicalPoint::new(px(OUTER_POINT.0), px(OUTER_POINT.1)),
        WHEEL_LINES,
    );
    let hit = outcome.hit.expect("滚轮必须命中外层内容").node;
    assert_eq!(
        crate::interaction::scroll::scroll_ancestor(
            app.app().window(window).expect("window").tree(),
            hit
        )
        .map(|(node, _)| node),
        Some(scene.outer),
        "前置条件：命中点必须只属于外层滚动容器"
    );
    assert_eq!(offset_of(&app, window, scene.outer), OUTER_TARGET);
    assert_eq!(offset_of(&app, window, scene.inner), 0.0);
    assert_eq!(
        handoffs(&app, window),
        1,
        "外层滚动容器含嵌套后代时仍必须交棒（不得回退到 UI 每帧重绘）"
    );
    app.app_mut().run_frame_hook();
    let hook_before = hook_calls.get();
    let handoff = app.app_mut().frame(window).expect("window").expect("frame");
    assert!(
        matches!(handoff, FrameOutcome::Committed(_)),
        "外层交棒帧必须提交：{handoff:?}"
    );
    let frames_at_handoff = sink.frames();
    let mut baseline_full = None;
    assert!(
        wait_until(|| {
            baseline_full = sink.take_full();
            baseline_full.is_some()
        }),
        "合成器必须发布带 chunk 的首帧载荷"
    );
    let baseline_full = baseline_full.expect("首帧带 chunk 的载荷");
    assert!(
        wait_until(|| sink.frames() >= frames_at_handoff + 4),
        "合成线程必须自出外层滚动帧（{} -> {}）",
        frames_at_handoff,
        sink.frames()
    );
    for _ in 0..8 {
        let outcome = app.app_mut().frame(window).expect("window").expect("frame");
        assert!(
            matches!(outcome, FrameOutcome::Idle),
            "外层交棒期间 UI 泵必须空闲（嵌套后代不得触发整帧重绘）：{outcome:?}"
        );
    }
    app.app_mut().run_frame_hook();
    assert_eq!(
        hook_calls.get(),
        hook_before,
        "外层交棒期间不得触发 UI 帧 hook"
    );

    let scrolls = sink.scrolls();
    let outer_progress = scrolls
        .iter()
        .filter_map(|(_, offsets)| offsets.get(outer_slot as usize).copied())
        .map(|offset| offset[1])
        .fold(0.0f32, f32::min);
    let inner_progress = scrolls
        .iter()
        .filter_map(|(_, offsets)| offsets.get(inner_slot as usize).copied())
        .map(|offset| offset[1])
        .fold(0.0f32, f32::min);
    assert!(
        outer_progress < -12.0,
        "合成器必须推进外层槽位（最小载荷偏移 {outer_progress}）"
    );
    assert!(
        inner_progress < -12.0,
        "外层滚动必须带动嵌套内层槽位的累计偏移（最小载荷偏移 {inner_progress}）"
    );
    let mut single = false;
    for (_, offsets) in &scrolls {
        let Some(outer) = offsets.get(outer_slot as usize) else {
            continue;
        };
        let Some(inner) = offsets.get(inner_slot as usize) else {
            continue;
        };
        if outer[1] > -12.0 || outer[1] < -(OUTER_TARGET - 12.0) {
            continue;
        }
        assert!(
            (outer[1] - inner[1]).abs() <= 0.001,
            "累计偏移只能施加一次：外层 {outer:?} 与内层 {inner:?} 必须同值"
        );
        let _ = (&scene.outer_rows, &scene.inner_rows);
        single = true;
        break;
    }
    assert!(single, "必须存在中段外层滚动帧");

    let mid = sink.take_latest().expect("必须有中段滚动载荷");
    let mid_offsets = mid.payload.scroll().to_vec();
    let mid_clips = mid.payload.scroll_clip().to_vec();
    let delta = -mid_offsets[outer_slot as usize][1];
    assert!(delta > 12.0 && delta < OUTER_TARGET, "中段偏移 {delta}");
    assert_eq!(
        mid_offsets[inner_slot as usize][1], mid_offsets[outer_slot as usize][1],
        "内层槽位的载荷平移必须等于外层累计位移（一次）"
    );
    assert_eq!(
        mid_clips[outer_slot as usize],
        [0, 0, VIEWPORT_WIDTH as i32, VIEWPORT_HEIGHT as i32],
        "外层裁剪区不得随自身滚动移动"
    );
    let inner_clip = mid_clips[inner_slot as usize];
    let expected_top = (NESTED_INNER_TOP - delta).round().max(0.0) as i32;
    let expected_bottom = (NESTED_INNER_TOP + NESTED_INNER_HEIGHT - delta).round() as i32;
    assert_eq!(
        inner_clip,
        [0, expected_top, 300, expected_bottom],
        "内层视口不得漂移：裁剪区 = 外层视口 ∩（内层视口 − {delta}）（实际 {inner_clip:?}）"
    );

    let _ = app.app_mut().frame(window).expect("window").expect("frame");
    let reported_now = reported(window, outer_slot).expect("合成器报告")[1];
    let authoritative = offset_of(&app, window, scene.outer);
    assert!(
        (authoritative - reported_now).abs() <= 2.0,
        "hit/a11y 读取的权威偏移必须跟随合成器报告值（报告 {reported_now}，权威 {authoritative}）"
    );

    let (surface, _scale) = sink.surface();
    drop(mid);

    pump_until_done(window, outer_slot);
    let final_payload = sink
        .take_latest()
        .expect("交棒结束前必须发布最后一帧滚动载荷")
        .payload;
    let final_offsets = final_payload.scroll().to_vec();
    let final_clips = final_payload.scroll_clip().to_vec();
    assert_eq!(
        final_offsets[outer_slot as usize],
        [0.0, -OUTER_TARGET],
        "最后一帧滚动载荷必须精确落在外层目标偏移（逻辑与设备同值，dpr=1）"
    );
    assert_eq!(
        final_offsets[inner_slot as usize],
        [0.0, -OUTER_TARGET],
        "最后一帧内层槽位的累计位移必须正好等于外层目标偏移（只施加一次）"
    );
    let mut converged = false;
    for _ in 0..8 {
        if matches!(
            app.app_mut().frame(window).expect("window").expect("frame"),
            FrameOutcome::Committed(_)
        ) {
            converged = true;
            break;
        }
    }
    assert!(converged, "收敛帧必须提交");
    assert_eq!(handoffs(&app, window), 0, "收敛之后不得再留交棒");
    assert_eq!(
        offset_of(&app, window, scene.outer),
        OUTER_TARGET,
        "收敛必须精确落到外层目标偏移"
    );
    assert_eq!(
        offset_of(&app, window, scene.inner),
        0.0,
        "内层权威偏移不得随外层滚动漂移"
    );
    let slots = app
        .app()
        .window(window)
        .expect("window")
        .scroll_slots()
        .to_vec();
    let (authoritative_offsets, clips) = crate::test_support::pixels::painted_scroll_payload(
        &slots,
        app.app()
            .window(window)
            .expect("window")
            .device_pixel_ratio(),
    );
    assert_eq!(
        clips[inner_slot as usize], final_clips[inner_slot as usize],
        "收敛重绘后的内层裁剪区必须与交棒最后一帧一致（内层视口不漂移）"
    );
    assert_eq!(
        authoritative_offsets[outer_slot as usize],
        [0.0, -OUTER_TARGET],
        "重绘后外层槽位自身平移仍是绝对偏移（chunk 字节不含自身偏移）"
    );
    assert_eq!(
        authoritative_offsets[inner_slot as usize],
        [0.0, 0.0],
        "重绘后内层槽位不得再有累计位移（字节已按外层目标偏移烘焙）"
    );

    let mut final_frame = final_payload;
    final_frame.absorb(baseline_full.payload);
    let compositor_pixels =
        crate::test_support::pixels::render_payload(app.app(), surface, &final_frame)
            .expect("render final nested outer scroll frame");

    let mut reference = scroller_app();
    let reference_scene = mount_outer_nested(&mut reference);
    let reference_window = reference.window_id();
    reference
        .app_mut()
        .scroll_to(
            &reference_scene.outer_handle,
            LogicalPoint::new(px(0.0), px(OUTER_TARGET)),
        )
        .expect("reference outer scroll");
    let _ = reference.drain().expect("reference converged frame");
    let authoritative_pixels = {
        let view = reference.app().window(reference_window).expect("window");
        let reference_slots = view.scroll_slots().to_vec();
        let scale = view.device_pixel_ratio();
        crate::test_support::pixels::render_offscreen_painted(
            reference.app(),
            view,
            surface,
            scale,
            &reference_slots,
        )
        .expect("render converged authoritative frame")
    };
    let diff =
        crate::test_support::pixels::compare_pixels(&compositor_pixels, &authoritative_pixels, &[]);
    assert_eq!(
        diff.span, 0,
        "外层交棒的终帧与收敛后 UI 权威重绘必须逐像素一致（Δ={} @ {:?}）",
        diff.span, diff.at
    );

    let point = LogicalPoint::new(px(OUTER_POINT.0), px(OUTER_POINT.1));
    let visual_row = ((OUTER_POINT.1 + OUTER_TARGET) / ROW_HEIGHT).floor() as usize;
    let layout_row = (OUTER_POINT.1 / ROW_HEIGHT).floor() as usize;
    assert_ne!(
        visual_row, layout_row,
        "前置条件：视觉行号必须与布局行号不同"
    );
    let hit = app.probe().hit(point).expect("外层视口内的点必须命中").node;
    assert_eq!(
        hit, scene.outer_rows[visual_row],
        "外层滚动后点击必须命中视觉行 {visual_row}（布局行 {layout_row}，外层偏移 {OUTER_TARGET}）"
    );
    let inner_point = LogicalPoint::new(px(150.0), px(20.0));
    let inner_hit = app
        .probe()
        .hit(inner_point)
        .expect("内层视口内的点必须命中")
        .node;
    let inner_screen_top = NESTED_INNER_TOP - OUTER_TARGET;
    let inner_index = ((20.0 - inner_screen_top) / ROW_HEIGHT).floor() as usize;
    assert!(
        (20.0 - inner_screen_top) % ROW_HEIGHT < ROW_HEIGHT - 2.0,
        "前置条件：命中点必须落在内层行矩形内"
    );
    assert_eq!(
        inner_hit, scene.inner_rows[inner_index],
        "内层偏移为 0 时，内层内容必须按布局行命中（内层视口随外层上移，行号不得偏移）"
    );
    let outside = LogicalPoint::new(px(150.0), px(150.0));
    let outside_hit = app.probe().hit(outside).map(|hit| hit.node);
    assert!(
        outside_hit.is_none_or(|node| !scene.inner_rows.contains(&node)),
        "内层视口之外不得命中外层滚动带出的内层行"
    );
}

#[test]
fn repainting_nested_content_mid_handoff_rebakes_at_the_visual_offset_instead_of_double_shifting() {
    let _guard = crate::render::windows::device::gpu_test_lock();
    let mut app = scroller_app();
    let sink = attach_sink(&mut app);
    let scene = mount_outer_nested(&mut app);
    let window = app.window_id();
    let outer_slot = slot_of(&app, window, scene.outer);
    let inner_slot = slot_of(&app, window, scene.inner);
    let _ = wheel_at(
        &mut app,
        LogicalPoint::new(px(OUTER_POINT.0), px(OUTER_POINT.1)),
        WHEEL_LINES,
    );
    assert_eq!(handoffs(&app, window), 1, "前置条件：外层已交棒");
    let _ = app.app_mut().frame(window).expect("window").expect("frame");
    assert!(
        wait_until(|| reported(window, outer_slot).is_some_and(|value| value[1] > 12.0)),
        "前置条件：合成器已推进到中段"
    );
    let visual = -reported(window, outer_slot).expect("report")[1];
    let full_before = app
        .app()
        .window(window)
        .expect("window")
        .tree()
        .paint_counters()
        .full_frames;
    let inner_row = scene.inner_rows[3];
    app.app_mut()
        .window_mut(window)
        .expect("window")
        .tree_mut()
        .mark_paint(inner_row);
    let outcome = app.app_mut().frame(window).expect("window").expect("frame");
    assert!(
        matches!(outcome, FrameOutcome::Committed(_)),
        "交棒期间的嵌套内容重绘必须提交：{outcome:?}"
    );
    let full_after = app
        .app()
        .window(window)
        .expect("window")
        .tree()
        .paint_counters()
        .full_frames;
    assert!(
        full_after > full_before,
        "交棒期间重绘嵌套后代必须走整帧路径（否则累计偏移会二次施加）"
    );
    assert_eq!(
        handoffs(&app, window),
        1,
        "整帧重绘后必须从视觉偏移重新交棒"
    );
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut closest = f32::MAX;
    while Instant::now() < deadline && closest > 1.0 {
        app.app_mut().request_frame_hook();
        app.app_mut().run_frame_hook();
        let _ = app.app_mut().frame(window).expect("window").expect("frame");
        if let Some(request) = sink.take_latest() {
            let offsets = request.payload.scroll().to_vec();
            if let Some(inner) = offsets.get(inner_slot as usize).copied() {
                closest = closest.min(inner[1].abs());
            }
        }
    }
    assert!(
        closest <= 1.0,
        "重烘焙后内层载荷偏移必须从新的烘焙基准起算（视觉 {visual}，最小 |偏移| {closest}）"
    );
    pump_until_done(window, outer_slot);
    for _ in 0..8 {
        app.app_mut().request_frame_hook();
        app.app_mut().run_frame_hook();
        let _ = app.app_mut().frame(window).expect("window").expect("frame");
        if handoffs(&app, window) == 0 {
            break;
        }
    }
    assert_eq!(handoffs(&app, window), 0, "整帧重绘后仍然必须收敛");
    assert_eq!(
        offset_of(&app, window, scene.outer),
        OUTER_TARGET,
        "收敛必须精确落到外层目标偏移"
    );
    assert_eq!(offset_of(&app, window, scene.inner), 0.0);
}

fn mount_layer_scroller(app: &mut TestApp) -> (NodeId, ScrollHandle) {
    let window = app.window_id();
    let root = app.app().window(window).expect("window").tree().root();
    let panel = NodeBuilder::boxed()
        .style(
            StyleBuilder::new()
                .size(px(VIEWPORT_WIDTH), px(VIEWPORT_HEIGHT))
                .relative()
                .build(),
        )
        .build(
            app.app_mut().window_mut(window).expect("window").tree_mut(),
            root,
        )
        .expect("panel");
    let container = {
        let tree = app.app_mut().window_mut(window).expect("window").tree_mut();
        tree.set_style_patch(
            panel,
            crate::paint::style::StylePatch {
                opacity: Some(0.5),
                ..crate::paint::style::StylePatch::default()
            },
        );
        tree.force_full_paint();
        let mut style = StyleBuilder::new()
            .size(px(VIEWPORT_WIDTH), px(VIEWPORT_HEIGHT))
            .relative()
            .build();
        style.clip = Clip::Bounds;
        NodeBuilder::boxed()
            .style(style)
            .paint(PaintSpec {
                background: Color::BLACK,
                ..PaintSpec::default()
            })
            .build(tree, panel)
            .expect("layer scroll container")
    };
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
    mount_rows(app, container);
    for _ in 0..4 {
        let _ = app.drain().expect("warm frame");
    }
    (container, handle)
}

#[test]
fn a_scroll_inside_a_layer_group_hands_off_and_renders_the_scrolled_content() {
    let _guard = crate::render::windows::device::gpu_test_lock();
    let mut app = scroller_app();
    let sink = attach_sink(&mut app);
    let (container, _handle) = mount_layer_scroller(&mut app);
    let window = app.window_id();
    let slot = slot_of(&app, window, container);
    let layers = app
        .app()
        .window(window)
        .expect("window")
        .tree()
        .layers()
        .published();
    assert!(
        !layers.is_empty(),
        "前置条件：不透明度组必须产出离屏层（层内滚动才有意义）"
    );
    let _ = wheel(&mut app, WHEEL_LINES);
    let handoff = app.app_mut().frame(window).expect("window").expect("frame");
    assert!(
        matches!(handoff, FrameOutcome::Committed(_)),
        "层内滚动的交棒帧必须提交：{handoff:?}"
    );
    assert!(
        wait_until(|| sink
            .scrolls()
            .iter()
            .any(|(_, offsets)| offsets[slot as usize][1] < -12.0)),
        "合成器必须在层内推进滚动偏移"
    );
    let idle = app.app_mut().frame(window).expect("window").expect("frame");
    assert!(
        matches!(idle, FrameOutcome::Idle),
        "层内滚动期间 UI 泵必须空闲（层 target 由合成端载荷重录）：{idle:?}"
    );
    let latest = sink.take_latest().expect("必须有一帧层内滚动载荷");
    let (surface, _scale) = sink.surface();
    let offsets = latest.payload.scroll().to_vec();
    let clips = latest.payload.scroll_clip().to_vec();
    assert!(
        offsets[slot as usize][1] < -12.0,
        "前置条件：载荷必须携带中段层内偏移"
    );
    let mut scrolled_payload = latest.payload;
    scrolled_payload.absorb(sink.take_full().expect("首帧带 chunk 的载荷").payload);
    let scrolled =
        crate::test_support::pixels::render_payload(app.app(), surface, &scrolled_payload)
            .expect("render layer scroll frame");

    let mut reference = scroller_app();
    mount_layer_scroller(&mut reference);
    let reference_window = reference.window_id();
    let reference_view = reference.app().window(reference_window).expect("window");
    let buffer = reference_view
        .instance_buffer()
        .expect("inline instance buffer");
    let palette = Some(reference_view.tree().chains().palette_payload());
    let mut authoritative =
        crate::render::frame::FramePayload::full(buffer, offsets.clone(), clips.clone());
    authoritative.set_palette(palette.clone());
    crate::test_support::pixels::attach_layers(reference_view, &mut authoritative);
    let reference_pixels =
        crate::test_support::pixels::render_payload(reference.app(), surface, &authoritative)
            .expect("render authoritative layer frame");
    let mut unscrolled_offsets = offsets;
    unscrolled_offsets[slot as usize] = [0.0, 0.0];
    let mut unscrolled_payload = crate::render::frame::FramePayload::full(
        reference_view
            .instance_buffer()
            .expect("inline instance buffer"),
        unscrolled_offsets,
        clips,
    );
    unscrolled_payload.set_palette(palette);
    crate::test_support::pixels::attach_layers(reference_view, &mut unscrolled_payload);
    let before =
        crate::test_support::pixels::render_payload(reference.app(), surface, &unscrolled_payload)
            .expect("render unscrolled layer frame");
    let moved = crate::test_support::pixels::compare_pixels(&scrolled, &before, &[]);
    assert!(
        moved.span > 0,
        "层内滚动必须真的移动层 target 里的内容（否则重录没有发生）"
    );
    let diff = crate::test_support::pixels::compare_pixels(&scrolled, &reference_pixels, &[]);
    assert_eq!(
        diff.span, 0,
        "层内滚动帧与同偏移参考帧必须逐像素一致（Δ={} @ {:?}）",
        diff.span, diff.at
    );
}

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

const THUMB_WIDTH: f32 = 8.0;
const THUMB_HEIGHT: f32 = 20.0;

fn thumb_rect_for(offset: f32) -> LogicalRect {
    LogicalRect::new(px(0.0), px(offset * 0.5), px(THUMB_WIDTH), px(THUMB_HEIGHT))
}

fn mount_scroller_with_thumb(app: &mut TestApp) -> (NodeId, ScrollHandle, NodeId) {
    let (container, handle, _rows) = mount_scroller(app);
    let thumb = mount_thumb(app, container);
    for _ in 0..2 {
        let _ = app.drain().expect("thumb warm frame");
    }
    (container, handle, thumb)
}

fn mount_thumb(app: &mut TestApp, container: NodeId) -> NodeId {
    let window = app.window_id();
    let thumb = NodeBuilder::boxed()
        .layout_override(thumb_rect_for(0.0))
        .paint(PaintSpec {
            background: Color::WHITE,
            ..PaintSpec::default()
        })
        .build(
            app.app_mut().window_mut(window).expect("window").tree_mut(),
            container,
        )
        .expect("thumb");
    app.app_mut()
        .set_scroll_thumb(window, container, Some(thumb))
        .expect("thumb registry");
    thumb
}

fn thumb_layout(app: &TestApp, thumb: NodeId) -> LogicalRect {
    app.app()
        .window(app.window_id())
        .expect("window")
        .tree()
        .get(thumb)
        .expect("thumb node")
        .layout_override()
        .expect("thumb layout override")
        .rect
}

fn install_thumb_sync(app: &mut TestApp, thumbs: Vec<(ScrollHandle, NodeId)>) {
    app.app_mut().on_frame(move |app| {
        for (handle, thumb) in thumbs.iter().copied() {
            let Some(visual) = app.scroll_visual_offset(&handle) else {
                continue;
            };
            let rect = thumb_rect_for(visual.y.value());
            let Some(target) = app.window_mut(handle.window()) else {
                continue;
            };
            let tree = target.tree_mut();
            let current = tree
                .get(thumb)
                .ok()
                .and_then(|node| node.layout_override())
                .map(|layout| layout.rect);
            if current != Some(rect) {
                let _ =
                    tree.set_layout_override(thumb, Some(crate::layout::LayoutOverride::new(rect)));
            }
        }
    });
}

#[test]
fn the_thumb_tracks_the_compositor_offset_every_frame_while_the_rest_of_the_ui_stays_clean() {
    let _guard = crate::render::windows::device::gpu_test_lock();
    let mut app = scroller_app();
    let sink = attach_sink(&mut app);
    let (container, handle, thumb) = mount_scroller_with_thumb(&mut app);
    let window = app.window_id();
    let slot = slot_of(&app, window, container);
    install_thumb_sync(&mut app, vec![(handle, thumb)]);
    assert_eq!(thumb_layout(&app, thumb), thumb_rect_for(0.0));

    let _ = wheel(&mut app, WHEEL_LINES);
    assert_eq!(handoffs(&app, window), 1, "滚轮必须交棒");
    let handoff = app.app_mut().frame(window).expect("window").expect("frame");
    assert!(
        matches!(handoff, FrameOutcome::Committed(_)),
        "交棒帧必须提交：{handoff:?}"
    );
    let palette_before = sink.palette_frames();

    assert!(
        wait_until(|| reported(window, slot).is_some()),
        "合成器必须先发布第一帧滚动载荷"
    );
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut samples: Vec<(f32, LogicalRect)> = Vec::new();
    let mut thumb_frames = 0usize;
    while Instant::now() < deadline {
        if crate::render::compositor_thread::compositor()
            .motion_report(window)
            .is_some_and(|report| report.done && report.scroll_for(slot).is_some())
        {
            break;
        }
        let visual = app
            .app()
            .scroll_visual_offset(&handle)
            .map_or(0.0, |offset| offset.y.value());
        app.app_mut().request_frame_hook();
        app.app_mut().run_frame_hook();
        let outcome = app.app_mut().frame(window).expect("window").expect("frame");
        let visual_after = app
            .app()
            .scroll_visual_offset(&handle)
            .map_or(visual, |offset| offset.y.value());
        if matches!(outcome, FrameOutcome::Committed(_)) {
            thumb_frames += 1;
            let record = app.frame_record();
            if handoffs(&app, window) == 0 {
                break;
            }
            assert!(
                !record.delta.full,
                "thumb 帧不得整帧重绘（其余 UI 必须零帧）：{:?}",
                record.delta
            );
            assert_eq!(
                record.delta.chunks, 0,
                "thumb 位置走 chunk translate/palette 通道，不得重编码任何 chunk：{:?}",
                record.delta
            );
            assert_eq!(record.delta.scroll, 0, "thumb 帧不得重发滚动偏移");
            assert!(!record.damage_full, "thumb 帧的 damage 必须是局部矩形");
            let rect = thumb_layout(&app, thumb);
            let low = thumb_rect_for(visual.min(visual_after)).origin.y;
            let high = thumb_rect_for(visual.max(visual_after)).origin.y;
            assert!(
                rect.origin.y >= low - px(0.001) && rect.origin.y <= high + px(0.001),
                "thumb 位置/尺寸必须按合成器报告的视觉偏移更新：rect={rect:?} visual=[{visual}, {visual_after}]"
            );
            let window_view = app.app().window(window).expect("window");
            let tree = window_view.tree();
            let chunk = tree.chunk_of(thumb).expect("thumb chunk");
            let index = tree.chunks.chunk_translate(chunk);
            assert!(
                index != crate::paint::scene::CHUNK_TRANSLATE_NONE,
                "thumb 必须是外提 translate 的 chunk（否则每帧都要重编码字节）"
            );
            assert_eq!(
                tree.chains().translate_at(index),
                Some(rect.origin),
                "thumb chunk 的合成位移必须已推进到新位置（无需重编码）"
            );
            samples.push((visual_after, rect));
        }
    }
    assert!(
        samples.len() >= 3,
        "交棒期间必须至少按帧更新 3 次 thumb（实际 {}，提交帧 {thumb_frames}）",
        samples.len()
    );
    assert!(
        sink.palette_frames() >= palette_before + 2,
        "thumb 的合成位移必须经 palette/translate 通道逐帧发布（{} -> {}）",
        palette_before,
        sink.palette_frames()
    );
    for pair in samples.windows(2) {
        assert!(
            pair[1].1.origin.y >= pair[0].1.origin.y,
            "thumb 必须随滚动单调推进、不得跳回：{:?}",
            samples
        );
        assert!(
            pair[1].0 >= pair[0].0 - 0.001,
            "合成器报告的视觉偏移必须单调推进：{:?}",
            samples
        );
    }
    let last = samples.last().expect("samples").1;
    assert!(last.origin.y > px(0.0), "thumb 必须真的移动：{last:?}");

    pump_until_done(window, slot);
    for _ in 0..16 {
        app.app_mut().request_frame_hook();
        app.app_mut().run_frame_hook();
        let _ = app.app_mut().frame(window).expect("window").expect("frame");
        if handoffs(&app, window) == 0 && thumb_layout(&app, thumb) == thumb_rect_for(TARGET) {
            break;
        }
    }
    assert_eq!(handoffs(&app, window), 0, "收敛之后不得再留交棒");
    assert_eq!(
        thumb_layout(&app, thumb),
        thumb_rect_for(TARGET),
        "停止后 thumb 必须精确落在目标偏移对应的位置（不得跳变）"
    );
    assert_eq!(
        offset_of(&app, window, container),
        TARGET,
        "收敛必须精确落到 UI 权威目标偏移"
    );
    for _ in 0..4 {
        let idle = app.app_mut().frame(window).expect("window").expect("frame");
        assert!(
            matches!(idle, FrameOutcome::Idle),
            "滚动与 thumb 都收敛后 UI 必须空闲：{idle:?}"
        );
    }
    let _ = sink;
}

#[test]
fn an_interrupted_handoff_settles_the_thumb_on_the_authoritative_offset_without_jumping() {
    let _guard = crate::render::windows::device::gpu_test_lock();
    let mut app = scroller_app();
    let sink = attach_sink(&mut app);
    let (container, handle, thumb) = mount_scroller_with_thumb(&mut app);
    let window = app.window_id();
    let slot = slot_of(&app, window, container);
    install_thumb_sync(&mut app, vec![(handle, thumb)]);
    let _ = wheel(&mut app, WHEEL_LINES);
    assert_eq!(handoffs(&app, window), 1, "前置条件：滚轮已交棒");
    let _ = app.app_mut().frame(window).expect("window").expect("frame");
    assert!(
        wait_until(|| reported(window, slot).is_some_and(|value| value[1] > 4.0)),
        "前置条件：合成器已推进"
    );
    app.app_mut().request_frame_hook();
    app.app_mut().run_frame_hook();
    let _ = app.app_mut().frame(window).expect("window").expect("frame");
    let mid = thumb_layout(&app, thumb).origin.y;
    assert!(mid > px(0.0), "前置条件：thumb 已移动（{mid:?}）");

    let visual = app
        .app()
        .scroll_visual_offset(&handle)
        .expect("交棒期间必须有视觉偏移");
    let target = LogicalPoint::new(px(0.0), px(visual.y.value() + 8.0));
    app.app_mut()
        .scroll_to(&handle, target)
        .expect("程序化滚动必须中断交棒");
    assert_eq!(handoffs(&app, window), 0, "程序化滚动必须立刻结束交棒");
    for _ in 0..8 {
        app.app_mut().request_frame_hook();
        app.app_mut().run_frame_hook();
        let _ = app.app_mut().frame(window).expect("window").expect("frame");
        if thumb_layout(&app, thumb) == thumb_rect_for(target.y.value()) {
            break;
        }
    }
    assert_eq!(
        thumb_layout(&app, thumb),
        thumb_rect_for(target.y.value()),
        "中断后 thumb 必须停在权威偏移对应的位置"
    );
    assert!(
        thumb_layout(&app, thumb).origin.y >= mid,
        "向前中断后 thumb 不得跳回（mid {mid:?}）"
    );
    assert_eq!(offset_of(&app, window, container), target.y.value());
    for _ in 0..4 {
        let idle = app.app_mut().frame(window).expect("window").expect("frame");
        assert!(
            matches!(idle, FrameOutcome::Idle),
            "中断收敛后 UI 必须空闲：{idle:?}"
        );
    }
    let _ = sink;
}

#[test]
fn nested_scroll_containers_keep_separate_thumbs_during_each_handoff() {
    let _guard = crate::render::windows::device::gpu_test_lock();
    let mut app = scroller_app();
    let sink = attach_sink(&mut app);
    let scene = mount_outer_nested(&mut app);
    let window = app.window_id();
    let outer_slot = slot_of(&app, window, scene.outer);
    let inner_slot = slot_of(&app, window, scene.inner);
    let outer_thumb = mount_thumb(&mut app, scene.outer);
    let inner_thumb = mount_thumb(&mut app, scene.inner);
    install_thumb_sync(
        &mut app,
        vec![
            (scene.outer_handle, outer_thumb),
            (scene.inner_handle, inner_thumb),
        ],
    );
    let _ = app.drain().expect("thumb warm frame");
    assert_eq!(thumb_layout(&app, outer_thumb), thumb_rect_for(0.0));
    assert_eq!(thumb_layout(&app, inner_thumb), thumb_rect_for(0.0));

    let _ = wheel_at(
        &mut app,
        LogicalPoint::new(px(OUTER_POINT.0), px(OUTER_POINT.1)),
        WHEEL_LINES,
    );
    assert_eq!(handoffs(&app, window), 1, "外层滚动必须交棒（含嵌套内层）");
    let _ = app.app_mut().frame(window).expect("window").expect("frame");
    assert!(
        wait_until(|| reported(window, outer_slot).is_some_and(|value| value[1] > 6.0)),
        "合成器必须推进外层滚动"
    );
    let mut outer_moved = false;
    for _ in 0..24 {
        app.app_mut().request_frame_hook();
        app.app_mut().run_frame_hook();
        let _ = app.app_mut().frame(window).expect("window").expect("frame");
        let outer_rect = thumb_layout(&app, outer_thumb);
        assert_eq!(
            thumb_layout(&app, inner_thumb),
            thumb_rect_for(0.0),
            "外层交棒期间内层 thumb 不得被任何滚动推动（各自容器）"
        );
        if outer_rect.origin.y > px(1.0) {
            outer_moved = true;
            break;
        }
    }
    assert!(outer_moved, "外层 thumb 必须随外层交棒推进");
    assert!(
        crate::render::compositor_thread::compositor()
            .motion_report(window)
            .is_some_and(|report| report
                .scroll_for(inner_slot)
                .is_none_or(|value| value[1] == 0.0)),
        "内层槽位的报告偏移必须保持 0"
    );
    assert_eq!(offset_of(&app, window, scene.inner), 0.0);
    pump_until_done(window, outer_slot);
    for _ in 0..8 {
        app.app_mut().request_frame_hook();
        app.app_mut().run_frame_hook();
        let _ = app.app_mut().frame(window).expect("window").expect("frame");
        if handoffs(&app, window) == 0
            && thumb_layout(&app, outer_thumb) == thumb_rect_for(OUTER_TARGET)
        {
            break;
        }
    }
    assert_eq!(handoffs(&app, window), 0, "外层交棒必须收敛");
    assert_eq!(
        thumb_layout(&app, outer_thumb),
        thumb_rect_for(OUTER_TARGET),
        "外层 thumb 必须停在外层目标偏移"
    );
    assert_eq!(
        thumb_layout(&app, inner_thumb),
        thumb_rect_for(0.0),
        "内层 thumb 必须仍归零"
    );

    let inner_visual_before = app
        .app()
        .scroll_visual_offset(&scene.inner_handle)
        .map_or(0.0, |offset| offset.y.value());
    std::thread::sleep(Duration::from_millis(260));
    app.advance(Duration::from_millis(260));
    let outcome = wheel_at(
        &mut app,
        LogicalPoint::new(px(150.0), px(20.0)),
        WHEEL_LINES,
    );
    assert_eq!(
        crate::interaction::scroll::scroll_ancestor(
            app.app().window(window).expect("window").tree(),
            outcome.hit.expect("hit").node
        )
        .map(|(node, _)| node),
        Some(scene.inner),
        "前置条件：新一轮滚轮必须命中内层滚动容器"
    );
    assert_eq!(handoffs(&app, window), 1, "内层滚动也必须交棒");
    let inner_frame = app.app_mut().frame(window).expect("window").expect("frame");
    assert!(
        matches!(inner_frame, FrameOutcome::Committed(_)),
        "内层交棒帧必须提交：{inner_frame:?}"
    );
    assert!(
        wait_until(|| reported(window, inner_slot).is_some_and(|value| value[1] > 6.0)),
        "合成器必须推进内层滚动"
    );
    let mut inner_moved = false;
    for _ in 0..24 {
        app.app_mut().request_frame_hook();
        app.app_mut().run_frame_hook();
        let _ = app.app_mut().frame(window).expect("window").expect("frame");
        assert_eq!(
            thumb_layout(&app, outer_thumb),
            thumb_rect_for(OUTER_TARGET),
            "内层交棒期间外层 thumb 不得移动"
        );
        let inner_rect = thumb_layout(&app, inner_thumb);
        if inner_rect.origin.y > px(1.0) {
            inner_moved = true;
            break;
        }
    }
    assert!(inner_moved, "内层 thumb 必须随内层交棒推进");
    pump_until_done(window, inner_slot);
    for _ in 0..8 {
        app.app_mut().request_frame_hook();
        app.app_mut().run_frame_hook();
        let _ = app.app_mut().frame(window).expect("window").expect("frame");
        if handoffs(&app, window) == 0
            && thumb_layout(&app, inner_thumb) == thumb_rect_for(OUTER_TARGET)
        {
            break;
        }
    }
    assert_eq!(handoffs(&app, window), 0, "内层交棒必须收敛");
    assert_eq!(
        thumb_layout(&app, inner_thumb),
        thumb_rect_for(OUTER_TARGET),
        "内层 thumb 必须停在内层目标偏移（与外层各自独立）"
    );
    assert_eq!(offset_of(&app, window, scene.outer), OUTER_TARGET);
    assert_eq!(offset_of(&app, window, scene.inner), OUTER_TARGET);
    assert_eq!(inner_visual_before, 0.0);
    let _ = sink;
}

const TRIPLE_OUTER_CONTENT: f32 = 900.0;
const TRIPLE_OUTER_ROWS: usize = 45;
const TRIPLE_MIDDLE_LEFT: f32 = 20.0;
const TRIPLE_MIDDLE_TOP: f32 = 40.0;
const TRIPLE_MIDDLE_WIDTH: f32 = 200.0;
const TRIPLE_MIDDLE_HEIGHT: f32 = 120.0;
const TRIPLE_MIDDLE_CONTENT: f32 = 500.0;
const TRIPLE_MIDDLE_ROWS: usize = 25;
const TRIPLE_INNER_LEFT: f32 = 10.0;
const TRIPLE_INNER_TOP: f32 = 30.0;
const TRIPLE_INNER_WIDTH: f32 = 150.0;
const TRIPLE_INNER_HEIGHT: f32 = 60.0;
const TRIPLE_INNER_CONTENT: f32 = 400.0;
const TRIPLE_INNER_ROWS: usize = 20;
const TRIPLE_OUTER_POINT: (f32, f32) = (350.0, 100.0);

struct TripleNestedScene {
    outer: NodeId,
    middle: NodeId,
    inner: NodeId,
    outer_rows: Vec<NodeId>,
    middle_rows: Vec<NodeId>,
    inner_rows: Vec<NodeId>,
    outer_handle: ScrollHandle,
}

fn triple_row(app: &mut TestApp, parent: NodeId, index: usize, width: f32, color: Color) -> NodeId {
    let window = app.window_id();
    NodeBuilder::boxed()
        .layout_override(LogicalRect::new(
            px(0.0),
            px(index as f32 * ROW_HEIGHT),
            px(width),
            px(ROW_HEIGHT - 2.0),
        ))
        .paint(PaintSpec {
            background: color,
            ..PaintSpec::default()
        })
        .build(
            app.app_mut().window_mut(window).expect("window").tree_mut(),
            parent,
        )
        .expect("triple row")
}

fn triple_middle_color(index: usize) -> Color {
    Color::srgb(0.18 + (index % 4) as f32 * 0.06, 0.42, 0.72, 1.0)
}

fn triple_inner_color(index: usize) -> Color {
    Color::srgb(0.82, 0.24 + (index % 5) as f32 * 0.08, 0.36, 1.0)
}

fn mount_triple_nested(app: &mut TestApp) -> TripleNestedScene {
    let window = app.window_id();
    let root = app.app().window(window).expect("window").tree().root();
    let mut outer_style = StyleBuilder::new()
        .size(px(VIEWPORT_WIDTH), px(VIEWPORT_HEIGHT))
        .relative()
        .build();
    outer_style.clip = Clip::Bounds;
    let outer = NodeBuilder::boxed()
        .style(outer_style)
        .paint(PaintSpec {
            background: Color::BLACK,
            ..PaintSpec::default()
        })
        .build(
            app.app_mut().window_mut(window).expect("window").tree_mut(),
            root,
        )
        .expect("outer container");
    let outer_handle = app
        .app_mut()
        .make_scroll(window, outer, ScrollConfig::default())
        .expect("outer scroll");
    app.app_mut()
        .set_scroll_content(
            &outer_handle,
            LogicalSize::new(px(VIEWPORT_WIDTH), px(TRIPLE_OUTER_CONTENT)),
        )
        .expect("outer content");
    let outer_rows: Vec<NodeId> = (0..TRIPLE_OUTER_ROWS)
        .map(|index| triple_row(app, outer, index, VIEWPORT_WIDTH, row_color(index)))
        .collect();

    let mut middle_style = StyleBuilder::new()
        .absolute()
        .left(px(TRIPLE_MIDDLE_LEFT))
        .top(px(TRIPLE_MIDDLE_TOP))
        .size(px(TRIPLE_MIDDLE_WIDTH), px(TRIPLE_MIDDLE_HEIGHT))
        .build();
    middle_style.clip = Clip::Bounds;
    let middle = NodeBuilder::boxed()
        .style(middle_style)
        .paint(PaintSpec {
            background: Color::srgb(0.1, 0.3, 0.5, 1.0),
            ..PaintSpec::default()
        })
        .build(
            app.app_mut().window_mut(window).expect("window").tree_mut(),
            outer,
        )
        .expect("middle container");
    let middle_handle = app
        .app_mut()
        .make_scroll(window, middle, ScrollConfig::default())
        .expect("middle scroll");
    app.app_mut()
        .set_scroll_content(
            &middle_handle,
            LogicalSize::new(px(TRIPLE_MIDDLE_WIDTH), px(TRIPLE_MIDDLE_CONTENT)),
        )
        .expect("middle content");
    let middle_rows: Vec<NodeId> = (0..TRIPLE_MIDDLE_ROWS)
        .map(|index| {
            triple_row(
                app,
                middle,
                index,
                TRIPLE_MIDDLE_WIDTH,
                triple_middle_color(index),
            )
        })
        .collect();

    let mut inner_style = StyleBuilder::new()
        .absolute()
        .left(px(TRIPLE_INNER_LEFT))
        .top(px(TRIPLE_INNER_TOP))
        .size(px(TRIPLE_INNER_WIDTH), px(TRIPLE_INNER_HEIGHT))
        .build();
    inner_style.clip = Clip::Bounds;
    let inner = NodeBuilder::boxed()
        .style(inner_style)
        .paint(PaintSpec {
            background: Color::srgb(0.04, 0.05, 0.08, 1.0),
            ..PaintSpec::default()
        })
        .build(
            app.app_mut().window_mut(window).expect("window").tree_mut(),
            middle,
        )
        .expect("inner container");
    let inner_handle = app
        .app_mut()
        .make_scroll(window, inner, ScrollConfig::default())
        .expect("inner scroll");
    app.app_mut()
        .set_scroll_content(
            &inner_handle,
            LogicalSize::new(px(TRIPLE_INNER_WIDTH), px(TRIPLE_INNER_CONTENT)),
        )
        .expect("inner content");
    let inner_rows: Vec<NodeId> = (0..TRIPLE_INNER_ROWS)
        .map(|index| {
            triple_row(
                app,
                inner,
                index,
                TRIPLE_INNER_WIDTH,
                triple_inner_color(index),
            )
        })
        .collect();

    for _ in 0..4 {
        let _ = app.drain().expect("warm frame");
    }
    TripleNestedScene {
        outer,
        middle,
        inner,
        outer_rows,
        middle_rows,
        inner_rows,
        outer_handle,
    }
}

fn take_scroll_frame_matching(
    app: &mut TestApp,
    sink: &ScrollSink,
    window: WindowId,
    slot: u32,
    predicate: impl Fn([f32; 2]) -> bool,
) -> crate::render::frame::FramePayload {
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut seen: Vec<[f32; 2]> = Vec::new();
    while Instant::now() < deadline {
        if let Some(request) = sink.take_latest() {
            let offsets = request.payload.scroll().to_vec();
            if let Some(value) = offsets.get(slot as usize).copied() {
                seen.push(value);
                if predicate(value) {
                    return request.payload;
                }
            }
        }
        let _ = app.app_mut().frame(window).expect("window").expect("frame");
    }
    panic!("合成器必须在 5 秒内发布匹配槽位 {slot} 的滚动载荷（已见 {seen:?}）");
}

#[test]
fn a_three_layer_nested_outer_scroll_keeps_inner_viewports_and_matches_the_authority_pixels() {
    let _guard = crate::render::windows::device::gpu_test_lock();
    let mut app = scroller_app();
    let sink = attach_sink(&mut app);
    let scene = mount_triple_nested(&mut app);
    let window = app.window_id();
    let outer_slot = slot_of(&app, window, scene.outer);
    let middle_slot = slot_of(&app, window, scene.middle);
    let inner_slot = slot_of(&app, window, scene.inner);
    let hook_calls = Rc::new(Cell::new(0u32));
    let counted = Rc::clone(&hook_calls);
    app.app_mut().on_frame(move |_| {
        counted.set(counted.get() + 1);
    });

    let outcome = wheel_at(
        &mut app,
        LogicalPoint::new(px(TRIPLE_OUTER_POINT.0), px(TRIPLE_OUTER_POINT.1)),
        WHEEL_LINES,
    );
    let hit = outcome.hit.expect("滚轮必须命中外层行").node;
    assert_eq!(
        crate::interaction::scroll::scroll_ancestor(
            app.app().window(window).expect("window").tree(),
            hit
        )
        .map(|(node, _)| node),
        Some(scene.outer),
        "前置条件：命中点必须只属于外层滚动容器"
    );
    assert_eq!(offset_of(&app, window, scene.outer), OUTER_TARGET);
    assert_eq!(offset_of(&app, window, scene.middle), 0.0);
    assert_eq!(offset_of(&app, window, scene.inner), 0.0);
    assert_eq!(
        handoffs(&app, window),
        1,
        "外层滚动容器含三层嵌套时仍必须交棒"
    );
    app.app_mut().run_frame_hook();
    let hook_before = hook_calls.get();
    let handoff = app.app_mut().frame(window).expect("window").expect("frame");
    assert!(
        matches!(handoff, FrameOutcome::Committed(_)),
        "外层交棒帧必须提交：{handoff:?}"
    );
    let frames_at_handoff = sink.frames();
    let mut baseline_full = None;
    assert!(
        wait_until(|| {
            baseline_full = sink.take_full();
            baseline_full.is_some()
        }),
        "合成器必须发布带 chunk 的首帧载荷"
    );
    let baseline_full = baseline_full.expect("首帧带 chunk 的载荷");
    assert!(
        wait_until(|| sink.frames() >= frames_at_handoff + 4),
        "合成线程必须自出外层滚动帧（{} -> {}）",
        frames_at_handoff,
        sink.frames()
    );
    let mid = take_scroll_frame_matching(&mut app, &sink, window, outer_slot, |value| {
        value[1] <= -2.0 && value[1] >= -(OUTER_TARGET - 2.0)
    });
    let mid_offsets = mid.scroll().to_vec();
    let mid_clips = mid.scroll_clip().to_vec();
    let delta = -mid_offsets[outer_slot as usize][1];
    assert!(
        delta > 2.0 && delta < OUTER_TARGET - 2.0,
        "中段偏移 {delta}"
    );
    assert_eq!(
        mid_clips[outer_slot as usize],
        [0, 0, VIEWPORT_WIDTH as i32, VIEWPORT_HEIGHT as i32],
        "外层裁剪区不得随自身滚动移动"
    );
    assert_eq!(
        mid_offsets[middle_slot as usize][1], mid_offsets[outer_slot as usize][1],
        "中层槽位的载荷平移必须等于外层累计位移（一次）：中层 {:?} 外层 {:?}",
        mid_offsets[middle_slot as usize], mid_offsets[outer_slot as usize]
    );
    assert_eq!(
        mid_offsets[inner_slot as usize][1], mid_offsets[outer_slot as usize][1],
        "内层槽位的载荷平移必须等于外层累计位移（一次）：内层 {:?} 外层 {:?}",
        mid_offsets[inner_slot as usize], mid_offsets[outer_slot as usize]
    );
    let expected_middle = [
        TRIPLE_MIDDLE_LEFT as i32,
        (TRIPLE_MIDDLE_TOP - delta).round().max(0.0) as i32,
        (TRIPLE_MIDDLE_LEFT + TRIPLE_MIDDLE_WIDTH) as i32,
        (TRIPLE_MIDDLE_TOP + TRIPLE_MIDDLE_HEIGHT - delta).round() as i32,
    ];
    assert_eq!(
        mid_clips[middle_slot as usize], expected_middle,
        "中层视口不得漂移：裁剪区 = 外层视口 ∩（中层视口 − {delta}）（实际 {:?}）",
        mid_clips[middle_slot as usize]
    );
    let expected_inner = [
        (TRIPLE_MIDDLE_LEFT + TRIPLE_INNER_LEFT) as i32,
        (TRIPLE_MIDDLE_TOP + TRIPLE_INNER_TOP - delta)
            .round()
            .max(0.0) as i32,
        (TRIPLE_MIDDLE_LEFT + TRIPLE_INNER_LEFT + TRIPLE_INNER_WIDTH) as i32,
        (TRIPLE_MIDDLE_TOP + TRIPLE_INNER_TOP + TRIPLE_INNER_HEIGHT - delta).round() as i32,
    ];
    assert_eq!(
        mid_clips[inner_slot as usize], expected_inner,
        "内层视口不得漂移：裁剪区 = 外层 ∩ 中层 ∩（内层视口 − {delta}）（实际 {:?}）",
        mid_clips[inner_slot as usize]
    );
    let (surface, _scale) = sink.surface();
    drop(mid);

    for _ in 0..8 {
        let outcome = app.app_mut().frame(window).expect("window").expect("frame");
        assert!(
            matches!(outcome, FrameOutcome::Idle),
            "外层交棒期间 UI 泵必须空闲（三层嵌套后代不得触发整帧重绘）：{outcome:?}"
        );
    }
    app.app_mut().run_frame_hook();
    assert_eq!(
        hook_calls.get(),
        hook_before,
        "外层交棒期间不得触发 UI 帧 hook"
    );

    pump_until_done(window, outer_slot);
    let final_payload = take_scroll_frame_matching(&mut app, &sink, window, outer_slot, |value| {
        value == [0.0, -OUTER_TARGET]
    });
    let final_offsets = final_payload.scroll().to_vec();
    let final_clips = final_payload.scroll_clip().to_vec();
    assert_eq!(
        final_offsets[outer_slot as usize],
        [0.0, -OUTER_TARGET],
        "最后一帧滚动载荷必须精确落在外层目标偏移"
    );
    assert_eq!(
        final_offsets[middle_slot as usize],
        [0.0, -OUTER_TARGET],
        "最后一帧中层槽位的累计位移必须正好等于外层目标偏移（只施加一次）"
    );
    assert_eq!(
        final_offsets[inner_slot as usize],
        [0.0, -OUTER_TARGET],
        "最后一帧内层槽位的累计位移必须正好等于外层目标偏移（只施加一次）"
    );
    assert_eq!(
        final_clips[middle_slot as usize],
        [
            TRIPLE_MIDDLE_LEFT as i32,
            (TRIPLE_MIDDLE_TOP - OUTER_TARGET).round().max(0.0) as i32,
            (TRIPLE_MIDDLE_LEFT + TRIPLE_MIDDLE_WIDTH) as i32,
            (TRIPLE_MIDDLE_TOP + TRIPLE_MIDDLE_HEIGHT - OUTER_TARGET)
                .round()
                .min(VIEWPORT_HEIGHT) as i32,
        ],
        "收敛帧的中层裁剪区 = 外层视口 ∩（中层视口 − 目标偏移）"
    );
    assert_eq!(
        final_clips[inner_slot as usize],
        [
            (TRIPLE_MIDDLE_LEFT + TRIPLE_INNER_LEFT) as i32,
            (TRIPLE_MIDDLE_TOP + TRIPLE_INNER_TOP - OUTER_TARGET)
                .round()
                .max(0.0) as i32,
            (TRIPLE_MIDDLE_LEFT + TRIPLE_INNER_LEFT + TRIPLE_INNER_WIDTH) as i32,
            (TRIPLE_MIDDLE_TOP + TRIPLE_INNER_TOP + TRIPLE_INNER_HEIGHT - OUTER_TARGET)
                .round()
                .min(VIEWPORT_HEIGHT) as i32,
        ],
        "收敛帧的内层裁剪区 = 外层 ∩ 中层 ∩（内层视口 − 目标偏移）"
    );

    let mut converged = false;
    for _ in 0..8 {
        if matches!(
            app.app_mut().frame(window).expect("window").expect("frame"),
            FrameOutcome::Committed(_)
        ) {
            converged = true;
            break;
        }
    }
    assert!(converged, "收敛帧必须提交");
    assert_eq!(handoffs(&app, window), 0, "收敛之后不得再留交棒");
    assert_eq!(
        offset_of(&app, window, scene.outer),
        OUTER_TARGET,
        "收敛必须精确落到外层目标偏移"
    );
    assert_eq!(offset_of(&app, window, scene.middle), 0.0);
    assert_eq!(offset_of(&app, window, scene.inner), 0.0);

    let slots = app
        .app()
        .window(window)
        .expect("window")
        .scroll_slots()
        .to_vec();
    let (authoritative_offsets, clips) = crate::test_support::pixels::painted_scroll_payload(
        &slots,
        app.app()
            .window(window)
            .expect("window")
            .device_pixel_ratio(),
    );
    assert_eq!(
        clips[middle_slot as usize], final_clips[middle_slot as usize],
        "收敛重绘后的中层裁剪区必须与交棒最后一帧一致（中层视口不漂移）"
    );
    assert_eq!(
        clips[inner_slot as usize], final_clips[inner_slot as usize],
        "收敛重绘后的内层裁剪区必须与交棒最后一帧一致（内层视口不漂移）"
    );
    assert_eq!(
        authoritative_offsets[outer_slot as usize],
        [0.0, -OUTER_TARGET],
        "重绘后外层槽位自身平移仍是绝对偏移（chunk 字节不含自身偏移）"
    );
    assert_eq!(
        authoritative_offsets[middle_slot as usize],
        [0.0, 0.0],
        "重绘后中层槽位不得再有累计位移（字节已按外层目标偏移烘焙）"
    );
    assert_eq!(
        authoritative_offsets[inner_slot as usize],
        [0.0, 0.0],
        "重绘后内层槽位不得再有累计位移（字节已按外层目标偏移烘焙）"
    );

    let mut final_frame = final_payload;
    final_frame.absorb(baseline_full.payload);
    let compositor_pixels =
        crate::test_support::pixels::render_payload(app.app(), surface, &final_frame)
            .expect("render final triple nested outer scroll frame");

    let mut reference = scroller_app();
    let reference_scene = mount_triple_nested(&mut reference);
    let reference_window = reference.window_id();
    reference
        .app_mut()
        .scroll_to(
            &reference_scene.outer_handle,
            LogicalPoint::new(px(0.0), px(OUTER_TARGET)),
        )
        .expect("reference outer scroll");
    let _ = reference.drain().expect("reference converged frame");
    let authoritative_pixels = {
        let view = reference.app().window(reference_window).expect("window");
        let reference_slots = view.scroll_slots().to_vec();
        let scale = view.device_pixel_ratio();
        crate::test_support::pixels::render_offscreen_painted(
            reference.app(),
            view,
            surface,
            scale,
            &reference_slots,
        )
        .expect("render converged authoritative frame")
    };
    let diff =
        crate::test_support::pixels::compare_pixels(&compositor_pixels, &authoritative_pixels, &[]);
    assert_eq!(
        diff.span, 0,
        "三层嵌套外层交棒的终帧与收敛后 UI 权威重绘必须逐像素一致（Δ={} @ {:?}）",
        diff.span, diff.at
    );
    let inner_pixel = crate::test_support::pixels::pixel(&compositor_pixels, 100, 20);
    let outer_pixel = crate::test_support::pixels::pixel(&compositor_pixels, 350, 20);
    assert!(
        inner_pixel[0] > inner_pixel[2],
        "内层行是红色主导，终帧必须真的画出内层内容：{inner_pixel:?}"
    );
    assert_ne!(
        inner_pixel, outer_pixel,
        "内层与外层的内容必须不同（0 diff 不得来自空白整帧）"
    );

    let outer_visual_row = ((TRIPLE_OUTER_POINT.1 + OUTER_TARGET) / ROW_HEIGHT).floor() as usize;
    let outer_layout_row = (TRIPLE_OUTER_POINT.1 / ROW_HEIGHT).floor() as usize;
    assert_ne!(
        outer_visual_row, outer_layout_row,
        "前置条件：外层视觉行号必须与布局行号不同"
    );
    let outer_hit = app
        .probe()
        .hit(LogicalPoint::new(
            px(TRIPLE_OUTER_POINT.0),
            px(TRIPLE_OUTER_POINT.1),
        ))
        .expect("外层视口内的点必须命中")
        .node;
    assert_eq!(
        outer_hit, scene.outer_rows[outer_visual_row],
        "外层滚动后点击必须命中视觉行 {outer_visual_row}（布局行 {outer_layout_row}）"
    );

    let middle_visual_top = TRIPLE_MIDDLE_TOP - OUTER_TARGET;
    let middle_point = LogicalPoint::new(px(200.0), px(50.0));
    let middle_content_y = 50.0 - middle_visual_top;
    let middle_row = (middle_content_y / ROW_HEIGHT).floor() as usize;
    assert!(
        middle_content_y % ROW_HEIGHT < ROW_HEIGHT - 2.0,
        "前置条件：中层命中点必须落在行矩形内"
    );
    let middle_hit = app
        .probe()
        .hit(middle_point)
        .expect("中层视口内的点必须命中")
        .node;
    assert_eq!(
        middle_hit, scene.middle_rows[middle_row],
        "外层滚动后中层内容必须命中中层视觉行 {middle_row}（中层偏移 0，视口随外层上移）"
    );

    let inner_visual_top = TRIPLE_MIDDLE_TOP + TRIPLE_INNER_TOP - OUTER_TARGET;
    let inner_point = LogicalPoint::new(px(100.0), px(20.0));
    let inner_content_y = 20.0 - inner_visual_top;
    let inner_row = (inner_content_y / ROW_HEIGHT).floor() as usize;
    assert!(
        inner_content_y % ROW_HEIGHT < ROW_HEIGHT - 2.0,
        "前置条件：内层命中点必须落在行矩形内"
    );
    let inner_hit = app
        .probe()
        .hit(inner_point)
        .expect("内层视口内的点必须命中")
        .node;
    assert_eq!(
        inner_hit, scene.inner_rows[inner_row],
        "外层滚动后内层内容必须命中内层视觉行 {inner_row}（内层偏移 0，视口随外层上移）"
    );

    let below_inner = LogicalPoint::new(px(100.0), px(50.0));
    let below_content_y = 50.0 - middle_visual_top;
    let below_row = (below_content_y / ROW_HEIGHT).floor() as usize;
    let below_hit = app
        .probe()
        .hit(below_inner)
        .expect("内层视口之外、中层视口之内的点必须命中")
        .node;
    assert_eq!(
        below_hit, scene.middle_rows[below_row],
        "内层视口之外不得命中原内层行，必须落到中层视觉行 {below_row}"
    );

    let outside_middle = LogicalPoint::new(px(TRIPLE_OUTER_POINT.0), px(20.0));
    let outside_row = ((20.0 + OUTER_TARGET) / ROW_HEIGHT).floor() as usize;
    let outside_hit = app.probe().hit(outside_middle).map(|hit| hit.node);
    assert!(
        outside_hit.is_none_or(
            |node| !scene.middle_rows.contains(&node) && !scene.inner_rows.contains(&node)
        ),
        "中层/内层视口之外不得命中其行"
    );
    assert_eq!(
        outside_hit,
        Some(scene.outer_rows[outside_row]),
        "中层/内层视口之外必须落到外层视觉行 {outside_row}"
    );
}

#[derive(Clone, Copy)]
enum ScreenBakedKind {
    Canvas,
    Geometry,
    Tiled,
}

struct ScreenBakedScene {
    container: NodeId,
    baked: NodeId,
    row: NodeId,
    handle: ScrollHandle,
}

const SCREEN_BAKED_VIEWPORT: f32 = 160.0;
const SCREEN_BAKED_CONTENT: f32 = 1200.0;
const SCREEN_BAKED_TOP: f32 = 120.0;
const SCREEN_BAKED_ROW_TOP: f32 = 250.0;

const TILED_VIEWPORT: f32 = 300.0;
const TILED_CONTENT: f32 = 20480.0;
const TILED_ROW_HEIGHT: f32 = 256.0;
const TILED_ROWS: usize = (TILED_CONTENT / TILED_ROW_HEIGHT) as usize;
const TILED_LINE_HEIGHT: f32 = 700.0;
const TILED_TARGET: f32 = WHEEL_LINES * TILED_LINE_HEIGHT;

fn scroll_target(kind: ScreenBakedKind) -> f32 {
    match kind {
        ScreenBakedKind::Tiled => TILED_TARGET,
        ScreenBakedKind::Canvas | ScreenBakedKind::Geometry => TARGET,
    }
}

fn tiled_app() -> TestApp {
    TestApp::with_options(WindowOptions {
        title: smol_str::SmolStr::new_static("d1-tiled-scroll"),
        size: LogicalSize::new(px(640.0), px(400.0)),
        ..WindowOptions::default()
    })
}

fn scene_app(kind: ScreenBakedKind) -> TestApp {
    match kind {
        ScreenBakedKind::Tiled => tiled_app(),
        ScreenBakedKind::Canvas | ScreenBakedKind::Geometry => scroller_app(),
    }
}

fn mount_tiled_scroller(app: &mut TestApp) -> ScreenBakedScene {
    let window = app.window_id();
    let root = app.app().window(window).expect("window").tree().root();
    let container = {
        let tree = app.app_mut().window_mut(window).expect("window").tree_mut();
        let mut style = StyleBuilder::new()
            .absolute()
            .left(px(40.0))
            .top(px(40.0))
            .size(px(512.0), px(TILED_VIEWPORT))
            .build();
        style.clip = Clip::Bounds;
        NodeBuilder::boxed()
            .style(style)
            .build(tree, root)
            .expect("tiled scroll container")
    };
    let handle = app
        .app_mut()
        .make_scroll(
            window,
            container,
            ScrollConfig {
                line_height: px(TILED_LINE_HEIGHT),
                ..ScrollConfig::default()
            },
        )
        .expect("scroll container");
    app.app_mut()
        .set_scroll_content(&handle, LogicalSize::new(px(512.0), px(TILED_CONTENT)))
        .expect("content size");
    let mut rows = Vec::with_capacity(TILED_ROWS);
    for row in 0..TILED_ROWS {
        let mut canvas = Canvas::new(LogicalRect::new(
            px(0.0),
            px(0.0),
            px(512.0),
            px(TILED_ROW_HEIGHT),
        ));
        canvas.push_quad(Quad {
            bounds: LogicalRect::new(px(0.0), px(0.0), px(512.0), px(TILED_ROW_HEIGHT)),
            corner_radius: [px(0.0); 4],
            paint: QuadPaint::Solid {
                fill: if row % 2 == 0 {
                    Color::srgb(1.0, 0.0, 0.0, 1.0)
                } else {
                    Color::srgb(0.0, 0.0, 1.0, 1.0)
                },
                border: None,
            },
        });
        let tree = app.app_mut().window_mut(window).expect("window").tree_mut();
        rows.push(
            NodeBuilder::canvas(canvas)
                .style(
                    StyleBuilder::new()
                        .absolute()
                        .left(px(0.0))
                        .top(px(row as f32 * TILED_ROW_HEIGHT))
                        .size(px(512.0), px(TILED_ROW_HEIGHT))
                        .build(),
                )
                .build(tree, container)
                .expect("canvas row"),
        );
    }
    for _ in 0..3 {
        let _ = app.drain().expect("warm frame");
    }
    ScreenBakedScene {
        container,
        baked: rows[0],
        row: rows[1],
        handle,
    }
}

fn mount_screen_baked_scroller(app: &mut TestApp, kind: ScreenBakedKind) -> ScreenBakedScene {
    mount_screen_baked_scroller_in(app, kind, None)
}

fn mount_screen_baked_scroller_in(
    app: &mut TestApp,
    kind: ScreenBakedKind,
    parent: Option<NodeId>,
) -> ScreenBakedScene {
    if matches!(kind, ScreenBakedKind::Tiled) {
        return mount_tiled_scroller(app);
    }
    let window = app.window_id();
    let root = parent.unwrap_or_else(|| app.app().window(window).expect("window").tree().root());
    let inset = if parent.is_some() { 0.0 } else { 40.0 };
    let container = {
        let tree = app.app_mut().window_mut(window).expect("window").tree_mut();
        let mut style = StyleBuilder::new()
            .absolute()
            .left(px(inset))
            .top(px(inset))
            .size(px(240.0), px(SCREEN_BAKED_VIEWPORT))
            .build();
        style.clip = Clip::Bounds;
        NodeBuilder::boxed()
            .style(style)
            .build(tree, root)
            .expect("screen-baked scroll container")
    };
    let handle = app
        .app_mut()
        .make_scroll(window, container, ScrollConfig::default())
        .expect("scroll container");
    app.app_mut()
        .set_scroll_content(
            &handle,
            LogicalSize::new(px(240.0), px(SCREEN_BAKED_CONTENT)),
        )
        .expect("content size");
    let row = {
        let tree = app.app_mut().window_mut(window).expect("window").tree_mut();
        NodeBuilder::boxed()
            .style(
                StyleBuilder::new()
                    .absolute()
                    .left(px(0.0))
                    .top(px(SCREEN_BAKED_ROW_TOP))
                    .size(px(240.0), px(40.0))
                    .build(),
            )
            .paint(PaintSpec {
                background: Color::srgb(0.0, 0.2, 1.0, 1.0),
                ..PaintSpec::default()
            })
            .build(tree, container)
            .expect("row")
    };
    let baked = match kind {
        ScreenBakedKind::Tiled => unreachable!("tiled scenes are mounted by mount_tiled_scroller"),
        ScreenBakedKind::Canvas => {
            let mut canvas = Canvas::new(LogicalRect::new(px(0.0), px(0.0), px(120.0), px(60.0)));
            canvas.push_quad(Quad {
                bounds: LogicalRect::new(px(8.0), px(8.0), px(100.0), px(40.0)),
                corner_radius: [px(0.0); 4],
                paint: QuadPaint::Solid {
                    fill: Color::srgb(1.0, 0.0, 0.0, 1.0),
                    border: None,
                },
            });
            let tree = app.app_mut().window_mut(window).expect("window").tree_mut();
            NodeBuilder::canvas(canvas)
                .style(
                    StyleBuilder::new()
                        .absolute()
                        .left(px(0.0))
                        .top(px(SCREEN_BAKED_TOP))
                        .size(px(120.0), px(60.0))
                        .build(),
                )
                .build(tree, container)
                .expect("canvas")
        }
        ScreenBakedKind::Geometry => {
            let geometry = register_scroll_triangle(app);
            let node = {
                let tree = app.app_mut().window_mut(window).expect("window").tree_mut();
                NodeBuilder::geometry(geometry)
                    .style(
                        StyleBuilder::new()
                            .absolute()
                            .left(px(0.0))
                            .top(px(0.0))
                            .size(px(120.0), px(60.0))
                            .build(),
                    )
                    .build(tree, container)
                    .expect("geometry")
            };
            app.app_mut()
                .set_geometry_transform(
                    window,
                    node,
                    crate::math::Transform::translate(px(0.0), px(SCREEN_BAKED_TOP)),
                )
                .expect("geometry transform");
            node
        }
    };
    for _ in 0..3 {
        let _ = app.drain().expect("warm frame");
    }
    ScreenBakedScene {
        container,
        baked,
        row,
        handle,
    }
}

fn register_scroll_triangle(app: &mut TestApp) -> crate::paint::geometry::GeometryId {
    let size = 120.0f32;
    let points = [[0.0f32, 0.0, -1.0], [size, 0.0, -1.0], [0.0, size, -1.0]];
    let vertex_bytes: Vec<u8> = points
        .iter()
        .flat_map(|point| point.iter().flat_map(|value| value.to_ne_bytes()))
        .collect();
    app.app_mut()
        .geometry_mut()
        .insert(crate::paint::geometry::GeometryDesc {
            vertex_bytes: bytes::Bytes::from(vertex_bytes),
            index_bytes: bytes::Bytes::from_static(&[0u8, 0, 1, 0, 2, 0]),
            vertex_stride: 12,
            index_type: crate::paint::geometry::IndexType::U16,
            topology: crate::paint::geometry::Topology::TriangleList,
            bounds: LogicalRect::new(px(0.0), px(0.0), px(size), px(size)),
            pipeline: crate::paint::geometry::GeometryPipeline::Ui,
        })
        .expect("register scroll triangle")
}

fn published_screen_baked_layer(app: &TestApp, window: WindowId) -> crate::render::layer::LayerOp {
    let layers = app
        .app()
        .window(window)
        .expect("window")
        .tree()
        .layers()
        .published();
    assert_eq!(
        layers.len(),
        1,
        "screen-baked 滚动内容必须产出唯一一条滚动层（实际 {} 层）",
        layers.len()
    );
    layers[0].clone()
}

fn published_tiles(app: &TestApp, window: WindowId) -> Vec<crate::render::layer::LayerOp> {
    let layers = app
        .app()
        .window(window)
        .expect("window")
        .tree()
        .layers()
        .published();
    assert!(
        layers.len() > 1,
        "超预算内容必须切成多条 tile 层（实际 {} 层）",
        layers.len()
    );
    assert!(
        layers.iter().all(|layer| layer.scroll != 0),
        "每条 tile 层都必须绑定滚动槽位"
    );
    layers.to_vec()
}

fn authoritative_screen_baked_pixels(
    kind: ScreenBakedKind,
) -> crate::test_support::snapshot::SnapshotImage {
    let mut reference = scene_app(kind);
    let window = reference.window_id();
    let scene = mount_screen_baked_scroller(&mut reference, kind);
    reference
        .app_mut()
        .scroll_to(
            &scene.handle,
            LogicalPoint::new(px(0.0), px(scroll_target(kind))),
        )
        .expect("authoritative scroll");
    let _ = reference.drain().expect("authoritative scroll frame");
    let slots = reference
        .app()
        .window(window)
        .expect("window")
        .scroll_slots()
        .to_vec();
    reference
        .read_pixels_with_painted_scroll(&slots)
        .expect("authoritative readback")
}

fn screen_baked_scroll_fixture(
    kind: ScreenBakedKind,
) -> (TestApp, Arc<ScrollSink>, ScreenBakedScene, WindowId, u32) {
    let mut app = scene_app(kind);
    let sink = attach_sink(&mut app);
    let scene = mount_screen_baked_scroller(&mut app, kind);
    let window = app.window_id();
    let slot = slot_of(&app, window, scene.container);
    (app, sink, scene, window, slot)
}

fn scroll_and_collect_composited(
    app: &mut TestApp,
    sink: &Arc<ScrollSink>,
    window: WindowId,
    slot: u32,
    kind: ScreenBakedKind,
) -> (crate::test_support::snapshot::SnapshotImage, Vec<[f32; 2]>) {
    let hook_calls = std::rc::Rc::new(std::cell::Cell::new(0u32));
    let counted = std::rc::Rc::clone(&hook_calls);
    app.app_mut().on_frame(move |_| {
        counted.set(counted.get() + 1);
    });
    let _ = wheel(app, WHEEL_LINES);
    let handoff = app.app_mut().frame(window).expect("window").expect("frame");
    assert!(
        matches!(handoff, FrameOutcome::Committed(_)),
        "screen-baked 滚动交棒帧必须提交：{handoff:?}"
    );
    app.app_mut().run_frame_hook();
    let hook_before = hook_calls.get();
    for _ in 0..8 {
        let idle = app.app_mut().frame(window).expect("window").expect("frame");
        assert!(
            matches!(idle, FrameOutcome::Idle),
            "合成器滚动期间 UI 泵必须空闲（不得为 screen-baked 内容出帧）：{idle:?}"
        );
    }
    app.app_mut().run_frame_hook();
    assert_eq!(
        hook_calls.get(),
        hook_before,
        "screen-baked 滚动交棒期间不得触发 UI 帧 hook"
    );
    let target = scroll_target(kind);
    assert!(
        wait_until(|| reported(window, slot).is_some_and(|value| value[1] > target - 0.5)),
        "合成器必须推进到目标滚动偏移"
    );
    assert!(
        wait_until(|| crate::render::compositor_thread::compositor()
            .motion_report(window)
            .is_some_and(|report| report.done)),
        "滚动滑轨必须收敛到完成"
    );
    let _ = converge_scroll(app, window);
    let latest = sink.take_latest().expect("必须有滚动帧载荷");
    let (surface, _) = sink.surface();
    let offsets = latest.payload.scroll().to_vec();
    let clips = latest.payload.scroll_clip().to_vec();
    let mut baseline = scene_app(kind);
    let baseline_window = baseline.window_id();
    let _ = mount_screen_baked_scroller(&mut baseline, kind);
    let view = baseline.app().window(baseline_window).expect("window");
    let buffer = view.instance_buffer().expect("inline instance buffer");
    let palette = Some(view.tree().chains().palette_payload());
    let mut payload = crate::render::frame::FramePayload::full(buffer, offsets.clone(), clips);
    payload.set_palette(palette);
    crate::test_support::pixels::attach_layers(view, &mut payload);
    let pixels = crate::test_support::pixels::render_payload(baseline.app(), surface, &payload)
        .expect("render composited screen-baked scroll frame");
    (pixels, offsets)
}

#[test]
fn a_canvas_scroll_uses_one_scroll_layer_and_matches_the_full_repaint() {
    let _guard = crate::render::windows::device::gpu_test_lock();
    let (mut app, sink, scene, window, slot) = screen_baked_scroll_fixture(ScreenBakedKind::Canvas);
    let layer = published_screen_baked_layer(&app, window);
    assert_eq!(layer.scroll, slot, "滚动层必须绑定滚动槽位");
    let canvas_chunk = app
        .app()
        .window(window)
        .expect("window")
        .tree()
        .chunk_of(scene.baked)
        .expect("canvas chunk");
    assert!(
        layer
            .content
            .iter()
            .any(|content| content.chunk == canvas_chunk),
        "层内容必须包含 screen-baked Canvas chunk"
    );
    let published_before = app
        .app()
        .window(window)
        .expect("window")
        .tree()
        .layers()
        .published();
    let version_before = app
        .app()
        .window(window)
        .expect("window")
        .tree()
        .chunks
        .get(canvas_chunk)
        .map(|chunk| chunk.version);

    let (composited, offsets) =
        scroll_and_collect_composited(&mut app, &sink, window, slot, ScreenBakedKind::Canvas);
    assert!(
        offsets[slot as usize][1] < -TARGET + 1.0,
        "最终载荷必须携带目标滚动偏移：{:?}",
        offsets[slot as usize]
    );
    let published_after = app
        .app()
        .window(window)
        .expect("window")
        .tree()
        .layers()
        .published();
    assert!(
        Arc::ptr_eq(&published_before, &published_after),
        "滚动不得重发层图（target 与层内容必须原样复用）"
    );
    assert_eq!(
        app.app()
            .window(window)
            .expect("window")
            .tree()
            .chunks
            .get(canvas_chunk)
            .map(|chunk| chunk.version),
        version_before,
        "滚动不得重画层 target 内容（screen-baked chunk 版本不变）"
    );

    let reference = authoritative_screen_baked_pixels(ScreenBakedKind::Canvas);
    let diff = crate::test_support::pixels::compare_pixels(&reference, &composited, &[]);
    assert_eq!(
        diff.span, 0,
        "Canvas 滚动合成帧必须与权威整帧逐像素一致（Δ={} @ {:?}）",
        diff.span, diff.at
    );
}

#[test]
fn a_geometry_scroll_uses_one_scroll_layer_and_matches_the_full_repaint() {
    let _guard = crate::render::windows::device::gpu_test_lock();
    let (mut app, sink, scene, window, slot) =
        screen_baked_scroll_fixture(ScreenBakedKind::Geometry);
    let layer = published_screen_baked_layer(&app, window);
    assert_eq!(layer.scroll, slot, "滚动层必须绑定滚动槽位");
    let geometry_chunk = app
        .app()
        .window(window)
        .expect("window")
        .tree()
        .chunk_of(scene.baked)
        .expect("geometry chunk");
    assert!(
        layer
            .content
            .iter()
            .any(|content| content.chunk == geometry_chunk),
        "层内容必须包含 screen-baked Geometry chunk"
    );
    let version_before = app
        .app()
        .window(window)
        .expect("window")
        .tree()
        .chunks
        .get(geometry_chunk)
        .map(|chunk| chunk.version);
    let (composited, offsets) =
        scroll_and_collect_composited(&mut app, &sink, window, slot, ScreenBakedKind::Geometry);
    assert!(offsets[slot as usize][1] < -TARGET + 1.0);
    assert_eq!(
        app.app()
            .window(window)
            .expect("window")
            .tree()
            .chunks
            .get(geometry_chunk)
            .map(|chunk| chunk.version),
        version_before,
        "滚动不得重画 Geometry 层 target 内容"
    );
    let reference = authoritative_screen_baked_pixels(ScreenBakedKind::Geometry);
    let diff = crate::test_support::pixels::compare_pixels(&reference, &composited, &[]);
    assert_eq!(
        diff.span, 0,
        "Geometry 滚动合成帧必须与权威整帧逐像素一致（Δ={} @ {:?}）",
        diff.span, diff.at
    );
}

#[test]
fn an_over_budget_canvas_scroll_splits_into_tiles_and_matches_the_full_repaint() {
    let _guard = crate::render::windows::device::gpu_test_lock();
    let (mut app, sink, scene, window, slot) = screen_baked_scroll_fixture(ScreenBakedKind::Tiled);
    let tiles = published_tiles(&app, window);
    assert!(
        tiles.len() >= 40,
        "20480 逻辑 px 内容按 512 px tile 切分必须 ≥40 条 tile（实际 {}）",
        tiles.len()
    );
    let first_row_chunk = app
        .app()
        .window(window)
        .expect("window")
        .tree()
        .chunk_of(scene.baked)
        .expect("canvas chunk");
    assert!(
        tiles.iter().any(|layer| layer
            .content
            .iter()
            .any(|content| content.chunk == first_row_chunk)),
        "首行 canvas 必须落在某条 tile 的层内容里"
    );
    let versions: Vec<Option<u32>> = tiles
        .iter()
        .flat_map(|layer| layer.content.iter().map(|content| content.chunk))
        .map(|chunk| {
            app.app()
                .window(window)
                .expect("window")
                .tree()
                .chunks
                .get(chunk)
                .map(|stored| stored.version)
        })
        .collect();
    let (composited, offsets) =
        scroll_and_collect_composited(&mut app, &sink, window, slot, ScreenBakedKind::Tiled);
    assert!(
        offsets[slot as usize][1] < -scroll_target(ScreenBakedKind::Tiled) + 1.0,
        "tile 滚动载荷必须携带目标偏移"
    );
    let after: Vec<Option<u32>> = tiles
        .iter()
        .flat_map(|layer| layer.content.iter().map(|content| content.chunk))
        .map(|chunk| {
            app.app()
                .window(window)
                .expect("window")
                .tree()
                .chunks
                .get(chunk)
                .map(|stored| stored.version)
        })
        .collect();
    assert_eq!(versions, after, "滚动不得重画任何 tile 的层 target 内容");
    let reference = authoritative_screen_baked_pixels(ScreenBakedKind::Tiled);
    let diff = crate::test_support::pixels::compare_pixels(&reference, &composited, &[]);
    assert_eq!(
        diff.span, 0,
        "tile 滚动合成帧必须与权威整帧逐像素一致（Δ={} @ {:?}）",
        diff.span, diff.at
    );
    let blank = composited
        .rgba8
        .as_chunks::<4>()
        .0
        .iter()
        .enumerate()
        .filter(|(index, pixel)| {
            let x = (*index as u32) % composited.width;
            let y = (*index as u32) / composited.width;
            (40..552).contains(&x) && (40..340).contains(&y) && pixel[3] == 0
        })
        .count();
    assert_eq!(blank, 0, "视口内不得出现 tile 空白（{blank} px）");
}

#[test]
fn a_nested_clipped_screen_baked_scroll_keeps_the_ancestor_clip_and_hits_the_visual_position() {
    let _guard = crate::render::windows::device::gpu_test_lock();
    let mut app = scroller_app();
    let sink = attach_sink(&mut app);
    let window = app.window_id();
    let root = app.app().window(window).expect("window").tree().root();
    let outer = {
        let tree = app.app_mut().window_mut(window).expect("window").tree_mut();
        let mut style = StyleBuilder::new()
            .absolute()
            .left(px(40.0))
            .top(px(40.0))
            .size(px(200.0), px(120.0))
            .build();
        style.clip = Clip::Bounds;
        NodeBuilder::boxed()
            .style(style)
            .build(tree, root)
            .expect("outer clip")
    };
    let scene = mount_screen_baked_scroller_in(&mut app, ScreenBakedKind::Canvas, Some(outer));
    let slot = slot_of(&app, window, scene.container);
    let (composited, offsets) =
        scroll_and_collect_composited(&mut app, &sink, window, slot, ScreenBakedKind::Canvas);
    assert!(
        offsets[slot as usize][1] < -TARGET + 1.0,
        "嵌套滚动载荷必须携带目标偏移"
    );
    let mut outside = 0u32;
    let mut inside = 0u32;
    for y in 0..composited.height {
        for x in 0..composited.width {
            if crate::test_support::pixels::pixel(&composited, x, y)[3] == 0 {
                continue;
            }
            if (40..240).contains(&x) && (40..160).contains(&y) {
                inside += 1;
            } else {
                outside += 1;
            }
        }
    }
    assert_eq!(
        outside, 0,
        "祖先裁剪之外的像素必须为零（实际 {outside} px）"
    );
    assert!(inside > 0, "裁剪之内必须有滚动后的内容");
    let layers = app
        .app()
        .window(window)
        .expect("window")
        .tree()
        .layers()
        .published();
    assert_eq!(layers.len(), 1, "嵌套裁剪下仍必须只有一条滚动层");
    let palette = app
        .app()
        .window(window)
        .expect("window")
        .tree()
        .chains()
        .palette_payload();
    let clip = palette.clip(layers[0].clip);
    assert_eq!(
        clip.rect,
        [40.0, 40.0, 200.0, 120.0],
        "滚动层的链式裁剪必须等于祖先裁剪与视口的交集"
    );
    let outside = LogicalPoint::new(px(30.0), px(100.0));
    let outside_hit = app.probe().hit(outside).map(|hit| hit.node);
    assert_ne!(
        outside_hit,
        Some(scene.baked),
        "外层裁剪之外的点击不得命中滚动层内容"
    );
    assert_ne!(
        outside_hit,
        Some(scene.container),
        "外层裁剪之外的点击不得命中滚动容器"
    );
    let inside = LogicalPoint::new(px(60.0), px(70.0));
    assert_eq!(
        app.probe().hit(inside).map(|hit| hit.node),
        Some(scene.baked),
        "裁剪之内的点击必须命中滚动后的内容"
    );
}

#[test]
fn screen_baked_scroll_layer_a11y_bounds_follow_the_reported_offset() {
    let _guard = crate::render::windows::device::gpu_test_lock();
    let mut app = scroller_app();
    let _sink = attach_sink(&mut app);
    let scene = mount_screen_baked_scroller(&mut app, ScreenBakedKind::Canvas);
    app.enable_a11y_capture();
    let window = app.window_id();
    let _ = app.drain().expect("a11y capture frame");
    let before = app
        .a11y()
        .expect("首帧 a11y")
        .node_for(scene.baked)
        .expect("canvas")
        .bounds;
    let _ = wheel(&mut app, WHEEL_LINES);
    let _ = app.app_mut().frame(window).expect("window").expect("frame");
    assert!(
        wait_until(|| crate::render::compositor_thread::compositor()
            .motion_report(window)
            .is_some_and(|report| report.done)),
        "滚动滑轨必须收敛到完成"
    );
    let _ = converge_scroll(&mut app, window);
    let _ = app.drain().expect("a11y frame after convergence");
    let offset = offset_of(&app, window, scene.container);
    assert_eq!(offset, TARGET, "滚动必须收敛到目标偏移");
    let layout = app
        .app()
        .window(window)
        .expect("window")
        .tree()
        .get(scene.baked)
        .expect("canvas node")
        .layout()
        .bounds;
    let expected = crate::math::LogicalRect::new(
        layout.origin.x,
        px(layout.origin.y.value() - offset),
        layout.size.width,
        layout.size.height,
    );
    let after = app
        .a11y()
        .expect("滚动后 a11y")
        .node_for(scene.baked)
        .expect("canvas")
        .bounds;
    assert_ne!(before, after, "滚动必须改变 a11y 位置");
    assert_eq!(
        after,
        crate::math::DevicePixelRatio::ONE.to_covering_device_rect(expected),
        "a11y 必须读取报告偏移后的视觉位置（不得停留在旧布局）"
    );
    assert_eq!(
        app.probe()
            .hit(LogicalPoint::new(px(50.0), px(70.0)))
            .map(|hit| hit.node),
        Some(scene.baked),
        "报告偏移后的视觉位置必须命中该内容"
    );
}

#[test]
fn a_painted_scroll_container_falls_back_to_rebaking_the_screen_baked_content() {
    let _guard = crate::render::windows::device::gpu_test_lock();
    let mut app = scroller_app();
    let window = app.window_id();
    let scene = mount_screen_baked_scroller(&mut app, ScreenBakedKind::Canvas);
    let tree = app.app_mut().window_mut(window).expect("window").tree_mut();
    assert!(
        tree.set_style_patch_for_test(
            scene.container,
            crate::paint::style::StylePatch {
                background: Some(Color::srgb(0.1, 0.1, 0.1, 1.0)),
                ..crate::paint::style::StylePatch::default()
            },
        ),
        "容器必须接受自绘背景补丁"
    );
    app.app_mut()
        .window_mut(window)
        .expect("window")
        .tree_mut()
        .force_repaint_all();
    let _ = app.drain().expect("painted container frame");
    assert!(
        !app.app()
            .window(window)
            .expect("window")
            .tree()
            .scroll_layer_eligible(scene.container, crate::math::DevicePixelRatio::ONE),
        "带自绘背景的滚动容器不得进入滚动层路径"
    );
    assert!(
        app.app()
            .window(window)
            .expect("window")
            .tree()
            .layers()
            .published()
            .iter()
            .all(|layer| layer.scroll == 0),
        "回退路径不得再产出滚动层"
    );
    let chunk = app
        .app()
        .window(window)
        .expect("window")
        .tree()
        .chunk_of(scene.baked)
        .expect("canvas chunk");
    let before = app
        .app()
        .window(window)
        .expect("window")
        .tree()
        .chunks
        .get(chunk)
        .map(|stored| (stored.bake, stored.version));
    let _ = wheel(&mut app, WHEEL_LINES);
    let outcome = app.app_mut().frame(window).expect("window").expect("frame");
    assert!(
        matches!(outcome, FrameOutcome::Committed(_)),
        "回退路径必须由 UI 重烘焙并提交：{outcome:?}"
    );
    let after = app
        .app()
        .window(window)
        .expect("window")
        .tree()
        .chunks
        .get(chunk)
        .map(|stored| (stored.bake, stored.version));
    assert_ne!(before, after, "回退路径必须重烘焙 screen-baked 内容");
}

#[test]
fn a_screen_baked_scroll_layer_hits_the_reported_visual_position() {
    let _guard = crate::render::windows::device::gpu_test_lock();
    let (mut app, _sink, scene, window, _slot) =
        screen_baked_scroll_fixture(ScreenBakedKind::Canvas);
    let _ = wheel(&mut app, WHEEL_LINES);
    let _ = app.app_mut().frame(window).expect("window").expect("frame");
    assert!(
        wait_until(|| crate::render::compositor_thread::compositor()
            .motion_report(window)
            .is_some_and(|report| report.done)),
        "滚动滑轨必须收敛到完成"
    );
    let _ = converge_scroll(&mut app, window);
    assert_eq!(offset_of(&app, window, scene.container), TARGET);
    let visual = LogicalPoint::new(px(50.0), px(70.0));
    let hit = app.probe().hit(visual).expect("视觉位置必须命中").node;
    assert_eq!(
        hit, scene.baked,
        "点击必须命中滚动后的视觉位置（Canvas 内容随报告偏移移动）"
    );
    let stale_layout = LogicalPoint::new(px(50.0), px(40.0 + SCREEN_BAKED_TOP + 10.0));
    let stale_hit = app.probe().hit(stale_layout).map(|hit| hit.node);
    assert_ne!(
        stale_hit,
        Some(scene.baked),
        "旧布局位置不得命中已滚动的 screen-baked 内容"
    );
    assert_eq!(
        stale_hit,
        Some(scene.container),
        "旧布局位置必须落到滚动后的实际内容（容器空白区）"
    );
    let row_point = LogicalPoint::new(px(50.0), px(196.0));
    let row_hit = app.probe().hit(row_point).expect("行位置必须命中").node;
    assert_eq!(row_hit, scene.row, "视口内滚动后的行必须按报告偏移命中");
}
