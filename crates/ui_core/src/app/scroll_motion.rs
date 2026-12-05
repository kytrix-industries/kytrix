use std::{sync::Arc, time::Instant};

use smallvec::SmallVec;

use super::App;
use crate::{
    interaction::ScrollHandle,
    math::{LogicalPoint, px},
    node::id::NodeId,
    render::motion::{SCROLL_SPRING_EPSILON, ScrollHandoff, ScrollSlide},
    window::{Window, WindowId},
};

fn slot_of(window: &Window, node: NodeId) -> Option<u32> {
    let slot = window.tree().scroll_slot_cached(node);
    if slot == 0 {
        return None;
    }
    (window.scroll_slot_nodes().get(slot as usize - 1) == Some(&node)).then_some(slot)
}

pub(crate) fn eligible(window: &Window, node: NodeId) -> bool {
    if !window.frames_via_sink() {
        return false;
    }
    let tree = window.tree();
    if tree.scroll_slot(node).is_none() || slot_of(window, node).is_none() {
        return false;
    }
    if !tree.subtree_has_screen_baked(node) {
        return true;
    }
    tree.scroll_layer_eligible(node, window.scale())
}

pub(crate) fn hold_virtual(
    app: &mut App,
    window: WindowId,
    node: NodeId,
    from: LogicalPoint,
    to: LogicalPoint,
) -> bool {
    let Some(target) = app.windows.get(&window) else {
        return false;
    };
    let tree = target.tree();
    let Some(slot) = tree.virtual_slot(node) else {
        return true;
    };
    if tree.scroll_slot(node).is_none() {
        return false;
    }
    let viewport = crate::interaction::scroll::viewport(tree, node).size;
    let Some((first, last)) =
        crate::interaction::virtual_list::hold_window(slot, from.y, to.y, viewport.height)
    else {
        return false;
    };
    let Some(target) = app.windows.get_mut(&window) else {
        return false;
    };
    if let Some(slot) = target.tree_mut().virtual_slot_mut(node)
        && slot.hold != Some((first, last))
    {
        slot.hold = Some((first, last));
    }
    app.rewindow_virtual(window, node);
    true
}

pub(crate) fn release_virtual(app: &mut App, window: WindowId, node: NodeId) {
    let Some(target) = app.windows.get_mut(&window) else {
        return;
    };
    let Some(slot) = target.tree_mut().virtual_slot_mut(node) else {
        return;
    };
    if slot.hold.take().is_none() {
        return;
    }
    app.rewindow_virtual(window, node);
}

fn visual_at(handoff: &ScrollHandoff, now: Instant) -> [f32; 2] {
    handoff.slide.sample_at(now)
}

fn settled(delta: [f32; 2]) -> bool {
    delta[0].abs() <= SCROLL_SPRING_EPSILON && delta[1].abs() <= SCROLL_SPRING_EPSILON
}

pub(crate) fn current_visual(app: &App, window: WindowId, node: NodeId) -> Option<LogicalPoint> {
    let target = app.windows.get(&window)?;
    if let Some(handoff) = target
        .scroll_handoffs()
        .iter()
        .find(|handoff| handoff.node == node)
    {
        let value = visual_at(handoff, app.clock);
        return Some(LogicalPoint::new(px(value[0]), px(value[1])));
    }
    target.tree().scroll_slot(node).map(|slot| slot.offset)
}

pub(crate) fn sync_visual(app: &mut App, window: WindowId) {
    let Some(target) = app.windows.get(&window) else {
        return;
    };
    if target.scroll_handoffs().is_empty() {
        return;
    }
    let now = app.clock;
    let mut updates: SmallVec<[(NodeId, LogicalPoint); 4]> = SmallVec::new();
    for handoff in target.scroll_handoffs() {
        let value = visual_at(handoff, now);
        updates.push((handoff.node, LogicalPoint::new(px(value[0]), px(value[1]))));
    }
    let Some(target) = app.windows.get_mut(&window) else {
        return;
    };
    for (node, offset) in updates {
        if let Some(slot) = target.tree_mut().scroll_slot_mut(node)
            && slot.offset != offset
        {
            slot.offset = offset;
            target.a11y_note_scroll(node);
        }
    }
}

