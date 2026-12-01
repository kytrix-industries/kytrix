#[cfg(any(test, feature = "test-support"))]
use std::time::Duration;
use std::time::Instant;

use taffy::style::Dimension;

use super::{AnimatedFrom, AnimationEndKind, AnimationSlot, AnimationTrack, App, TransientTrack};
use crate::{
    error::EngineError,
    interaction::{AnimatedValue, AnimationId, AnimationSpec, AnimationTarget, animation as anim},
    math::{LogicalPx, px},
    node::{id::NodeId, signal::SignalId},
    paint::{color::Color, style::Style},
    render::motion::{MotionBinding, MotionTable, MotionTrack},
    window::WindowId,
};

fn queue_completion(app: &mut App, id: AnimationId, kind: AnimationEndKind) {
    app.animation_completions
        .push_back(super::AnimationCompletion { id, kind });
    app.dispatcher.wake();
}

fn slot_value_at(slot: &AnimationSlot, now: Instant) -> Option<f32> {
    let AnimationTrack::Node { target, from, .. } = &slot.track else {
        return None;
    };
    let (AnimationTarget::Opacity(to), AnimatedFrom::Opacity(from)) = (target, from) else {
        return None;
    };
    let t = anim::progress(now.saturating_duration_since(slot.start), slot.duration);
    Some(anim::lerp(*from, *to, slot.easing.sample(t)))
}

fn motion_value(window: WindowId, effect: u32) -> Option<f32> {
    let report = crate::render::compositor_thread::compositor().motion_report(window)?;
    report.value_for(effect)
}

fn current_motion_value(app: &App, slot: &AnimationSlot) -> Option<f32> {
    let binding = slot.handoff.as_ref()?;
    motion_value(slot.window, binding.effect).or_else(|| slot_value_at(slot, app.clock))
}

fn motion_visual_opacity(app: &App, window: WindowId, node: NodeId) -> Option<f32> {
    let slot = app.animations.iter().find(|slot| {
        slot.window == window
            && slot.handoff.is_some()
            && matches!(&slot.track, AnimationTrack::Node { node: tracked, .. } if *tracked == node)
    })?;
    current_motion_value(app, slot)
}

pub(crate) fn sync_motion_table(app: &mut App, window: WindowId) {
    let mut tracks: Vec<MotionTrack> = Vec::new();
    for slot in app.animations.iter() {
        if slot.window != window {
            continue;
        }
        let Some(binding) = slot.handoff.as_ref() else {
            continue;
        };
        let AnimationTrack::Node { target, from, .. } = &slot.track else {
            continue;
        };
        let (AnimationTarget::Opacity(to), AnimatedFrom::Opacity(from)) = (target, from) else {
            continue;
        };
        tracks.push(MotionTrack {
            binding: binding.clone(),
            from: *from,
            to: *to,
            start: slot.start,
            duration: slot.duration,
            easing: slot.easing,
        });
    }
    let generation = app.next_motion_generation;
    app.next_motion_generation = app.next_motion_generation.wrapping_add(1).max(1);
    if let Some(state) = app.windows.get_mut(&window) {
        state.set_motion(std::sync::Arc::new(MotionTable::new(tracks, generation)));
    }
    if !app.compositor_waker_installed {
        app.install_compositor_waker();
        app.compositor_waker_installed = true;
    }
}

fn catch_up_handoff(app: &mut App, slot: &AnimationSlot) {
    if slot.handoff.is_none() {
        return;
    }
    let Some(value) = current_motion_value(app, slot) else {
        return;
    };
    let AnimationTrack::Node { node, target, .. } = &slot.track else {
        return;
    };
    if !matches!(target, AnimationTarget::Opacity(_)) {
        return;
    }
    let _ = apply_node_target(app, slot.window, *node, AnimationTarget::Opacity(value));
    sync_motion_table(app, slot.window);
}

pub(crate) fn sync_compositor_motion(app: &mut App) -> bool {
    if !crate::render::compositor_thread::compositor().take_motion_completion() {
        return false;
    }
    let mut windows: Vec<WindowId> = Vec::new();
    for slot in app.animations.iter() {
        if slot.handoff.is_some() && !windows.contains(&slot.window) {
            windows.push(slot.window);
        }
    }
    let mut converged = false;
    for window in windows {
        let Some(report) = crate::render::compositor_thread::compositor().motion_report(window)
        else {
            continue;
        };
        if !report.done {
            continue;
        }
        let current_generation = app
            .windows
            .get(&window)
            .map_or(0, crate::window::Window::motion_generation);
        if report.generation != current_generation {
            continue;
        }
        let slots = std::mem::take(&mut app.animations);
        let mut keep = Vec::with_capacity(slots.len());
        let mut finished = Vec::new();
        for mut slot in slots {
            if slot.handoff.is_none() || slot.window != window {
                keep.push(slot);
                continue;
            }
            slot.handoff = None;
            if let AnimationTrack::Node { node, target, .. } = &slot.track
                && let AnimationTarget::Opacity(to) = target
            {
                let _ = apply_node_target(app, window, *node, AnimationTarget::Opacity(*to));
            }
            finished.push(AnimationId::new(slot.window, slot.id));
        }
        app.animations = keep;
        crate::render::compositor_thread::compositor().clear_motion_report(window);
        sync_motion_table(app, window);
        for id in finished {
            queue_completion(app, id, AnimationEndKind::Finished);
            converged = true;
        }
    }
    converged
}

fn take_same_target_slots(app: &mut App, track: &AnimationTrack) -> Vec<AnimationId> {
    let mut replaced = Vec::new();
    let slots = std::mem::take(&mut app.animations);
    let mut keep = Vec::with_capacity(slots.len());
    for slot in slots {
        if slot.track.same_target(track) {
            catch_up_handoff(app, &slot);
            replaced.push(AnimationId::new(slot.window, slot.id));
        } else {
            keep.push(slot);
        }
    }
    app.animations = keep;
    replaced
}

pub(crate) fn dispatch_completions(app: &mut App) {
    if app.dispatching_animation_completions || app.animation_completions.is_empty() {
        return;
    }
    app.note_frame_hook_trigger(crate::app::frame_hook::FrameHookTrigger::AppDirty);
    app.dispatching_animation_completions = true;
    if let Some(mut handler) = app.animation_complete_handler.take() {
        while let Some(event) = app.animation_completions.pop_front() {
            handler(app, event);
        }
        if app.animation_complete_handler.is_none() {
            app.animation_complete_handler = Some(handler);
        }
    } else {
        app.animation_completions.clear();
    }
    app.dispatching_animation_completions = false;
}

