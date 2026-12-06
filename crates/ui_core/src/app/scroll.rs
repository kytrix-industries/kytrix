use std::time::{Duration, Instant};

use smallvec::SmallVec;

use super::App;
use crate::{
    app::frame_hook::FrameHookTrigger,
    error::EngineError,
    interaction::{ScrollConfig, ScrollHandle, ScrollSlot, ScrollState, scroll},
    math::{LogicalPoint, LogicalPx, LogicalSize, px},
    node::id::NodeId,
    paint::style::Clip,
    window::WindowId,
};

const SCROLL_INERTIA_TAU: Duration = Duration::from_millis(300);

const SCROLL_INERTIA_STOP_DISTANCE: f32 = 0.5;

const SCROLL_INERTIA_MIN_SPEED: f32 = 40.0;

const SCROLL_INERTIA_MAX_SPEED: f32 = 4_000.0;

const SCROLL_INERTIA_MAX_DURATION: Duration = Duration::from_millis(2_500);

#[derive(Clone, Copy, Debug)]
pub(crate) struct ScrollMomentum {
    window: WindowId,
    node: NodeId,
    started: Instant,
    origin: LogicalPoint,
    velocity: LogicalPoint,
}

impl ScrollMomentum {
    pub(crate) fn window(&self) -> WindowId {
        self.window
    }
}

fn write_offset(app: &mut App, window: WindowId, node: NodeId, offset: LogicalPoint) -> bool {
    let Some(target) = app.window_set.windows.get_mut(&window) else {
        return false;
    };
    let Some(slot) = target.tree_mut().scroll_slot_mut(node) else {
        return false;
    };
    if slot.offset == offset {
        return false;
    }
    slot.offset = offset;
    if !target.tree().is_ancestor(target.popups().root(), node) {
        target.bump_scroll_epoch();
    }
    let viewport = scroll::viewport(target.tree(), node);
    let damage = scroll::to_screen(target.tree(), node, viewport);
    target.request_damage(damage);
    target.a11y_note_scroll(node);
    target.popups_mut().mark(crate::popup::PopupDirty {
        geometry: true,
        order: false,
    });
    true
}

pub(crate) fn begin_momentum(
    app: &mut App,
    window: WindowId,
    node: NodeId,
    velocity: LogicalPoint,
    now: Instant,
) {
    let speed = velocity.x.value().hypot(velocity.y.value());
    if !speed.is_finite() || speed < SCROLL_INERTIA_MIN_SPEED {
        return;
    }
    let scale = (SCROLL_INERTIA_MAX_SPEED / speed).min(1.0);
    let velocity = LogicalPoint::new(
        px(velocity.x.value() * scale),
        px(velocity.y.value() * scale),
    );
    let Some(slot) = app
        .window(window)
        .and_then(|target| target.tree().scroll_slot(node))
    else {
        return;
    };
    cancel_momentum(app, window, Some(node));
    app.animation_state.scroll_momenta.push(ScrollMomentum {
        window,
        node,
        started: now,
        origin: slot.offset,
        velocity,
    });
    if let Some(target) = app.window(window) {
        target.frame_clock().set_animating(true);
    }
}

pub(crate) fn cancel_momentum(app: &mut App, window: WindowId, node: Option<NodeId>) {
    let before = app.animation_state.scroll_momenta.len();
    app.animation_state.scroll_momenta.retain(|momentum| {
        momentum.window != window || node.is_some_and(|node| momentum.node != node)
    });
    if app.animation_state.scroll_momenta.len() != before
        && let Some(target) = app.window(window)
        && !app
            .animation_state
            .scroll_momenta
            .iter()
            .any(|momentum| momentum.window == window)
    {
        target.frame_clock().set_animating(false);
    }
}

pub(crate) fn has_momentum(app: &App, window: WindowId) -> bool {
    app.animation_state
        .scroll_momenta
        .iter()
        .any(|momentum| momentum.window == window)
}