pub(crate) fn begin(
    app: &mut App,
    window: WindowId,
    node: NodeId,
    from: LogicalPoint,
    to: LogicalPoint,
    velocity: LogicalPoint,
    now: Instant,
) -> bool {
    let Some(slot) = app
        .windows
        .get(&window)
        .and_then(|target| slot_of(target, node))
    else {
        return false;
    };
    let revision = app.next_scroll_revision;
    app.next_scroll_revision = app.next_scroll_revision.wrapping_add(1).max(1);
    let slide = ScrollSlide::new(
        revision,
        slot,
        [from.x.value(), from.y.value()],
        [to.x.value(), to.y.value()],
        [velocity.x.value(), velocity.y.value()],
        now,
    );
    let Some(target) = app.windows.get_mut(&window) else {
        return false;
    };
    target.replace_scroll_handoff(ScrollHandoff { node, slide });
    target.note_scroll_slides();
    app.request_frame();
    true
}

pub(crate) fn cancel(app: &mut App, window: WindowId, node: NodeId) -> bool {
    let Some(target) = app.windows.get_mut(&window) else {
        return false;
    };
    if !target.remove_scroll_handoff(node) {
        return false;
    }
    target.note_scroll_slides();
    release_virtual(app, window, node);
    true
}

fn apply_target(app: &mut App, window: WindowId, node: NodeId, offset: LogicalPoint) {
    let Some(target) = app.windows.get_mut(&window) else {
        return;
    };
    target.remove_scroll_handoff(node);
    target.note_scroll_slides();
    release_virtual(app, window, node);
    let handle = ScrollHandle::new(window, node);
    let _ = app.scroll_to(&handle, offset);
    app.request_frame_hook();
}

pub(crate) fn catch_up_all(app: &mut App, window: WindowId, finish: bool) {
    let Some(target) = app.windows.get(&window) else {
        return;
    };
    let handoffs: SmallVec<[ScrollHandoff; 2]> = target.scroll_handoffs().iter().copied().collect();
    if handoffs.is_empty() {
        return;
    }
    let now = app.clock;
    for handoff in handoffs {
        let goal = LogicalPoint::new(px(handoff.slide.to[0]), px(handoff.slide.to[1]));
        if finish {
            apply_target(app, window, handoff.node, goal);
            continue;
        }
        let shown = visual_at(&handoff, now);
        let speed = handoff.slide.velocity_at(now);
        let visual = LogicalPoint::new(px(shown[0]), px(shown[1]));
        let delta = [
            handoff.slide.to[0] - shown[0],
            handoff.slide.to[1] - shown[1],
        ];
        if let Some(target) = app.windows.get_mut(&window) {
            target.remove_scroll_handoff(handoff.node);
            target.note_scroll_slides();
        }
        let handle = ScrollHandle::new(window, handoff.node);
        let _ = app.scroll_to(&handle, visual);
        if settled(delta) {
            apply_target(app, window, handoff.node, goal);
            continue;
        }
        app.request_frame();
        let _ = begin(
            app,
            window,
            handoff.node,
            visual,
            goal,
            LogicalPoint::new(px(speed[0]), px(speed[1])),
            now,
        );
    }
}

pub(crate) fn sync_completion(app: &mut App, window: WindowId) {
    let Some(target) = app.windows.get(&window) else {
        return;
    };
    if target.scroll_handoffs().is_empty() {
        return;
    }
    if target
        .scroll_handoffs()
        .iter()
        .all(|handoff| handoff.slide.finished_at(app.clock))
    {
        catch_up_all(app, window, true);
    }
}

pub(crate) fn take_slides(window: &mut Window, full: bool) -> Option<Arc<[ScrollSlide]>> {
    if full && !window.scroll_handoffs().is_empty() {
        window.note_scroll_handoffs_stale();
        window.clear_scroll_slides_dirty();
        return Some(Arc::from([]));
    }
    if !window.scroll_slides_dirty() {
        return None;
    }
    window.clear_scroll_slides_dirty();
    let slides: Vec<ScrollSlide> = window
        .scroll_handoffs()
        .iter()
        .map(|handoff| handoff.slide)
        .collect();
    Some(Arc::from(slides))
}

#[cfg(all(test, feature = "test-support"))]
mod cpu_scroll_motion_tests {
    use std::{sync::Arc, time::Duration};