pub(crate) fn release_scope_animations(app: &mut App, signals: &[SignalId]) {
    let mut released = Vec::new();
    let slots = std::mem::take(&mut app.animations);
    let mut keep = Vec::with_capacity(slots.len());
    for slot in slots {
        if slot.track.targets_any(signals) {
            catch_up_handoff(app, &slot);
            released.push(AnimationId::new(slot.window, slot.id));
        } else {
            keep.push(slot);
        }
    }
    app.animations = keep;
    for id in released {
        queue_completion(app, id, AnimationEndKind::Released);
    }
}

pub(crate) fn drop_completions_for_window(app: &mut App, window: WindowId) {
    app.animation_completions
        .retain(|event| event.id.window() != window);
}

pub(crate) fn cancel_node_animations(
    app: &mut App,
    window: WindowId,
    removed: &ahash::HashSet<NodeId>,
) -> usize {
    let mut count = 0usize;
    let mut cancelled: Vec<AnimationId> = Vec::new();
    let mut motion_dirty = false;
    app.animations.retain_mut(|slot| {
        if slot.window != window {
            return true;
        }
        let alive = match &mut slot.track {
            AnimationTrack::Transient { nodes, .. } => {
                let had_nodes = !nodes.is_empty();
                nodes.retain(|node| !removed.contains(node));
                !had_nodes || !nodes.is_empty()
            }
            AnimationTrack::Node { node, .. } => !removed.contains(node),
        };
        if alive {
            true
        } else {
            motion_dirty |= slot.handoff.take().is_some();
            cancelled.push(AnimationId::new(slot.window, slot.id));
            count += 1;
            false
        }
    });
    if motion_dirty {
        sync_motion_table(app, window);
    }
    for id in cancelled {
        queue_completion(app, id, AnimationEndKind::Removed);
    }
    count
}

pub(crate) fn animate_values(
    app: &mut App,
    window: WindowId,
    value: AnimatedValue,
    nodes: &[NodeId],
    spec: AnimationSpec,
) -> Result<AnimationId, EngineError> {
    if !app.windows.contains_key(&window) {
        return Err(EngineError::UnknownWindow { window });
    }
    let id = app.next_animation;
    app.next_animation = app.next_animation.wrapping_add(1);
    let target = match value {
        AnimatedValue::Scalar { target, to } => {
            let from = app
                .store
                .transient_ref::<f32>(target.id())
                .copied()
                .unwrap_or(0.0);
            TransientTrack::Scalar {
                transient: target,
                from,
                to,
            }
        }
        AnimatedValue::Color { target, to } => {
            let from = app
                .store
                .transient_ref::<Color>(target.id())
                .copied()
                .unwrap_or(Color::TRANSPARENT);
            TransientTrack::Color {
                transient: target,
                from,
                to,
            }
        }
    };
    let track = AnimationTrack::Transient {
        target,
        nodes: nodes.to_vec(),
    };
    let animation = AnimationId::new(window, id);
    if spec.duration.is_zero() {
        settle_immediately(app, &track, window, animation);
        return Ok(animation);
    }
    let replaced = take_same_target_slots(app, &track);
    app.animations.push(AnimationSlot {
        id,
        window,
        track,
        start: app.clock,
        duration: spec.duration,
        easing: spec.easing,
        handoff: None,
    });
    app.request_frame();
    for id in replaced {
        queue_completion(app, id, AnimationEndKind::Replaced);
    }
    Ok(animation)
}

pub(crate) fn animate_node(
    app: &mut App,
    window: WindowId,
    node: NodeId,
    target: AnimationTarget,
    spec: AnimationSpec,
    layout: bool,
) -> Result<AnimationId, EngineError> {
    if !app.windows.contains_key(&window) {
        return Err(EngineError::UnknownWindow { window });
    }
    if layout != target.is_layout() {
        return Err(if target.is_layout() {
            EngineError::AnimationLayoutRequiresOptIn { node }
        } else {
            EngineError::AnimationTargetInvalid {
                node,
                detail: smol_str::SmolStr::new_static(
                    "animate_layout only accepts layout properties",
                ),
            }
        });
    }
    let target = target.validate(node)?;
    let Some(state) = app.windows.get(&window) else {
        return Err(EngineError::UnknownWindow { window });
    };
    let tree = state.tree();
    tree.get(node)
        .map_err(|_| EngineError::StaleNode { node })?;
    let from = match target {
        AnimationTarget::Opacity(_) => AnimatedFrom::Opacity(current_opacity(app, window, node)),
        AnimationTarget::Fill(_) => AnimatedFrom::Fill(current_fill(tree, node)),
        AnimationTarget::Width(_) | AnimationTarget::Height(_) => {
            AnimatedFrom::Length(current_size(tree, node, target))
        }
        AnimationTarget::Padding(_) => AnimatedFrom::Length(current_padding(tree, node)),
        AnimationTarget::Gap(_) => AnimatedFrom::Length(current_gap(tree, node)),
        AnimationTarget::Translate(_)
        | AnimationTarget::Scale(_)
        | AnimationTarget::Rotate(_)
        | AnimationTarget::Clip(_) => {
            return Err(EngineError::AnimationTargetInvalid {
                node,
                detail: smol_str::SmolStr::new_static(
                    "transform and clip targets need the P4b transform/clip palette channel",
                ),
            });
        }
    };
    let track = AnimationTrack::Node { node, target, from };
    let id = app.next_animation;
    app.next_animation = app.next_animation.wrapping_add(1);
    let animation = AnimationId::new(window, id);
    if spec.duration.is_zero() {
        settle_immediately(app, &track, window, animation);
        return Ok(animation);
    }
    let replaced = take_same_target_slots(app, &track);
    app.animations.push(AnimationSlot {
        id,
        window,
        track,
        start: app.clock,
        duration: spec.duration,
        easing: spec.easing,
        handoff: None,
    });
    app.request_frame();
    for id in replaced {
        queue_completion(app, id, AnimationEndKind::Replaced);
    }
    Ok(animation)
}

fn current_opacity(app: &App, window: WindowId, node: NodeId) -> f32 {
    if let Some(value) = motion_visual_opacity(app, window, node) {
        return value;
    }
    let Some(tree) = app.windows.get(&window).map(|state| state.tree()) else {
        return 1.0;
    };
    let animated = tree.animated_opacity_at(node.index() as usize);
    if animated != 1.0 {
        return animated;
    }
    tree.get(node).map_or(1.0, |target| {
        target
            .style_patch()
            .opacity
            .map_or(1.0, |value| value.clamp(0.0, 1.0))
    })
}