pub(crate) fn advance_momentum(app: &mut App, window: WindowId, now: Instant) {
    let had_momentum = has_momentum(app, window);
    if !had_momentum {
        return;
    }
    let mut pending = std::mem::take(&mut app.animation_state.scroll_momenta);
    let mut keep = Vec::with_capacity(pending.len());
    let mut active = false;
    for momentum in pending.drain(..) {
        if momentum.window != window {
            keep.push(momentum);
            continue;
        }
        let Some(slot) = app
            .window(window)
            .and_then(|target| target.tree().scroll_slot(momentum.node))
        else {
            continue;
        };
        let viewport = app
            .window(window)
            .map(|target| scroll::viewport(target.tree(), momentum.node).size)
            .unwrap_or_default();
        let elapsed = now.saturating_duration_since(momentum.started);
        let seconds = elapsed.as_secs_f32();
        let decay = (-(seconds / SCROLL_INERTIA_TAU.as_secs_f32())).exp();
        let travel = SCROLL_INERTIA_TAU.as_secs_f32() * (1.0 - decay);
        let candidate = LogicalPoint::new(
            px(momentum.origin.x.value() + momentum.velocity.x.value() * travel),
            px(momentum.origin.y.value() + momentum.velocity.y.value() * travel),
        );
        let mut probe = slot;
        probe.offset = candidate;
        let next = scroll::clamp_offset(&probe, viewport);
        let final_candidate = LogicalPoint::new(
            px(momentum.origin.x.value()
                + momentum.velocity.x.value() * SCROLL_INERTIA_TAU.as_secs_f32()),
            px(momentum.origin.y.value()
                + momentum.velocity.y.value() * SCROLL_INERTIA_TAU.as_secs_f32()),
        );
        let mut final_probe = slot;
        final_probe.offset = final_candidate;
        let settled = scroll::clamp_offset(&final_probe, viewport);
        let remaining = LogicalPoint::new(
            px((momentum.velocity.x.value() * SCROLL_INERTIA_TAU.as_secs_f32() * decay).abs()),
            px((momentum.velocity.y.value() * SCROLL_INERTIA_TAU.as_secs_f32() * decay).abs()),
        );
        let finished = next != candidate
            || remaining.x.value().hypot(remaining.y.value()) <= SCROLL_INERTIA_STOP_DISTANCE
            || elapsed >= SCROLL_INERTIA_MAX_DURATION;
        let changed = write_offset(
            app,
            window,
            momentum.node,
            if finished { settled } else { next },
        );
        if changed
            && app
                .window(window)
                .is_some_and(|target| target.tree().virtual_slot(momentum.node).is_some())
        {
            app.rewindow_virtual(window, momentum.node);
        }
        if !finished {
            keep.push(momentum);
            active = true;
        }
    }
    app.animation_state.scroll_momenta = keep;
    if let Some(target) = app.window(window) {
        target.frame_clock().set_animating(active);
    }
    app.note_frame_hook_trigger(FrameHookTrigger::AppDirty);
    let _ = app.request_frame(window);
}

#[must_use]
pub(crate) fn scroll_handle(app: &App, window: WindowId, node: NodeId) -> Option<ScrollHandle> {
    app.window_set
        .windows
        .get(&window)?
        .tree()
        .scroll_slot(node)
        .map(|_| ScrollHandle::new(window, node))
}

pub(crate) fn make_scroll(
    app: &mut App,
    window: WindowId,
    node: NodeId,
    config: ScrollConfig,
) -> Result<ScrollHandle, EngineError> {
    let Some(target) = app.window_set.windows.get_mut(&window) else {
        return Err(EngineError::NotScrollable { node });
    };
    let slot = target.tree().get(node)?;
    if slot.clip() != Clip::Bounds {
        return Err(EngineError::NotScrollable { node });
    }
    let viewport = scroll::viewport(target.tree(), node).size;
    if !config.line_height.is_finite() || config.line_height <= LogicalPx::ZERO {
        return Err(EngineError::NotScrollable { node });
    }
    if let Some(slot) = target.tree_mut().ensure_interaction(node) {
        slot.scroll = Some(ScrollSlot {
            offset: LogicalPoint::ZERO,
            content: viewport,
            axes: config.axes,
            line_height: config.line_height,
        });
    }
    target.tree_mut().note_scroll_container(node);
    Ok(ScrollHandle::new(window, node))
}