    use crate::{
        app::scroll_motion,
        interaction::ScrollConfig,
        math::{LogicalPoint, LogicalRect, LogicalSize, px},
        node::{builder::NodeBuilder, id::NodeId},
        paint::{
            color::Color,
            style::{Clip, PaintSpec},
            style_builder::StyleBuilder,
        },
        render::motion::ScrollHandoff,
        test_support::{
            app::TestApp,
            recording_sink::{RecordingSink, recording_sink},
        },
    };

    fn setup() -> (TestApp, NodeId, Arc<RecordingSink>) {
        let mut app = TestApp::new();
        let window = app.window_id();
        let sink = recording_sink();
        app.app_mut()
            .window_mut(window)
            .expect("window")
            .attach_frame_sink(sink.clone());
        let root = app.app().window(window).expect("window").tree().root();
        let mut style = StyleBuilder::new()
            .relative()
            .size(px(100.0), px(100.0))
            .build();
        style.clip = Clip::Bounds;
        let container = NodeBuilder::boxed()
            .style(style)
            .paint(PaintSpec {
                background: Color::srgb(0.0, 0.0, 1.0, 1.0),
                ..PaintSpec::default()
            })
            .build(
                app.app_mut().window_mut(window).expect("window").tree_mut(),
                root,
            )
            .expect("container");
        let handle = app
            .app_mut()
            .make_scroll(window, container, ScrollConfig::default())
            .expect("scroll container");
        app.app_mut()
            .set_scroll_content(&handle, LogicalSize::new(px(100.0), px(1000.0)))
            .expect("scroll content");
        let _ = app.drain().expect("register scroll slot");
        let _ = app.drain().expect("register scroll slot 2");
        (app, container, sink)
    }

    fn begin_handoff(app: &mut TestApp, container: NodeId, to: f32) -> ScrollHandoff {
        let window = app.window_id();
        let now = app.app().clock();
        let started = scroll_motion::begin(
            app.app_mut(),
            window,
            container,
            LogicalPoint::new(px(0.0), px(0.0)),
            LogicalPoint::new(px(0.0), px(to)),
            LogicalPoint::new(px(0.0), px(0.0)),
            now,
        );
        assert!(started, "滚动交棒必须建立");
        app.app()
            .window(window)
            .expect("window")
            .scroll_handoffs()
            .iter()
            .find(|handoff| handoff.node == container)
            .copied()
            .expect("滚动槽必须建立交棒")
    }

    fn tick(app: &mut TestApp, millis: u64) {
        app.app_mut().advance_clock(Duration::from_millis(millis));
        let window = app.window_id();
        let _ = app.app_mut().frame(window).expect("window");
    }

    fn current_handoff(app: &TestApp, container: NodeId) -> Option<ScrollHandoff> {
        app.app()
            .window(app.window_id())
            .expect("window")
            .scroll_handoffs()
            .iter()
            .find(|handoff| handoff.node == container)
            .copied()
    }

    fn offset(app: &TestApp, container: NodeId) -> LogicalPoint {
        app.app()
            .window(app.window_id())
            .expect("window")
            .tree()
            .scroll_slot(container)
            .map_or(LogicalPoint::ZERO, |slot| slot.offset)
    }

    #[test]
    fn a_scroll_handoff_needs_continuous_frames_and_advances_the_visual() {
        let (mut app, container, sink) = setup();
        let handoff = begin_handoff(&mut app, container, 120.0);
        assert!(app.app().needs_continuous_frames());
        tick(&mut app, 16);
        let slides_published = app
            .app()
            .window(app.window_id())
            .and_then(|window| window.pending_scene())
            .is_some_and(|scene| !scene.scroll_slides().is_empty());
        assert!(
            slides_published,
            "交棒后的首帧必须把 CPU 滑轨快照发布进 Scene"
        );
        for _ in 0..2 {
            tick(&mut app, 16);
        }
        let visual = scroll_motion::current_visual(app.app(), app.window_id(), container)
            .expect("handoff visual");
        let expected = handoff.slide.sample_at(app.app().clock());
        assert!(
            (visual.y.value() - expected[1]).abs() < 1e-3,
            "UI 权威视觉偏移必须来自 CPU 滑轨采样"
        );
        assert!(sink.frames() > 0, "交棒必须由 UI 泵提交 CPU 动画面");
    }