fn current_fill(tree: &crate::node::tree::NodeTree, node: NodeId) -> Option<Color> {
    if let Some(fill) = tree.animated_fill_at(node.index() as usize) {
        return Some(fill);
    }
    let Ok(target) = tree.get(node) else {
        return None;
    };
    if let Some(background) = target.style_patch().background {
        return Some(background);
    }
    target
        .paint_spec()
        .map(|paint| paint.background)
        .filter(|background| !background.is_transparent())
}

fn dimension_length(dimension: Dimension) -> LogicalPx {
    match dimension.expand() {
        taffy::style::ExpandedDimension::Length(value) => px(value),
        _ => LogicalPx::ZERO,
    }
}

fn current_size(
    tree: &crate::node::tree::NodeTree,
    node: NodeId,
    target: AnimationTarget,
) -> LogicalPx {
    let Ok(node) = tree.get(node) else {
        return LogicalPx::ZERO;
    };
    let size = node.style().inner().size;
    match target {
        AnimationTarget::Width(_) => dimension_length(size.width),
        AnimationTarget::Height(_) => dimension_length(size.height),
        _ => LogicalPx::ZERO,
    }
}

fn percentage_length(value: taffy::style::LengthPercentage) -> LogicalPx {
    match value.expand() {
        taffy::style::ExpandedLengthPercentage::Length(value) => px(value),
        _ => LogicalPx::ZERO,
    }
}

fn current_padding(tree: &crate::node::tree::NodeTree, node: NodeId) -> LogicalPx {
    tree.get(node).map_or(LogicalPx::ZERO, |target| {
        percentage_length(target.style().inner().padding.left)
    })
}

fn current_gap(tree: &crate::node::tree::NodeTree, node: NodeId) -> LogicalPx {
    tree.get(node).map_or(LogicalPx::ZERO, |target| {
        percentage_length(target.style().inner().gap.width)
    })
}

fn interpolate(target: AnimationTarget, from: AnimatedFrom, eased: f32) -> Option<AnimationTarget> {
    match (target, from) {
        (AnimationTarget::Opacity(to), AnimatedFrom::Opacity(from)) => {
            Some(AnimationTarget::Opacity(anim::lerp(from, to, eased)))
        }
        (AnimationTarget::Fill(to), AnimatedFrom::Fill(from)) => Some(AnimationTarget::Fill(
            anim::lerp_color(from.unwrap_or(Color::TRANSPARENT), to, eased),
        )),
        (AnimationTarget::Width(to), AnimatedFrom::Length(from)) => Some(AnimationTarget::Width(
            px(anim::lerp(from.value(), to.value(), eased)),
        )),
        (AnimationTarget::Height(to), AnimatedFrom::Length(from)) => Some(AnimationTarget::Height(
            px(anim::lerp(from.value(), to.value(), eased)),
        )),
        (AnimationTarget::Padding(to), AnimatedFrom::Length(from)) => Some(
            AnimationTarget::Padding(px(anim::lerp(from.value(), to.value(), eased))),
        ),
        (AnimationTarget::Gap(to), AnimatedFrom::Length(from)) => Some(AnimationTarget::Gap(px(
            anim::lerp(from.value(), to.value(), eased),
        ))),
        _ => None,
    }
}

fn apply_node_target(
    app: &mut App,
    window: WindowId,
    node: NodeId,
    target: AnimationTarget,
) -> bool {
    let Some(state) = app.windows.get_mut(&window) else {
        return false;
    };
    let tree = state.tree_mut();
    if tree.get(node).is_err() {
        return false;
    }
    match target {
        AnimationTarget::Opacity(value) => {
            tree.set_animated_opacity(node, value);
            if !tree.try_mark_effect_fx(node) {
                tree.note_effect_repaint();
                let _ = tree.mark_subtree_paint(node);
            }
            true
        }
        AnimationTarget::Fill(color) => {
            tree.set_animated_fill(node, Some(color));
            tree.mark_paint(node);
            true
        }
        AnimationTarget::Width(value) | AnimationTarget::Height(value) => {
            let Ok(current) = tree.get(node) else {
                return false;
            };
            let mut style: Style = current.style().clone();
            match target {
                AnimationTarget::Width(_) => {
                    style.width(Dimension::length(value.value()));
                }
                _ => {
                    style.height(Dimension::length(value.value()));
                }
            }
            tree.set_style(node, style).is_ok()
        }
        AnimationTarget::Padding(value) => {
            let Ok(current) = tree.get(node) else {
                return false;
            };
            let mut style: Style = current.style().clone();
            style.padding(value);
            tree.set_style(node, style).is_ok()
        }
        AnimationTarget::Gap(value) => {
            let Ok(current) = tree.get(node) else {
                return false;
            };
            let mut style: Style = current.style().clone();
            style.gap(value);
            tree.set_style(node, style).is_ok()
        }
        AnimationTarget::Translate(_)
        | AnimationTarget::Scale(_)
        | AnimationTarget::Rotate(_)
        | AnimationTarget::Clip(_) => false,
    }
}

fn settle_immediately(app: &mut App, track: &AnimationTrack, window: WindowId, id: AnimationId) {
    let replaced = take_same_target_slots(app, track);
    match track {
        AnimationTrack::Transient { target, nodes } => {
            match target {
                TransientTrack::Scalar { transient, to, .. } => {
                    app.store.set_transient(transient.id(), *to);
                }
                TransientTrack::Color { transient, to, .. } => {
                    app.store.set_transient(transient.id(), *to);
                }
            }
            mark_nodes_paint(app, window, nodes);
        }
        AnimationTrack::Node {
            node, target, from, ..
        } => {
            if let Some(value) = interpolate(*target, *from, 1.0) {
                let _ = apply_node_target(app, window, *node, value);
            }
        }
    }
    app.request_frame();
    for id in replaced {
        queue_completion(app, id, AnimationEndKind::Replaced);
    }
    queue_completion(app, id, AnimationEndKind::Finished);
}