pub(crate) fn set_scroll_proxy(
    app: &mut App,
    window: WindowId,
    node: NodeId,
    target: Option<NodeId>,
) -> Result<(), EngineError> {
    let Some(target_window) = app.window_set.windows.get(&window) else {
        return Err(EngineError::UnknownWindow { window });
    };
    let tree = target_window.tree();
    tree.get(node)?;
    if let Some(target) = target {
        tree.get(target)?;
        if tree.scroll_slot(target).is_none() {
            return Err(EngineError::NotScrollable { node: target });
        }
        if target == node || tree.is_ancestor(node, target) {
            return Err(EngineError::InvalidScrollProxy { node, target });
        }
    }
    let Some(target_window) = app.window_set.windows.get_mut(&window) else {
        return Err(EngineError::UnknownWindow { window });
    };
    target_window.tree_mut().set_scroll_proxy(node, target);
    Ok(())
}

pub(crate) fn set_scroll_thumb(
    app: &mut App,
    window: WindowId,
    container: NodeId,
    thumb: Option<NodeId>,
) -> Result<(), EngineError> {
    let Some(target) = app.window_set.windows.get_mut(&window) else {
        return Err(EngineError::UnknownWindow { window });
    };
    target.tree().get(container)?;
    if let Some(thumb) = thumb {
        target.tree().get(thumb)?;
    }
    target.set_scroll_thumb(container, thumb);
    Ok(())
}

pub(crate) fn set_scroll_content(
    app: &mut App,
    handle: &ScrollHandle,
    content: LogicalSize,
) -> Result<(), EngineError> {
    let window = handle.window();
    let node = handle.node();
    let Some(target) = app.window_set.windows.get_mut(&window) else {
        return Ok(());
    };
    let Some(slot) = target.tree_mut().scroll_slot_mut(node) else {
        return Err(EngineError::NotScrollable { node });
    };
    if ![content.width, content.height]
        .iter()
        .all(|value| value.is_finite())
    {
        return Err(EngineError::NotScrollable { node });
    }
    slot.content = content;
    Ok(())
}

pub(crate) fn set_scroll_line_height(
    app: &mut App,
    handle: &ScrollHandle,
    line_height: LogicalPx,
) -> Result<(), EngineError> {
    let node = handle.node();
    if !line_height.is_finite() || line_height <= LogicalPx::ZERO {
        return Err(EngineError::NotScrollable { node });
    }
    let window = handle.window();
    let Some(target) = app.window_set.windows.get_mut(&window) else {
        return Ok(());
    };
    let Some(slot) = target.tree().scroll_slot(node) else {
        return Err(EngineError::NotScrollable { node });
    };
    if slot.line_height == line_height {
        return Ok(());
    }
    if let Some(slot) = target.tree_mut().scroll_slot_mut(node) {
        slot.line_height = line_height;
    }
    Ok(())
}

pub(crate) fn scroll_to(
    app: &mut App,
    handle: &ScrollHandle,
    offset: LogicalPoint,
) -> Result<(), EngineError> {
    if ![offset.x, offset.y].iter().all(|value| value.is_finite()) {
        return Err(EngineError::NotScrollable {
            node: handle.node(),
        });
    }
    let window = handle.window();
    let node = handle.node();
    {
        let Some(target) = app.window_set.windows.get(&window) else {
            return Ok(());
        };
        if target.tree().get(node).is_err() {
            return Err(EngineError::StaleNode { node });
        }
        if target.tree().scroll_slot(node).is_none() {
            return Err(EngineError::NotScrollable { node });
        }
    }
    cancel_momentum(app, window, Some(node));
    let Some(target) = app.window(window) else {
        return Ok(());
    };
    let Some(slot) = target.tree().scroll_slot(node) else {
        return Err(EngineError::NotScrollable { node });
    };
    let viewport = scroll::viewport(target.tree(), node);
    let mut probe = slot;
    probe.offset = offset;
    let next = scroll::clamp_offset(&probe, viewport.size);
    if next == slot.offset {
        return Ok(());
    }
    write_offset(app, window, node, next);
    app.note_frame_hook_trigger(FrameHookTrigger::Explicit);
    app.wake();
    if app
        .window_set
        .windows
        .get(&window)
        .is_some_and(|target| target.tree().virtual_slot(node).is_some())
    {
        app.rewindow_virtual(window, node);
    }
    Ok(())
}