    #[test]
    fn a_scroll_handoff_completes_at_its_deadline_with_the_target_offset() {
        let (mut app, container, _sink) = setup();
        let _handoff = begin_handoff(&mut app, container, 120.0);
        for _ in 0..60 {
            tick(&mut app, 16);
            if current_handoff(&app, container).is_none() {
                break;
            }
        }
        assert!(
            current_handoff(&app, container).is_none(),
            "滑轨必须在期限收口"
        );
        assert_eq!(
            offset(&app, container),
            LogicalPoint::new(px(0.0), px(120.0)),
            "收口后滚动偏移必须精确落在目标"
        );
        assert!(!app.app().needs_continuous_frames());
    }

    #[test]
    fn a_paused_clock_still_converges_the_scroll_handoff() {
        let (mut app, container, _sink) = setup();
        let handoff = begin_handoff(&mut app, container, 120.0);
        let window = app.window_id();
        app.app()
            .window(window)
            .expect("window")
            .frame_clock()
            .pause();
        app.app_mut()
            .advance_clock(handoff.slide.duration + Duration::from_millis(16));
        app.app_mut().tick_animation_deadlines();
        assert!(
            current_handoff(&app, container).is_none(),
            "无 BeginFrame（最小化/遮挡）也必须按期限完成滚动交棒"
        );
        assert_eq!(
            offset(&app, container),
            LogicalPoint::new(px(0.0), px(120.0))
        );
    }

    #[test]
    fn a_scroll_handoff_does_not_complete_before_its_deadline() {
        let (mut app, container, _sink) = setup();
        let handoff = begin_handoff(&mut app, container, 120.0);
        tick(&mut app, 1);
        assert!(
            current_handoff(&app, container).is_some(),
            "未到整定时间不得提前收口"
        );
        app.app_mut()
            .advance_clock(handoff.slide.duration - Duration::from_millis(2));
        let window = app.window_id();
        let _ = app.app_mut().frame(window).expect("window");
        assert!(
            current_handoff(&app, container).is_some(),
            "期限前 2ms 仍不得完成"
        );
    }

    #[test]
    fn cancelling_scroll_motion_releases_the_handoff() {
        let (mut app, container, _sink) = setup();
        begin_handoff(&mut app, container, 120.0);
        let window = app.window_id();
        assert!(scroll_motion::cancel(app.app_mut(), window, container));
        let _ = app.drain().expect("frame");
        assert!(current_handoff(&app, container).is_none());
        assert!(!app.app().needs_continuous_frames());
    }

    #[test]
    fn a_fast_scroll_sequence_keeps_one_slide_and_lands_on_the_last_target() {
        let (mut app, container, _sink) = setup();
        let first = begin_handoff(&mut app, container, 60.0);
        let second = begin_handoff(&mut app, container, 120.0);
        assert_eq!(
            app.app()
                .window(app.window_id())
                .expect("window")
                .scroll_handoffs()
                .len(),
            1,
            "同一滚动槽必须只有一条滑轨"
        );
        assert!(second.slide.revision > first.slide.revision);
        for _ in 0..60 {
            tick(&mut app, 16);
            if current_handoff(&app, container).is_none() {
                break;
            }
        }
        assert_eq!(
            offset(&app, container),
            LogicalPoint::new(px(0.0), px(120.0))
        );
    }