pub(crate) fn cancel_animation(app: &mut App, id: &AnimationId) -> bool {
    let before = app.animations.len();
    let mut cancelled = Vec::new();
    let slots = std::mem::take(&mut app.animations);
    let mut keep = Vec::with_capacity(slots.len());
    for slot in slots {
        if slot.window == id.window() && slot.id == id.generation() {
            catch_up_handoff(app, &slot);
            cancelled.push(AnimationId::new(slot.window, slot.id));
        } else {
            keep.push(slot);
        }
    }
    app.animations = keep;
    for id in cancelled {
        queue_completion(app, id, AnimationEndKind::Cancelled);
    }
    app.animations.len() != before
}

#[must_use]
pub(crate) fn animations_running(app: &App, window: WindowId) -> bool {
    app.animations.iter().any(|slot| slot.window == window)
}

pub(crate) fn has_animations(app: &App) -> bool {
    !app.animations.is_empty()
}

pub(crate) fn needs_continuous_frames(app: &App) -> bool {
    has_animations(app) && app.animations.iter().any(|slot| slot.handoff.is_none())
}

pub(crate) fn mark_nodes_paint(app: &mut App, window: WindowId, nodes: &[NodeId]) {
    if let Some(target) = app.windows.get_mut(&window) {
        for node in nodes {
            target.tree_mut().mark_bind(*node);
            target.tree_mut().mark_paint(*node);
        }
    }
}

pub(crate) fn tick_animations(app: &mut App, window: WindowId) {
    if !app.animations_running(window) {
        return;
    }
    let compositor = app
        .windows
        .get(&window)
        .is_some_and(crate::window::Window::compositor_owns_frames);
    let now = app.clock;
    let slots = std::mem::take(&mut app.animations);
    let mut keep = Vec::with_capacity(slots.len());
    let mut finished: Vec<AnimationId> = Vec::new();
    let mut motion_dirty = false;
    for mut slot in slots {
        if slot.window != window {
            keep.push(slot);
            continue;
        }
        if slot.handoff.is_some() {
            keep.push(slot);
            continue;
        }
        let t = anim::progress(now.saturating_duration_since(slot.start), slot.duration);
        let eased = slot.easing.sample(t);
        let mut alive = true;
        let opacity_node = match &slot.track {
            AnimationTrack::Node {
                node,
                target: AnimationTarget::Opacity(_),
                ..
            } => Some(*node),
            _ => None,
        };
        match &slot.track {
            AnimationTrack::Transient { target, nodes } => {
                match target {
                    TransientTrack::Scalar {
                        transient,
                        from,
                        to,
                    } => {
                        app.store
                            .set_transient(transient.id(), anim::lerp(*from, *to, eased));
                    }
                    TransientTrack::Color {
                        transient,
                        from,
                        to,
                    } => {
                        app.store
                            .set_transient(transient.id(), anim::lerp_color(*from, *to, eased));
                    }
                }
                mark_nodes_paint(app, window, nodes);
            }
            AnimationTrack::Node {
                node, target, from, ..
            } => {
                if let Some(value) = interpolate(*target, *from, eased) {
                    alive = apply_node_target(app, window, *node, value);
                }
            }
        }
        if !alive {
            continue;
        }
        if t < 1.0
            && compositor
            && let Some(node) = opacity_node
            && let Some(binding) = handoff_binding(app, window, node)
        {
            slot.handoff = Some(binding);
            motion_dirty = true;
            keep.push(slot);
            continue;
        }
        if t < 1.0 {
            if opacity_node.is_some() {
                app.request_frame();
            }
            keep.push(slot);
        } else {
            finished.push(AnimationId::new(slot.window, slot.id));
        }
    }
    app.animations = keep;
    if motion_dirty {
        sync_motion_table(app, window);
        app.request_frame();
    }
    for id in finished {
        queue_completion(app, id, AnimationEndKind::Finished);
    }
    dispatch_completions(app);
}

fn handoff_binding(app: &App, window: WindowId, node: NodeId) -> Option<MotionBinding> {
    let state = app.windows.get(&window)?;
    let tree = state.tree();
    let chunk = tree.chunk_of(node)?;
    let effect = tree.chunks.chunk_effect(chunk);
    if effect == crate::paint::scene::CHUNK_EFFECT_NONE {
        return None;
    }
    tree.chains().motion_binding(effect)
}

pub(crate) fn sync_clock(app: &mut App) {
    app.clock = Instant::now();
}

pub(crate) fn sync_clock_live(app: &mut App) {
    app.clock = Instant::now();
    app.clock_live = true;
}

#[cfg(any(test, feature = "test-support"))]
pub(crate) fn advance_clock(app: &mut App, by: Duration) {
    app.clock += by;
}

#[cfg(all(test, feature = "test-support"))]
mod target_tests {
    use std::time::Duration;

    use crate::{
        error::EngineError,
        interaction::{AnimationSpec, AnimationTarget, Easing},
        math::{LogicalPoint, LogicalRect, LogicalSize, px},
        node::builder::NodeBuilder,
        paint::{color::Color, style::PaintSpec, style_builder::StyleBuilder},
        test_support::app::TestApp,
    };

    fn spec() -> AnimationSpec {
        AnimationSpec {
            duration: Duration::from_millis(100),
            easing: Easing::Linear,
        }
    }

    fn app_with_box(paint: PaintSpec) -> (TestApp, crate::node::id::NodeId) {
        let mut app = TestApp::new();
        let window = app.window_id();
        let root = app.app().window(window).expect("window").tree().root();
        let node = NodeBuilder::boxed()
            .layout_override(LogicalRect::new(px(0.0), px(0.0), px(40.0), px(40.0)))
            .paint(paint)
            .build(
                app.app_mut().window_mut(window).expect("window").tree_mut(),
                root,
            )
            .expect("node");
        let _ = app.drain().expect("warm frame");
        (app, node)
    }

    fn app_with_styled_box() -> (TestApp, crate::node::id::NodeId) {
        let mut app = TestApp::new();
        let window = app.window_id();
        let root = app.app().window(window).expect("window").tree().root();
        let node = NodeBuilder::boxed()
            .style(
                StyleBuilder::new()
                    .absolute()
                    .left(px(0.0))
                    .top(px(0.0))
                    .size(px(40.0), px(40.0))
                    .build(),
            )
            .paint(PaintSpec {
                background: Color::WHITE,
                ..PaintSpec::default()
            })
            .build(
                app.app_mut().window_mut(window).expect("window").tree_mut(),
                root,
            )
            .expect("node");
        let _ = app.drain().expect("warm frame");
        (app, node)
    }