pub(crate) fn normalize_scroll_offsets(app: &mut App, window: WindowId) {
    if app.clamp_scroll_offsets(window) {
        app.note_frame_hook_trigger(FrameHookTrigger::Explicit);
        app.wake();
    }
}

pub(crate) fn clamp_scroll_offsets(app: &mut App, window: WindowId) -> bool {
    let Some(target) = app.window_set.windows.get_mut(&window) else {
        return false;
    };
    let nodes: SmallVec<[crate::node::id::NodeId; 8]> =
        target.tree().scroll_containers().iter().copied().collect();
    let mut changed = false;
    let mut clamped: SmallVec<[crate::node::id::NodeId; 8]> = SmallVec::new();
    for node in nodes {
        let Some(slot) = target.tree().scroll_slot(node) else {
            continue;
        };
        let viewport = scroll::viewport(target.tree(), node);
        let next = scroll::clamp_offset(&slot, viewport.size);
        if next == slot.offset {
            continue;
        }
        if let Some(slot) = target.tree_mut().scroll_slot_mut(node) {
            slot.offset = next;
        }
        if !target.tree().is_ancestor(target.popups().root(), node) {
            target.bump_scroll_epoch();
        }
        let damage = scroll::to_screen(target.tree(), node, viewport);
        target.request_damage(damage);
        target.a11y_note_scroll(node);
        target.popups_mut().mark(crate::popup::PopupDirty {
            geometry: true,
            order: false,
        });
        clamped.push(node);
        changed = true;
    }
    for node in clamped {
        cancel_momentum(app, window, Some(node));
    }
    changed
}

pub(crate) fn scroll_by(
    app: &mut App,
    handle: &ScrollHandle,
    delta: LogicalPoint,
) -> Result<(), EngineError> {
    let current = app
        .scroll_state(handle)
        .map_or(LogicalPoint::ZERO, |state| state.offset);
    app.scroll_to(
        handle,
        LogicalPoint::new(current.x + delta.x, current.y + delta.y),
    )
}

#[must_use]
pub(crate) fn scroll_state(app: &App, handle: &ScrollHandle) -> Option<ScrollState> {
    let target = app.window_set.windows.get(&handle.window())?;
    let node = handle.node();
    let slot = target.tree().scroll_slot(node)?;
    Some(ScrollState {
        offset: slot.offset,
        content: slot.content,
        viewport: scroll::viewport(target.tree(), node).size,
        axes: slot.axes,
    })
}

pub(crate) fn clear_scroll(app: &mut App, handle: &ScrollHandle) -> Result<(), EngineError> {
    let window = handle.window();
    let node = handle.node();
    let Some(target) = app.window_set.windows.get_mut(&window) else {
        return Ok(());
    };
    if target.tree().get(node).is_err() {
        return Err(EngineError::StaleNode { node });
    }
    target.tree_mut().clear_scroll(node);
    Ok(())
}

#[cfg(all(test, feature = "test-support"))]
mod tests {
    use std::{
        cell::Cell,
        rc::Rc,
        sync::Arc,
        time::{Duration, Instant},
    };

    use super::{SCROLL_INERTIA_MAX_DURATION, SCROLL_INERTIA_TAU, has_momentum};
    use crate::{
        app::frame_hook::FrameHookTrigger,
        interaction::{ScrollAxes, ScrollConfig, ScrollHandle},
        math::{LogicalPoint, LogicalRect, LogicalSize, px},
        node::builder::NodeBuilder,
        paint::{style::Clip, style_builder::StyleBuilder},
        render::{compose::expand_at, compositor::Plan},
        test_support::app::TestApp,
    };