    #[test]
    fn scroll_motion_completion_is_authoritative_without_a_frame_sink() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let root = app.app().window(window).expect("window").tree().root();
        let mut style = StyleBuilder::new()
            .relative()
            .size(px(100.0), px(100.0))
            .build();
        style.clip = Clip::Bounds;
        let container = NodeBuilder::boxed()
            .style(style)
            .build(
                app.app_mut().window_mut(window).expect("window").tree_mut(),
                root,
            )
            .expect("container");
        let handle = app
            .app_mut()
            .make_scroll(window, container, ScrollConfig::default())
            .expect("scroll container");
        app.app_mut()
            .set_scroll_content(&handle, LogicalSize::new(px(100.0), px(1000.0)))
            .expect("scroll content");
        let _ = app.drain().expect("register scroll slot");
        let handoff = begin_handoff(&mut app, container, 120.0);
        app.app_mut()
            .advance_clock(handoff.slide.duration + Duration::from_millis(16));
        app.app_mut().tick_animation_deadlines();
        assert!(
            current_handoff(&app, container).is_none(),
            "无 sink 窗口也必须按期限收口滑轨"
        );
        assert_eq!(
            offset(&app, container),
            LogicalPoint::new(px(0.0), px(120.0))
        );
    }

    #[test]
    fn a_current_visual_without_a_handoff_reads_the_authoritative_offset() {
        let (mut app, container, _sink) = setup();
        let window = app.window_id();
        let handle = crate::interaction::ScrollHandle::new(window, container);
        app.app_mut()
            .scroll_to(&handle, LogicalPoint::new(px(0.0), px(40.0)))
            .expect("scroll");
        assert_eq!(
            scroll_motion::current_visual(app.app(), window, container),
            Some(LogicalPoint::new(px(0.0), px(40.0)))
        );
    }

    #[test]
    fn scroll_visual_updates_the_tree_offset_while_handed_off() {
        let (mut app, container, _sink) = setup();
        let handoff = begin_handoff(&mut app, container, 120.0);
        tick(&mut app, 16);
        tick(&mut app, 16);
        let expected = handoff.slide.sample_at(app.app().clock());
        let visual = offset(&app, container);
        assert!(
            (visual.y.value() - expected[1]).abs() < 1.0,
            "交棒期间滚动槽偏移必须跟随 CPU 滑轨采样：{} vs {}",
            visual.y.value(),
            expected[1]
        );
    }

    #[test]
    fn a_zero_distance_handoff_finishes_immediately_after_its_minimum_duration() {
        let (mut app, container, _sink) = setup();
        let handoff = begin_handoff(&mut app, container, 0.0);
        assert!(handoff.slide.duration <= Duration::from_millis(520));
        for _ in 0..40 {
            tick(&mut app, 16);
            if current_handoff(&app, container).is_none() {
                break;
            }
        }
        assert!(current_handoff(&app, container).is_none());
        assert_eq!(offset(&app, container), LogicalPoint::new(px(0.0), px(0.0)));
    }
    #[test]
    fn nested_scroll_containers_hand_off_and_complete_independently() {
        let (mut app, container, _sink) = setup();
        let window = app.window_id();
        let mut inner_style = StyleBuilder::new()
            .relative()
            .size(px(80.0), px(80.0))
            .build();
        inner_style.clip = Clip::Bounds;
        let inner = NodeBuilder::boxed()
            .style(inner_style)
            .build(
                app.app_mut().window_mut(window).expect("window").tree_mut(),
                container,
            )
            .expect("inner");
        let inner_handle = app
            .app_mut()
            .make_scroll(window, inner, ScrollConfig::default())
            .expect("inner scroll container");
        app.app_mut()
            .set_scroll_content(&inner_handle, LogicalSize::new(px(80.0), px(800.0)))
            .expect("inner content");
        let _ = app.drain().expect("inner scroll slot");
        let _ = app.drain().expect("inner scroll slot 2");
        let outer_handoff = begin_handoff(&mut app, container, 60.0);
        let inner_handoff = begin_handoff(&mut app, inner, 30.0);
        assert_eq!(outer_handoff.node, container);
        assert_eq!(inner_handoff.node, inner);
        for _ in 0..60 {
            tick(&mut app, 16);
            if current_handoff(&app, container).is_none() && current_handoff(&app, inner).is_none()
            {
                break;
            }
        }
        assert!(current_handoff(&app, container).is_none());
        assert!(current_handoff(&app, inner).is_none());
        assert_eq!(
            offset(&app, container),
            LogicalPoint::new(px(0.0), px(60.0))
        );
        assert_eq!(offset(&app, inner), LogicalPoint::new(px(0.0), px(30.0)));
    }

    #[test]
    fn catch_up_keeps_the_visual_offset_and_re_aims_the_spring() {
        let (mut app, container, _sink) = setup();
        let handoff = begin_handoff(&mut app, container, 120.0);
        tick(&mut app, 16);
        tick(&mut app, 16);
        let visual =
            scroll_motion::current_visual(app.app(), app.window_id(), container).expect("visual");
        let window = app.window_id();
        scroll_motion::catch_up_all(app.app_mut(), window, false);
        let reaimed = current_handoff(&app, container).expect("交棒必须重新瞄准");
        assert!(
            (reaimed.slide.from[1] - visual.y.value()).abs() < 1e-3,
            "追赶必须从当前视觉偏移重新起跳"
        );
        assert_eq!(reaimed.slide.to, [0.0, 120.0], "追赶目标不得改变");
        assert!(reaimed.slide.revision > handoff.slide.revision);
    }

    #[test]
    fn a_wheel_event_starts_the_cpu_scroll_handoff_end_to_end() {
        let (mut app, container, _sink) = setup();
        let window = app.window_id();
        let outcome = app.inject(crate::event::InputEvent::scroll_lines(
            LogicalPoint::new(px(50.0), px(50.0)),
            LogicalPoint::new(px(0.0), px(-2.0)),
            crate::event::Modifiers::empty(),
        ));
        assert!(
            outcome.target.is_some() || outcome.hit.is_some(),
            "滚轮必须被滚动容器命中"
        );
        let handoff = current_handoff(&app, container).expect("滚轮必须建立 CPU 滑动交棒");
        assert!(handoff.slide.to[1] > 0.0, "滚轮向下必须把目标偏移推正");
        for _ in 0..60 {
            tick(&mut app, 16);
            if current_handoff(&app, container).is_none() {
                break;
            }
        }
        assert!(current_handoff(&app, container).is_none());
        let _ = scroll_motion::eligible(app.app().window(window).expect("window"), container);
    }

    const ROW_HEIGHT: f32 = 20.0;
    const TARGET: f32 = 80.0;
    const VIEWPORT: f32 = 100.0;
    const CONTENT: f32 = 1000.0;

    fn mount_rows(app: &mut TestApp, container: NodeId, count: usize) -> Vec<NodeId> {
        let window = app.window_id();
        let mut rows = Vec::with_capacity(count);
        for index in 0..count {
            let row = NodeBuilder::boxed()
                .layout_override(LogicalRect::new(
                    px(0.0),
                    px(index as f32 * ROW_HEIGHT),
                    px(VIEWPORT),
                    px(ROW_HEIGHT),
                ))
                .paint(PaintSpec {
                    background: Color::srgb(if index % 2 == 0 { 0.2 } else { 0.6 }, 0.3, 0.4, 1.0),
                    ..PaintSpec::default()
                })
                .build(
                    app.app_mut().window_mut(window).expect("window").tree_mut(),
                    container,
                )
                .expect("row");
            rows.push(row);
        }
        let _ = app.drain().expect("rows warm frame");
        let _ = app.drain().expect("rows warm frame 2");
        rows
    }

    fn wheel(app: &mut TestApp, lines: f32) -> crate::event::InputOutcome {
        app.inject(crate::event::InputEvent::scroll_lines(
            LogicalPoint::new(px(50.0), px(50.0)),
            LogicalPoint::new(px(0.0), px(-lines)),
            crate::event::Modifiers::empty(),
        ))
    }

    fn mount_virtual(app: &mut TestApp, count: usize) -> (NodeId, crate::interaction::VirtualList) {
        let window = app.window_id();
        let root = app.app().window(window).expect("window").tree().root();
        let mut style = StyleBuilder::new()
            .relative()
            .size(px(VIEWPORT), px(VIEWPORT))
            .build();
        style.clip = Clip::Bounds;
        let container = NodeBuilder::boxed()
            .style(style)
            .build(
                app.app_mut().window_mut(window).expect("window").tree_mut(),
                root,
            )
            .expect("virtual container");
        let list = app
            .app_mut()
            .make_virtual_list(
                window,
                container,
                crate::interaction::VirtualListConfig {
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
                        px(VIEWPORT),
                        px(ROW_HEIGHT),
                    ))
                    .paint(PaintSpec {
                        background: Color::srgb(0.2, 0.4, 0.6, 1.0),
                        ..PaintSpec::default()
                    })
            })
            .expect("virtual items");
        for _ in 0..4 {
            let _ = app.drain().expect("virtual warm frame");
        }
        (container, list)
    }

    fn mount_thumb(app: &mut TestApp, container: NodeId) -> NodeId {
        let window = app.window_id();
        let thumb = NodeBuilder::boxed()
            .layout_override(LogicalRect::new(px(0.0), px(0.0), px(8.0), px(20.0)))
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
        let _ = app.drain().expect("thumb warm frame");
        let _ = app.drain().expect("thumb warm frame 2");
        thumb
    }

    fn thumb_translate_slot(app: &TestApp, thumb: NodeId) -> u32 {
        let tree = app.app().window(app.window_id()).expect("window").tree();
        let chunk = tree.chunk_of(thumb).expect("thumb chunk");
        let translate = tree.chunks.chunk_translate(chunk);
        crate::render::chain::translate_slot(translate).expect("thumb translate slot")
    }

    fn tree_slot_translate(app: &TestApp, slot: u32) -> [f32; 2] {
        app.app()
            .window(app.window_id())
            .expect("window")
            .tree()
            .chains()
            .palettes()
            .slot_translate(slot)
    }

    #[test]
    fn a_scroll_thumb_palette_follows_the_cpu_slide_offset_independently() {
        let (mut app, container, sink) = setup();
        let window = app.window_id();
        let thumb = mount_thumb(&mut app, container);
        let slot = thumb_translate_slot(&app, thumb);
        let base = tree_slot_translate(&app, slot);
        let handoff = begin_handoff(&mut app, container, 200.0);
        let target = handoff.slide.to[1];
        let mut checked = 0usize;
        for _ in 0..40 {
            tick(&mut app, 16);
            if current_handoff(&app, container).is_none() {
                break;
            }
            let visual =
                scroll_motion::current_visual(app.app(), window, container).expect("visual offset");
            if visual.y.value() <= 1.0 {
                continue;
            }
            let requests = sink.requests();
            let Some(palette) = requests.last().and_then(|request| request.palette.as_ref()) else {
                continue;
            };
            let translated = palette.slot_translate(slot);
            let travel = VIEWPORT - 20.0;
            let limit = CONTENT - VIEWPORT;
            let expected = base[1] + travel * (visual.y.value() / limit);
            assert!(
                (translated[1] - expected).abs() <= 0.5,
                "滑块 translate 槽必须等于独立计算的轨道位置：{translated:?} vs y={expected}（offset={}）",
                visual.y.value()
            );
            checked += 1;
            if checked >= 3 {
                break;
            }
        }
        assert!(checked >= 3, "必须在中段滚动帧上校验至少 3 次滑块跟随");
        assert_eq!(target, 200.0);
    }

    #[test]
    fn a_virtual_list_handoff_keeps_the_visible_window_mounted() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let sink = recording_sink();
        app.app_mut()
            .window_mut(window)
            .expect("window")
            .attach_frame_sink(sink);
        let (container, list) = mount_virtual(&mut app, 10_000);
        let before = app.app().virtual_list_state(&list).expect("virtual state");
        let outcome = wheel(&mut app, 2.0);
        assert!(
            outcome.target.is_some() || outcome.hit.is_some(),
            "虚拟列表必须命中滚轮"
        );
        let handoff = current_handoff(&app, container).expect("虚拟列表必须交棒");
        let target = handoff.slide.to[1];
        assert!(target > 0.0, "滚轮必须把虚拟列表目标推正");
        let after = app.app().virtual_list_state(&list).expect("virtual state");
        assert!(
            after.mounted > before.mounted,
            "交棒时必须扩大挂载窗口覆盖目标范围（{} -> {}）",
            before.mounted,
            after.mounted
        );
        let mut inspected = 0usize;
        for _ in 0..60 {
            tick(&mut app, 16);
            if current_handoff(&app, container).is_none() {
                break;
            }
            let visual =
                scroll_motion::current_visual(app.app(), window, container).expect("visual offset");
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
                px(visual.y.value()),
                viewport.height,
            );
            assert!(
                visible.start >= first && visible.end <= last + 1,
                "中段偏移 {} 的可见窗口 {visible:?} 必须完全落在挂载窗口 {first}..{} 内",
                visual.y.value(),
                last + 1
            );
            assert!(mounted >= visible.end - visible.start);
            inspected = inspected.max(visible.end - visible.start);
        }
        assert!(inspected >= 4, "必须在中段验证至少 4 行可见窗口");
        assert!(
            current_handoff(&app, container).is_none(),
            "虚拟列表必须收口"
        );
        assert_eq!(
            offset(&app, container),
            LogicalPoint::new(px(0.0), px(target)),
            "收口后虚拟列表偏移必须精确落在目标"
        );
        let state = app.app().virtual_list_state(&list).expect("virtual state");
        assert_eq!(
            state.mounted,
            state.last - state.first,
            "收口后挂载窗口必须回到可见窗口（临时越界行卸载）"
        );
    }

    #[test]
    fn a_handoff_click_hits_the_visual_row_not_the_layout_row() {
        let (mut app, container, _sink) = setup();
        let window = app.window_id();
        let rows = mount_rows(&mut app, container, 20);
        let handoff = begin_handoff(&mut app, container, TARGET);
        let target = handoff.slide.to[1];
        let mut visual = 0.0f32;
        for _ in 0..20 {
            tick(&mut app, 16);
            visual = scroll_motion::current_visual(app.app(), window, container)
                .expect("visual offset")
                .y
                .value();
            if visual > 24.0 {
                break;
            }
        }
        assert!(visual > 24.0, "中段视觉偏移必须超过一行：{visual}");
        assert!(visual < target, "中段必须未到目标：{visual} vs {target}");
        let layout_row = (50.0 / ROW_HEIGHT) as usize;
        let visual_row = ((50.0 + visual) / ROW_HEIGHT) as usize;
        assert_ne!(layout_row, visual_row, "前置：视觉行号必须与布局行号不同");
        let point = LogicalPoint::new(px(50.0), px(50.0));
        let hit = app.probe().hit(point).expect("视口内必须命中").node;
        assert_eq!(
            hit, rows[visual_row],
            "交棒中命中必须使用视觉行 {visual_row}（布局行 {layout_row}，视觉偏移 {visual}）"
        );
        let outside = LogicalPoint::new(px(50.0), px(150.0));
        let outside_hit = app.probe().hit(outside).map(|hit| hit.node);
        assert!(
            outside_hit.is_none_or(|node| !rows.contains(&node)),
            "视口裁剪区外不得命中任何滚动行"
        );
        assert!(app.probe().hit(point).is_some(), "重复命中必须稳定");
    }

    #[test]
    fn scroll_to_cancels_the_active_handoff_and_lands_its_target_exactly() {
        let (mut app, container, _sink) = setup();
        let window = app.window_id();
        let handle = app
            .app()
            .scroll_handle(window, container)
            .expect("scroll handle");
        let _handoff = begin_handoff(&mut app, container, 120.0);
        tick(&mut app, 16);
        tick(&mut app, 16);
        assert!(current_handoff(&app, container).is_some());
        let target = LogicalPoint::new(px(0.0), px(40.0));
        app.app_mut()
            .scroll_to(&handle, target)
            .expect("scroll_to must cancel the handoff");
        assert!(
            current_handoff(&app, container).is_none(),
            "scroll_to 必须立即取消进行中的交棒滑轨"
        );
        tick(&mut app, 16);
        assert!(
            current_handoff(&app, container).is_none(),
            "取消后不得重新起跳滑轨"
        );
        assert_eq!(
            offset(&app, container),
            target,
            "scroll_to 取消后偏移必须精确落在新目标"
        );
        assert!(!app.app().needs_continuous_frames());
    }

    #[test]
    fn cancelling_a_scroll_handoff_catches_up_the_current_visual_offset() {
        let (mut app, container, _sink) = setup();
        let _handoff = begin_handoff(&mut app, container, 120.0);
        tick(&mut app, 16);
        tick(&mut app, 16);
        tick(&mut app, 16);
        let visual = scroll_motion::current_visual(app.app(), app.window_id(), container)
            .expect("visual")
            .y
            .value();
        assert!(visual > 0.0 && visual < 120.0, "前置：必须处于中段视觉偏移");
        let window = app.window_id();
        assert!(scroll_motion::cancel(app.app_mut(), window, container));
        assert!(current_handoff(&app, container).is_none());
        assert!(
            (offset(&app, container).y.value() - visual).abs() <= 0.5,
            "取消滑轨必须 catch-up 到当前视觉偏移，不得跳回目标或起点：{} vs {visual}",
            offset(&app, container).y.value()
        );
        assert!(!app.app().needs_continuous_frames());
    }
}