    fn quad_alpha(app: &TestApp, node: crate::node::id::NodeId) -> f32 {
        let window = app.window_id();
        let tree = app.app().window(window).expect("window").tree();
        let effect = tree
            .chunk_of(node)
            .map_or(crate::paint::scene::CHUNK_EFFECT_NONE, |chunk| {
                tree.chunks.chunk_effect(chunk)
            });
        let palette = if effect == crate::paint::scene::CHUNK_EFFECT_NONE {
            1.0
        } else {
            tree.chains().palettes().alpha(effect)
        };
        if effect != crate::paint::scene::CHUNK_EFFECT_NONE {
            return palette;
        }
        let frame = app.rendered().expect("rendered frame");
        let quad = frame
            .quads
            .iter()
            .find(|quad| quad.node == node)
            .expect("node quad");
        quad.fill.to_array()[3]
    }

    #[test]
    fn layout_targets_require_the_explicit_opt_in() {
        let (mut app, node) = app_with_styled_box();
        let window = app.window_id();
        let error = app
            .app_mut()
            .animate(window, node, AnimationTarget::Width(px(80.0)), spec())
            .expect_err("animate must reject layout targets");
        assert!(matches!(
            error,
            EngineError::AnimationLayoutRequiresOptIn { node: rejected } if rejected == node
        ));
        let error = app
            .app_mut()
            .animate_layout(window, node, AnimationTarget::Opacity(0.5), spec())
            .expect_err("animate_layout must reject visual targets");
        assert!(matches!(
            error,
            EngineError::AnimationTargetInvalid { node: rejected, .. } if rejected == node
        ));
    }

    #[test]
    fn invalid_target_values_are_rejected() {
        let (mut app, node) = app_with_box(PaintSpec {
            background: Color::WHITE,
            ..PaintSpec::default()
        });
        let window = app.window_id();
        for target in [
            AnimationTarget::Opacity(1.5),
            AnimationTarget::Opacity(f32::NAN),
            AnimationTarget::Translate(LogicalPoint::new(px(f32::NAN), px(0.0))),
            AnimationTarget::Fill(Color::srgb(f32::INFINITY, 0.0, 0.0, 1.0)),
        ] {
            let error = app
                .app_mut()
                .animate(window, node, target, spec())
                .expect_err("非法属性值必须拒绝");
            assert!(
                matches!(error, EngineError::AnimationTargetInvalid { .. }),
                "{target:?} -> {error}"
            );
        }
        let error = app
            .app_mut()
            .animate_layout(window, node, AnimationTarget::Width(px(-1.0)), spec())
            .expect_err("负长度必须拒绝");
        assert!(matches!(error, EngineError::AnimationTargetInvalid { .. }));

        let error = app
            .app_mut()
            .animate(
                window,
                node,
                AnimationTarget::Scale(LogicalPoint::new(px(2.0), px(2.0))),
                spec(),
            )
            .expect_err("P4b 之前的 transform 目标必须显式拒绝");
        assert!(matches!(error, EngineError::AnimationTargetInvalid { .. }));
    }

    #[test]
    fn opacity_animation_only_repaints_and_holds_its_end_value() {
        let (mut app, node) = app_with_box(PaintSpec {
            background: Color::WHITE,
            ..PaintSpec::default()
        });
        let window = app.window_id();
        assert!((quad_alpha(&app, node) - 1.0).abs() < 1e-5);

        app.app_mut()
            .animate(window, node, AnimationTarget::Opacity(0.5), spec())
            .expect("animate");
        app.app_mut().advance_clock(Duration::from_millis(50));
        let _ = app.drain().expect("mid frame");
        assert!(
            (quad_alpha(&app, node) - 0.75).abs() < 0.02,
            "中点 alpha 必须是线性插值：{}",
            quad_alpha(&app, node)
        );

        app.app_mut().advance_clock(Duration::from_millis(60));
        let _ = app.drain().expect("end frame");
        assert!(
            (quad_alpha(&app, node) - 0.5).abs() < 1e-5,
            "动画结束后保持终值：{}",
            quad_alpha(&app, node)
        );
        assert!(
            !app.app()
                .window(window)
                .expect("window")
                .tree()
                .get(node)
                .expect("node")
                .dirty()
                .contains(crate::node::dirty::DirtyFlags::BIND),
            "opacity 动画不得重新运行应用层绑定"
        );
    }

    #[test]
    fn fill_animation_interpolates_the_quad_color() {
        let (mut app, node) = app_with_box(PaintSpec {
            background: Color::WHITE,
            ..PaintSpec::default()
        });
        let window = app.window_id();
        app.app_mut()
            .animate(window, node, AnimationTarget::Fill(Color::BLACK), spec())
            .expect("animate");
        app.app_mut().advance_clock(Duration::from_millis(50));
        let _ = app.drain().expect("mid frame");
        let frame = app.rendered().expect("frame");
        let quad = frame
            .quads
            .iter()
            .find(|quad| quad.node == node)
            .expect("quad");
        let components = quad.fill.to_array();
        assert!(
            components[0] > 0.01 && components[0] < 0.99,
            "填充色必须被插值：{components:?}"
        );

        app.app_mut().advance_clock(Duration::from_millis(60));
        let _ = app.drain().expect("end frame");
        let frame = app.rendered().expect("frame");
        let quad = frame
            .quads
            .iter()
            .find(|quad| quad.node == node)
            .expect("quad");
        let components = quad.fill.to_array();
        assert!(
            components[0] < 0.001 && components[3] > 0.99,
            "终值必须是黑色：{components:?}"
        );
    }

    #[test]
    fn mid_layout_animation_hits_where_the_visual_is() {
        let (mut app, node) = app_with_styled_box();
        let window = app.window_id();
        assert_eq!(
            app.probe().bounds(node).expect("bounds").size,
            LogicalSize::new(px(40.0), px(40.0))
        );
        let outside = LogicalPoint::new(px(90.0), px(10.0));
        let inside = LogicalPoint::new(px(60.0), px(10.0));
        assert_ne!(
            app.probe().hit(outside).map(|hit| hit.node),
            Some(node),
            "前置：原宽度外不可命中"
        );

        app.app_mut()
            .animate_layout(window, node, AnimationTarget::Width(px(120.0)), spec())
            .expect("animate_layout");
        app.app_mut().advance_clock(Duration::from_millis(50));
        let _ = app.drain().expect("mid frame");
        let width = app.probe().bounds(node).expect("bounds").size.width;
        assert!(
            (width.value() - 80.0).abs() < 2.0,
            "布局宽度必须随动画推进：{width:?}"
        );
        assert!(
            app.probe().hit(inside).is_some(),
            "动画期间命中点必须落在视觉位置（视觉 60 < 当前宽度）"
        );

        app.app_mut().advance_clock(Duration::from_millis(60));
        let _ = app.drain().expect("end frame");
        assert!(
            (app.probe().bounds(node).expect("bounds").size.width.value() - 120.0).abs() < 1e-3,
            "终值宽度必须是 120"
        );
        assert_eq!(
            app.probe().hit(outside).map(|hit| hit.node),
            Some(node),
            "动画结束后视觉宽度内的点必须命中动画节点"
        );
    }