    fn scrollable(app: &mut TestApp) -> (ScrollHandle, LogicalPoint, crate::node::id::NodeId) {
        let window = app.window_id();
        let root = app.app().window(window).expect("窗口").tree().root();
        let (container, thumb) = {
            let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
            let mut style = StyleBuilder::new().size(px(100.0), px(100.0)).build();
            style.clip = Clip::Bounds;
            let container = NodeBuilder::boxed()
                .style(style)
                .build(tree, root)
                .expect("滚动容器");
            for index in 0..4 {
                let _ = NodeBuilder::boxed()
                    .layout_override(LogicalRect::new(
                        px(0.0),
                        px(index as f32 * 40.0),
                        px(80.0),
                        px(40.0),
                    ))
                    .build(tree, container)
                    .expect("内容");
            }
            let thumb = NodeBuilder::boxed()
                .layout_override(LogicalRect::new(px(0.0), px(0.0), px(8.0), px(24.0)))
                .paint(crate::paint::style::PaintSpec {
                    background: crate::paint::color::Color::WHITE,
                    ..crate::paint::style::PaintSpec::default()
                })
                .build(tree, container)
                .expect("滚动条 thumb");
            (container, thumb)
        };
        let handle = app
            .app_mut()
            .make_scroll(
                window,
                container,
                ScrollConfig {
                    axes: ScrollAxes::Vertical,
                    line_height: px(48.0),
                },
            )
            .expect("滚动");
        app.app_mut()
            .set_scroll_content(&handle, LogicalSize::new(px(80.0), px(400.0)))
            .expect("内容尺寸");
        let window_id = app.window_id();
        app.app_mut()
            .set_scroll_thumb(window_id, container, Some(thumb))
            .expect("thumb 注册");
        let _ = app.drain().expect("首帧");
        (handle, LogicalPoint::new(px(50.0), px(50.0)), thumb)
    }

    fn wheel(
        app: &mut TestApp,
        point: LogicalPoint,
        phase: crate::event::ScrollPhase,
        dy: f32,
        millis: u64,
    ) {
        app.advance(Duration::from_millis(millis));
        app.inject(crate::event::InputEvent::Scroll {
            position: point,
            delta: LogicalPoint::new(px(0.0), px(dy)),
            unit: crate::event::ScrollUnit::Pixel,
            phase,
            modifiers: crate::event::Modifiers::empty(),
            timestamp: Instant::now(),
        });
    }

    fn offset(app: &TestApp, handle: &ScrollHandle) -> LogicalPoint {
        app.app().scroll_state(handle).expect("滚动状态").offset
    }

    #[test]
    fn a_wheel_update_writes_the_slot_offset_in_the_same_event() {
        let mut app = TestApp::new();
        let (handle, point, _thumb) = scrollable(&mut app);
        let start = offset(&app, &handle);
        wheel(
            &mut app,
            point,
            crate::event::ScrollPhase::Update,
            -40.0,
            16,
        );
        assert_eq!(
            offset(&app, &handle),
            LogicalPoint::new(start.x, start.y + px(40.0)),
            "跟手：同事件内权威 offset 必须等于输入增量"
        );
        assert_eq!(
            app.app().scroll_visual_offset(&handle),
            Some(offset(&app, &handle)),
            "视觉读数必须直接来自唯一真值"
        );
    }