    #[test]
    fn animation_rounds_do_not_invoke_the_frame_hook() {
        use std::{cell::Cell, rc::Rc};

        let (mut app, node) = app_with_box(PaintSpec {
            background: Color::WHITE,
            ..PaintSpec::default()
        });
        let window = app.window_id();
        let hook_calls = Rc::new(Cell::new(0u32));
        let counted = Rc::clone(&hook_calls);
        app.app_mut().on_frame(move |_| {
            counted.set(counted.get() + 1);
        });
        app.app_mut().run_frame_hook();
        assert_eq!(hook_calls.get(), 1, "首次安装 hook 必须跑一次");

        app.app_mut()
            .animate(window, node, AnimationTarget::Opacity(0.5), spec())
            .expect("animate");
        for _ in 0..5 {
            app.app_mut().advance_clock(Duration::from_millis(10));
            app.app_mut().run_frame_hook();
            let _ = app.drain().expect("animation frame");
        }
        assert_eq!(
            hook_calls.get(),
            1,
            "动画帧不得调用 run_frame_hook 的 hook（R-1）"
        );
        assert_eq!(app.app_mut().frame_hook_invocations(), 1);
    }

    #[test]
    fn animation_completions_converge_the_app_state_through_one_hook_round() {
        use std::{cell::Cell, rc::Rc};

        let (mut app, node) = app_with_box(PaintSpec {
            background: Color::WHITE,
            ..PaintSpec::default()
        });
        let window = app.window_id();
        let hook_calls = Rc::new(Cell::new(0u32));
        let counted = Rc::clone(&hook_calls);
        app.app_mut().on_frame(move |_| {
            counted.set(counted.get() + 1);
        });
        app.app_mut().run_frame_hook();
        assert_eq!(hook_calls.get(), 1);

        let completed = Rc::new(Cell::new(0u32));
        let observed = Rc::clone(&completed);
        app.app_mut().on_animation_complete(move |_, _| {
            observed.set(observed.get() + 1);
        });
        app.app_mut()
            .animate(window, node, AnimationTarget::Opacity(0.5), spec())
            .expect("animate");
        app.app_mut().advance_clock(Duration::from_millis(200));
        let _ = app.drain().expect("end frame");
        assert_eq!(completed.get(), 1, "完成事件在帧内派发");
        app.app_mut().run_frame_hook();
        assert_eq!(completed.get(), 1, "完成事件只派发一次");
        assert_eq!(
            hook_calls.get(),
            2,
            "完成事件是应用层脏 ⇒ 下一轮泵必须跑一次 hook（状态收敛）"
        );

        for _ in 0..3 {
            app.app_mut().request_frame_hook();
            app.app_mut().run_frame_hook();
        }
        assert_eq!(
            hook_calls.get(),
            5,
            "反向门禁：强制每轮请求 hook ⇒ 计数必须增长（计数器能发现变异）"
        );
    }

    #[test]
    fn request_frame_hook_wakes_the_hook_without_an_animation() {
        use std::{cell::Cell, rc::Rc};

        let (mut app, _) = app_with_box(PaintSpec::default());
        let calls = Rc::new(Cell::new(0u32));
        let counted = Rc::clone(&calls);
        app.app_mut().on_frame(move |_| {
            counted.set(counted.get() + 1);
        });
        app.app_mut().run_frame_hook();
        assert_eq!(calls.get(), 1);
        app.app_mut().run_frame_hook();
        assert_eq!(calls.get(), 1, "空闲轮不得跑 hook");
        app.app_mut().request_frame_hook();
        app.app_mut().run_frame_hook();
        assert_eq!(calls.get(), 2, "request_frame_hook 是显式触发源");
    }
}

#[cfg(all(test, feature = "hud"))]
mod tests {
    use std::time::Duration;

    use super::{has_animations, needs_continuous_frames};
    use crate::{
        interaction::{AnimatedValue, AnimationSpec, Easing},
        math::{LogicalRect, LogicalSize, px},
        node::builder::NodeBuilder,
        window::WindowOptions,
    };

    #[test]
    fn the_debug_hud_never_asks_for_continuous_frames() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let mut app = App::new(runtime.handle().clone());
        let window = app.create_window(WindowOptions {
            size: LogicalSize::new(px(320.0), px(240.0)),
            ..WindowOptions::default()
        });
        let root = app.window(window).expect("window").tree().root();
        let node = NodeBuilder::boxed()
            .layout_override(LogicalRect::new(px(0.0), px(0.0), px(32.0), px(32.0)))
            .build(app.window_mut(window).expect("window").tree_mut(), root)
            .expect("node");

        assert!(!needs_continuous_frames(&app), "没有动画 ⇒ 不需要连续帧");

        app.set_debug_hud(window, true).expect("HUD 安装");
        assert!(
            !needs_continuous_frames(&app),
            "装 HUD 不是持续出帧的理由（纯观察者；变异「HUD 可见 ⇒ 连续帧」会在这里变红）"
        );

        let value = app.transient(0.0_f32);
        app.animate_values(
            window,
            AnimatedValue::Scalar {
                target: value,
                to: 1.0,
            },
            &[node],
            AnimationSpec {
                duration: Duration::from_millis(50),
                easing: Easing::Linear,
            },
        )
        .expect("animate");
        assert!(needs_continuous_frames(&app), "有动画 ⇒ 需要连续帧");

        app.advance_clock(Duration::from_millis(60));
        let _ = app.frame(window);
        assert!(!has_animations(&app), "前置条件：动画已经结束");
        assert!(
            !needs_continuous_frames(&app),
            "动画结束 + HUD 可见 ⇒ 仍然不需要连续帧"
        );
    }
}