    #[test]
    fn a_fling_keeps_scrolling_analytically_and_stops_within_the_cap() {
        let mut app = TestApp::new();
        let (handle, point, _thumb) = scrollable(&mut app);
        wheel(&mut app, point, crate::event::ScrollPhase::Begin, 0.0, 0);
        for _ in 0..5 {
            wheel(
                &mut app,
                point,
                crate::event::ScrollPhase::Update,
                -40.0,
                16,
            );
        }
        wheel(&mut app, point, crate::event::ScrollPhase::End, 0.0, 16);
        let start = offset(&app, &handle);
        let momentum = app
            .app()
            .animation_state
            .scroll_momenta
            .iter()
            .find(|momentum| momentum.window() == app.window_id())
            .copied()
            .expect("连续手势 End 必须启动解析式惯性");
        let state = app.app().scroll_state(&handle).expect("状态");
        let max_offset = (state.content.height - state.viewport.height).max(px(0.0));
        let expected_travel = (momentum.velocity.y.value() * SCROLL_INERTIA_TAU.as_secs_f32())
            .clamp(0.0, (max_offset - start.y).value());
        let mut frames = 0u32;
        let mut previous = start;
        let mut last_change = 0u32;
        let mut deltas: Vec<f32> = Vec::new();
        while has_momentum(app.app(), app.window_id()) {
            app.advance(Duration::from_millis(16));
            let _ = app.drain().expect("惯性帧");
            let current = offset(&app, &handle);
            assert_eq!(
                app.pending_scene().expect("惯性帧必须发布 Scene").scroll()[1].offset,
                current,
                "每帧 Scene 滚动槽位必须等于树权威 offset（单真值）"
            );
            assert!(
                current.y >= previous.y,
                "惯性轨迹在垂直方向必须单调：{previous:?} -> {current:?}"
            );
            if current != previous {
                last_change = frames;
                deltas.push((current.y - previous.y).value());
            }
            previous = current;
            frames += 1;
            assert!(frames <= 200, "惯性必须在有限帧内停止");
        }
        let elapsed = Duration::from_millis(u64::from(last_change) * 16 + 16);
        assert!(
            elapsed <= SCROLL_INERTIA_MAX_DURATION + Duration::from_millis(32),
            "停止时间必须 ≤2.5s 上限：{elapsed:?}"
        );
        let travel = (previous.y - start.y).value();
        assert!(
            (travel - expected_travel).abs() <= expected_travel.abs() * 0.02 + 0.5,
            "总位移必须≈v·τ±2%：travel={travel} expected={expected_travel}"
        );
        let tail = &deltas[deltas.len().saturating_sub(5)..];
        assert!(
            tail.windows(2).all(|pair| pair[1] <= pair[0] + 0.05),
            "尾段速度必须单调衰减：{tail:?}"
        );
        assert!(
            app.app().scroll_state(&handle).expect("状态").offset == previous,
            "停止后权威值必须精确停在解析终值"
        );
    }

    #[test]
    fn inertia_frames_run_hooks_and_keep_thumb_geometry_in_sync() {
        let mut app = TestApp::new();
        let (_handle, point, _thumb) = scrollable(&mut app);
        wheel(&mut app, point, crate::event::ScrollPhase::Begin, 0.0, 0);
        for _ in 0..3 {
            wheel(&mut app, point, crate::event::ScrollPhase::Update, -4.0, 16);
        }
        wheel(&mut app, point, crate::event::ScrollPhase::End, 0.0, 16);
        assert!(has_momentum(app.app(), app.window_id()));
        let observed = Rc::new(Cell::new(0usize));
        let dirty = Rc::new(Cell::new(false));
        let counter = Rc::clone(&observed);
        let saw_dirty = Rc::clone(&dirty);
        app.app_mut().on_frame(move |app| {
            counter.set(counter.get() + 1);
            if app
                .frame_hook_triggers()
                .contains(FrameHookTrigger::AppDirty)
            {
                saw_dirty.set(true);
            }
        });
        app.app_mut().run_frame_hook_for_test();
        observed.set(0);
        dirty.set(false);
        let mut last_translate = None;
        let mut translate_changed = false;
        let mut thumb_damage_seen = false;
        let mut hook_frames = 0u32;
        for _ in 0..10 {
            if !has_momentum(app.app(), app.window_id()) {
                break;
            }
            app.advance(Duration::from_millis(16));
            let _ = app.drain().expect("惯性帧");
            let scene = Arc::clone(app.pending_scene().expect("惯性 Scene"));
            assert!(
                scene.scroll_changed(),
                "惯性帧必须向 Scene 标记滚动变化（thumb damage/patch 依据）"
            );
            let overlay = *scene.thumbs().first().expect("场景必须带 thumb overlay");
            let expanded = expand_at(&scene, Instant::now(), Instant::now()).expect("expand");
            let Plan::Partial(rects) = expanded.plan else {
                panic!("惯性滚动帧必须是 Partial plan");
            };
            thumb_damage_seen |= rects
                .as_slice()
                .iter()
                .any(|rect| rect.overlaps_inclusive(overlay.damage));
            let translate = expanded
                .payload
                .palette()
                .expect("thumb 帧必须 patched palette")
                .slot_translate(overlay.translate_slot);
            if let Some(previous) = last_translate
                && previous != translate
            {
                translate_changed = true;
            }
            last_translate = Some(translate);
            let before = app.app().frame_hook_invocations();
            app.app_mut().run_frame_hook_for_test();
            assert!(
                app.app().frame_hook_invocations() > before,
                "每个惯性帧必须触发 frame hook（滚动条/依赖滚动位置的 widget 同步）"
            );
            hook_frames += 1;
        }
        assert!(
            hook_frames >= 10,
            "测试速度必须覆盖至少 10 个惯性帧：{hook_frames}"
        );
        assert!(observed.get() >= 10, "App::on_frame 必须随惯性帧运行");
        assert!(dirty.get(), "惯性帧 hook 必须看到 AppDirty 触发位");
        assert!(thumb_damage_seen, "每帧 damage 必须覆盖 thumb overlay 区域");
        assert!(translate_changed, "滚动条 thumb 位置必须随惯性更新");
    }

    #[test]
    fn os_momentum_deltas_cancel_the_local_inertia_and_apply_directly() {
        let mut app = TestApp::new();
        let (handle, point, _thumb) = scrollable(&mut app);
        wheel(&mut app, point, crate::event::ScrollPhase::Begin, 0.0, 0);
        wheel(
            &mut app,
            point,
            crate::event::ScrollPhase::Update,
            -40.0,
            16,
        );
        wheel(&mut app, point, crate::event::ScrollPhase::End, 0.0, 16);
        assert!(has_momentum(app.app(), app.window_id()));
        let before = offset(&app, &handle);
        wheel(
            &mut app,
            point,
            crate::event::ScrollPhase::Momentum,
            -25.0,
            16,
        );
        assert!(
            !has_momentum(app.app(), app.window_id()),
            "平台 momentum 事件接管后不得再叠加本地惯性"
        );
        assert_eq!(
            offset(&app, &handle),
            LogicalPoint::new(before.x, before.y + px(25.0)),
            "平台 momentum 增量必须直接写入权威 offset"
        );
    }

    #[test]
    fn programmatic_scroll_cancels_inertia_and_keeps_the_explicit_hook_trigger() {
        let mut app = TestApp::new();
        let (handle, point, _thumb) = scrollable(&mut app);
        wheel(&mut app, point, crate::event::ScrollPhase::Begin, 0.0, 0);
        wheel(
            &mut app,
            point,
            crate::event::ScrollPhase::Update,
            -40.0,
            16,
        );
        wheel(&mut app, point, crate::event::ScrollPhase::End, 0.0, 16);
        assert!(has_momentum(app.app(), app.window_id()));
        let observed = Rc::new(Cell::new(0usize));
        let explicit = Rc::new(Cell::new(false));
        let counter = Rc::clone(&observed);
        let explicit_seen = Rc::clone(&explicit);
        app.app_mut().on_frame(move |app| {
            counter.set(counter.get() + 1);
            if app
                .frame_hook_triggers()
                .contains(FrameHookTrigger::Explicit)
            {
                explicit_seen.set(true);
            }
        });
        app.app_mut().run_frame_hook_for_test();
        observed.set(0);
        explicit.set(false);
        app.app_mut()
            .scroll_to(&handle, LogicalPoint::new(px(0.0), px(120.0)))
            .expect("程序化滚动");
        app.app_mut().run_frame_hook_for_test();
        assert_eq!(
            observed.get(),
            1,
            "程序化 scroll_to 必须等价保留 Explicit 触发"
        );
        assert!(explicit.get(), "hook 内必须看到 Explicit 路由位");
        let target = offset(&app, &handle);
        assert_eq!(target, LogicalPoint::new(px(0.0), px(120.0)));
        for _ in 0..20 {
            app.advance(Duration::from_millis(16));
            let _ = app.drain().expect("后续帧");
        }
        assert_eq!(
            offset(&app, &handle),
            target,
            "程序化落位必须取消惯性，后续帧不得继续滚动"
        );
    }