#[cfg(all(test, feature = "test-support", windows))]
mod compositor_motion_tests {
    use std::{
        cell::Cell,
        rc::Rc,
        sync::{
            Arc, Mutex, PoisonError,
            atomic::{AtomicUsize, Ordering},
        },
        time::{Duration, Instant},
    };

    use super::{AnimatedFrom, AnimationTrack};
    use crate::{
        interaction::{AnimationSpec, AnimationTarget, Easing},
        math::{LogicalRect, px},
        node::{builder::NodeBuilder, id::NodeId},
        paint::{color::Color, scene::CHUNK_EFFECT_NONE, style::PaintSpec},
        render::{
            chain::Palettes,
            frame::{FrameRequest, FrameSink},
        },
        test_support::app::TestApp,
        window::FrameOutcome,
    };

    #[derive(Default)]
    struct MotionSink {
        frames: AtomicUsize,
        alphas: Mutex<Vec<f32>>,
        palette: Mutex<Option<Arc<Palettes>>>,
        chunked: Mutex<Option<FrameRequest>>,
        surface: Mutex<Option<((u32, u32), f32)>>,
    }

    impl MotionSink {
        fn frames(&self) -> usize {
            self.frames.load(Ordering::Acquire)
        }

        fn alphas(&self) -> Vec<f32> {
            self.alphas
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        }

        fn palette(&self) -> Option<Arc<Palettes>> {
            self.palette
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        }

        fn chunked(&self) -> Option<FrameRequest> {
            self.chunked
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take()
        }

        fn surface(&self) -> (u32, u32) {
            self.surface
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .expect("submitted frame")
                .0
        }
    }

    impl FrameSink for MotionSink {
        fn submit(&self, request: FrameRequest) -> bool {
            let alpha = request.payload.palette().map_or(1.0, |palette| {
                palette.alphas().first().copied().unwrap_or(1.0)
            });
            self.alphas
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(alpha);
            *self.palette.lock().unwrap_or_else(PoisonError::into_inner) =
                request.payload.palette().cloned();
            *self.surface.lock().unwrap_or_else(PoisonError::into_inner) =
                Some((request.surface, request.scale));
            if !request.payload.chunks().is_empty() {
                *self.chunked.lock().unwrap_or_else(PoisonError::into_inner) = Some(request);
            }
            self.frames.fetch_add(1, Ordering::AcqRel);
            true
        }

        fn is_alive(&self) -> bool {
            true
        }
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

    fn setup() -> (TestApp, NodeId, Arc<MotionSink>) {
        let mut app = TestApp::new();
        let window = app.window_id();
        app.app_mut()
            .window_mut(window)
            .expect("window")
            .enable_offscreen_renderer()
            .expect("offscreen renderer");
        let sink = Arc::new(MotionSink::default());
        app.app_mut()
            .window_mut(window)
            .expect("window")
            .attach_compositor_sink(sink.clone());
        let root = app.app().window(window).expect("window").tree().root();
        let node = NodeBuilder::boxed()
            .layout_override(LogicalRect::new(px(0.0), px(0.0), px(40.0), px(40.0)))
            .paint(PaintSpec {
                background: Color::WHITE,
                ..PaintSpec::default()
            })
            .build(
                app.app_mut().window_mut(window).expect("window").tree_mut(),
                root,
            )
            .expect("node");
        let _ = app.drain().expect("warm frame");
        (app, node, sink)
    }

    fn animate_opacity(app: &mut TestApp, node: NodeId, to: f32, millis: u64) {
        let window = app.window_id();
        app.app_mut()
            .animate(
                window,
                node,
                AnimationTarget::Opacity(to),
                AnimationSpec {
                    duration: Duration::from_millis(millis),
                    easing: Easing::Linear,
                },
            )
            .expect("animate");
    }

    fn drive_until_handoff(app: &mut TestApp) -> bool {
        let window = app.window_id();
        for _ in 0..12 {
            app.app_mut().advance_clock(Duration::from_millis(16));
            let _ = app.app_mut().frame_forced(window).expect("window");
            if !app.app().needs_continuous_frames() {
                let _ = app.app_mut().frame_forced(window).expect("window");
                return true;
            }
        }
        false
    }

    fn effect_of(app: &TestApp, node: NodeId) -> u32 {
        let window = app.window_id();
        let tree = app.app().window(window).expect("window").tree();
        tree.chunk_of(node)
            .map_or(CHUNK_EFFECT_NONE, |chunk| tree.chunks.chunk_effect(chunk))
    }

    #[test]
    fn the_compositor_evaluates_opacity_tracks_and_the_ui_goes_idle() {
        let _guard = crate::render::windows::device::gpu_test_lock();
        let (mut app, node, sink) = setup();
        let window = app.window_id();
        let hook_calls = Rc::new(Cell::new(0u32));
        let counted = Rc::clone(&hook_calls);
        app.app_mut().on_frame(move |_| {
            counted.set(counted.get() + 1);
        });
        app.app_mut().run_frame_hook();
        let hook_before = hook_calls.get();
        animate_opacity(&mut app, node, 0.25, 400);
        assert!(
            drive_until_handoff(&mut app),
            "opacity 轨道必须交给合成器求值"
        );
        let effect = effect_of(&app, node);
        assert_ne!(effect, CHUNK_EFFECT_NONE, "交棒前必须已经建立调色板组");
        let frames_at_handoff = sink.frames();
        let outcome = app.app_mut().frame(window).expect("window");
        assert!(
            matches!(outcome, Ok(FrameOutcome::Idle)),
            "交棒之后 UI 帧必须是空闲（动画不再唤醒 UI）：{outcome:?}"
        );
        app.app_mut().run_frame_hook();
        assert_eq!(hook_calls.get(), hook_before, "动画期间 hook 调用必须为 0");
        assert!(
            wait_until(|| sink.frames() >= frames_at_handoff + 3),
            "合成线程必须自己按 vsync 持续出帧（{} -> {}）",
            frames_at_handoff,
            sink.frames()
        );
        let alphas = sink.alphas();
        let motion: Vec<f32> = alphas.iter().copied().filter(|a| *a < 0.999).collect();
        assert!(motion.len() >= 2, "必须出现多个中间值帧：{alphas:?}");
        assert!(
            motion.windows(2).all(|pair| pair[1] <= pair[0]),
            "调色板 α 单调下降：{motion:?}"
        );
        assert!(
            wait_until(|| crate::render::compositor_thread::compositor()
                .motion_report(window)
                .is_some_and(|report| report.done)),
            "动画必须收敛到完成"
        );
        let report = crate::render::compositor_thread::compositor()
            .motion_report(window)
            .expect("report");
        assert_eq!(
            report.value_for(effect),
            Some(0.25),
            "报告终值必须是权威终值"
        );
        let completed = Rc::new(Cell::new(0u32));
        let observed = Rc::clone(&completed);
        app.app_mut().on_animation_complete(move |_, _| {
            observed.set(observed.get() + 1);
        });
        let outcome = app.app_mut().frame(window).expect("window");
        assert!(
            matches!(outcome, Ok(FrameOutcome::Committed(_))),
            "完成通知之后必须跑一帧收敛：{outcome:?}"
        );
        assert_eq!(completed.get(), 1, "完成事件只派发一次");
        let tree = app.app().window(window).expect("window").tree();
        assert!(
            (tree.chains().palettes().alpha(effect) - 0.25).abs() < 1e-4,
            "收敛后权威调色板必须停在终值：{}",
            tree.chains().palettes().alpha(effect)
        );
        assert!(
            !app.app().needs_continuous_frames(),
            "收敛之后不得再要求连续帧"
        );
    }