    #[cfg(feature = "perf-probe")]
    #[test]
    fn scripted_wheel_input_submit_latency_p99_stays_within_budget() {
        let mut app = TestApp::new();
        let (handle, point, _thumb) = scrollable(&mut app);
        let window = app.window_id();
        let _ = app.drain().expect("首帧");
        let mut samples = Vec::with_capacity(120);
        for index in 0..120u32 {
            let dy = if index % 2 == 0 { -2.0 } else { 2.0 };
            wheel(
                &mut app,
                point,
                if index == 0 {
                    crate::event::ScrollPhase::Begin
                } else {
                    crate::event::ScrollPhase::Update
                },
                dy,
                16,
            );
            let _ = app.drain().expect("输入帧");
            if let Some(profile) = app
                .app()
                .window(window)
                .and_then(|target| target.frame_profile())
                && profile.input_events > 0
                && profile.input_submit_ns > 0
            {
                samples.push(profile.input_submit_ns);
            }
        }
        assert!(
            samples.len() >= 100,
            "脚本必须收集到足够输入帧样本：{}",
            samples.len()
        );
        samples.sort_unstable();
        let index = (samples.len() - 1) * 99 / 100;
        let p99 = samples[index];
        assert!(
            p99 <= 4_000_000,
            "输入 p99 必须 ≤4ms（headless CI）：{p99}ns samples={}",
            samples.len()
        );
        assert_eq!(
            app.app().scroll_state(&handle).expect("状态").offset.y,
            px(0.0),
            "对称脚本结束后权威 offset 必须回到起点"
        );
        eprintln!(
            "M3-C1 input-submit p99={p99}ns samples={} median={}ns",
            samples.len(),
            samples[samples.len() / 2]
        );
    }

    #[test]
    fn clamping_scroll_content_keeps_the_explicit_hook_trigger() {
        let mut app = TestApp::new();
        let (handle, point, _thumb) = scrollable(&mut app);
        wheel(
            &mut app,
            point,
            crate::event::ScrollPhase::Update,
            -60.0,
            16,
        );
        let observed = Rc::new(Cell::new(0usize));
        let explicit = Rc::new(Cell::new(false));
        let counter = Rc::clone(&observed);
        let explicit_seen = Rc::clone(&explicit);
        app.app_mut().on_frame(move |app| {
            counter.set(counter.get() + 1);
            if app
                .frame_hook_triggers()
                .contains(FrameHookTrigger::Explicit)
            {
                explicit_seen.set(true);
            }
        });
        app.app_mut().run_frame_hook_for_test();
        observed.set(0);
        explicit.set(false);
        app.app_mut()
            .set_scroll_content(&handle, LogicalSize::new(px(80.0), px(100.0)))
            .expect("缩小内容");
        let _ = app.drain().expect("夹紧帧");
        app.app_mut().run_frame_hook_for_test();
        assert!(
            observed.get() >= 1,
            "clamp 触发的 wake 必须保留 Explicit hook 等价"
        );
        assert!(explicit.get(), "clamp hook 必须看到 Explicit 路由位");
        assert_eq!(
            app.app().scroll_state(&handle).expect("状态").offset.y,
            px(0.0),
            "内容缩回后 offset 必须夹紧到 0"
        );
    }
}