    #[test]
    fn interrupting_a_compositor_track_starts_from_the_reported_value() {
        let _guard = crate::render::windows::device::gpu_test_lock();
        let (mut app, node, _sink) = setup();
        let window = app.window_id();
        animate_opacity(&mut app, node, 0.1, 2000);
        assert!(drive_until_handoff(&mut app), "必须交棒");
        let effect = effect_of(&app, node);
        assert!(
            wait_until(|| crate::render::compositor_thread::compositor()
                .motion_report(window)
                .and_then(|report| report.value_for(effect))
                .is_some_and(|value| value < 0.95)),
            "合成器必须先报告一个中间视觉值"
        );
        let reported = crate::render::compositor_thread::compositor()
            .motion_report(window)
            .and_then(|report| report.value_for(effect))
            .expect("report");
        let stale = app
            .app()
            .window(window)
            .expect("window")
            .tree()
            .animated_opacity_at(node.index() as usize);
        assert_ne!(reported, stale, "前置条件：报告值已领先 UI 权威快照");
        animate_opacity(&mut app, node, 1.0, 400);
        let mut replacement = None;
        for slot in app.app().animations.iter() {
            if let AnimationTrack::Node {
                node: tracked,
                from: AnimatedFrom::Opacity(from),
                ..
            } = &slot.track
                && *tracked == node
            {
                replacement = Some(*from);
            }
        }
        let from = replacement.expect("new slot");
        assert!(
            (from - reported).abs() < 1e-4,
            "中断必须从合成器报告的当前视觉值起算（from={from}, reported={reported}）"
        );
    }

    fn reference_pixels(
        app: &mut TestApp,
        opacity: f32,
    ) -> (crate::test_support::snapshot::SnapshotImage, NodeId) {
        let window = app.window_id();
        let root = app.app().window(window).expect("window").tree().root();
        let node = NodeBuilder::boxed()
            .layout_override(LogicalRect::new(px(0.0), px(0.0), px(40.0), px(40.0)))
            .paint(PaintSpec {
                background: Color::WHITE,
                ..PaintSpec::default()
            })
            .build(
                app.app_mut().window_mut(window).expect("window").tree_mut(),
                root,
            )
            .expect("node");
        let _ = app.drain().expect("warm frame");
        app.app_mut()
            .animate(
                window,
                node,
                AnimationTarget::Opacity(opacity),
                AnimationSpec {
                    duration: Duration::ZERO,
                    easing: Easing::Linear,
                },
            )
            .expect("settle");
        let _ = app.drain().expect("reference frame");
        let view = app.app().window(window).expect("window");
        let surface = view.physical_surface();
        let scale = view.device_pixel_ratio();
        let image =
            crate::test_support::pixels::render_offscreen(app.app(), view, surface, scale, &[])
                .expect("render reference");
        (image, node)
    }

    #[test]
    fn compositor_motion_pixels_match_the_ui_authoritative_value() {
        let _guard = crate::render::windows::device::gpu_test_lock();
        let (mut app, node, sink) = setup();
        let window = app.window_id();
        animate_opacity(&mut app, node, 0.5, 80);
        assert!(drive_until_handoff(&mut app), "必须交棒");
        assert!(
            wait_until(|| crate::render::compositor_thread::compositor()
                .motion_report(window)
                .is_some_and(|report| report.done)),
            "动画必须收敛"
        );
        let base = sink.chunked().expect("必须有一帧携带节点 chunk");
        let surface = sink.surface();
        let palette = sink.palette().expect("动画面必须带调色板");
        let mut payload = base.payload;
        payload.set_palette(Some(palette));
        let motion_pixels =
            crate::test_support::pixels::render_payload(app.app(), surface, &payload)
                .expect("render compositor frame");

        let mut reference = TestApp::new();
        let (reference_pixels, reference_node) = reference_pixels(&mut reference, 0.5);
        assert_eq!(
            motion_pixels.width, reference_pixels.width,
            "回读尺寸必须一致"
        );
        let diff =
            crate::test_support::pixels::compare_pixels(&motion_pixels, &reference_pixels, &[]);
        assert_eq!(
            diff.span, 0,
            "合成器求值帧与 UI 权威值帧必须逐像素一致（Δ={} @ {:?}）",
            diff.span, diff.at
        );

        let probe = app.probe();
        let inside = crate::math::LogicalPoint::new(px(20.0), px(20.0));
        let outside = crate::math::LogicalPoint::new(px(60.0), px(60.0));
        assert_eq!(
            probe.hit(inside).map(|hit| hit.node),
            Some(node),
            "命中点必须落在视觉节点上"
        );
        assert_ne!(
            probe.hit(outside).map(|hit| hit.node),
            Some(node),
            "节点像素之外不得命中"
        );
        let _ = reference_node;
        let scale = app
            .app()
            .window(window)
            .expect("window")
            .device_pixel_ratio()
            .factor();
        let node_center = ((20.0 * scale) as u32, (20.0 * scale) as u32);
        let background = ((60.0 * scale) as u32, (60.0 * scale) as u32);
        let visible =
            crate::test_support::pixels::pixel(&motion_pixels, node_center.0, node_center.1);
        let clear = crate::test_support::pixels::pixel(&motion_pixels, background.0, background.1);
        assert_ne!(visible, clear, "半透明节点像素必须与背景不同（帧不是空的）");
    }
}
